//! State the audio thread and the editor both touch.
//!
//! The audio thread decides whether the host transport counts. The editor reads
//! that decision and writes the audition toggle.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::score::LANES;

use arc_swap::ArcSwapOption;
use atomic_float::AtomicF32;
use parking_lot::Mutex;

use crate::sample::SampleData;
use crate::score::Pattern;

/// Below this a falling meter counts as silence for the editor wake.
pub const METER_ACTIVE: f32 = 0.001;

const INACTIVE_LANE: u64 = 0;

/// Active voice playhead state for one lane, packed into a single `u64`
/// so the UI reads `(hit_id, start, pos)` atomically without tearing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LanePlayhead {
    pub hit_id: u32,
    pub start: f32,
    pub pos: f32,
}

impl LanePlayhead {
    pub fn pack(self) -> u64 {
        if self.hit_id == 0 {
            return INACTIVE_LANE;
        }
        let start = (self.start.clamp(0.0, 0.999) * 65535.0).round() as u64;
        let pos = (self.pos.clamp(0.0, 0.999) * 65535.0).round() as u64;
        ((self.hit_id as u64) << 32) | (start << 16) | pos
    }

    pub fn pack_option(playhead: Option<Self>) -> u64 {
        playhead.map(Self::pack).unwrap_or(INACTIVE_LANE)
    }

    pub fn unpack(bits: u64) -> Option<Self> {
        let hit_id = (bits >> 32) as u32;
        if hit_id == 0 {
            return None;
        }
        let start = ((bits >> 16) & 0xFFFF) as f32 / 65535.0;
        let pos = (bits & 0xFFFF) as f32 / 65535.0;
        Some(Self { hit_id, start, pos })
    }
}

pub const DEFAULT_BPM: f32 = 120.0;

#[derive(Clone)]
pub struct Shared {
    pub sample: Arc<ArcSwapOption<SampleData>>,
    pub status: Arc<Mutex<LoadStatus>>,
    pub meter: Arc<AtomicF32>,
    /// The standalone wrapper reports a playing transport for the whole session.
    /// Playback and tempo then come from the editor instead of that transport.
    pub standalone: Arc<AtomicBool>,
    /// Transport is running. The editor reads this on each paint.
    pub playing: Arc<AtomicBool>,
    /// Continuous step position while playing, or a negative value while stopped.
    /// `step_cursor` is the producer. The floor is the sounding step.
    pub cursor: Arc<AtomicU32>,
    /// Active playhead (`LanePlayhead`) of each lane voice, or `0` when idle.
    pub lanes: Arc<[AtomicU64; LANES]>,
    /// File path dropped onto the editor window (from Finder or a DAW).
    pub dropped_file: Arc<Mutex<Option<PathBuf>>>,
    /// True while a supported audio file or clip is being dragged over the editor window.
    pub drag_hover: Arc<AtomicBool>,
    /// Set by the macOS local key monitor when Spacebar is pressed in standalone mode.
    pub pending_space: Arc<AtomicBool>,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            sample: Arc::new(ArcSwapOption::empty()),
            status: Arc::new(Mutex::new(LoadStatus::Idle)),
            meter: Arc::new(AtomicF32::new(0.0)),
            standalone: Arc::new(AtomicBool::new(false)),
            playing: Arc::new(AtomicBool::new(false)),
            cursor: Arc::new(AtomicU32::new((-1.0f32).to_bits())),
            lanes: Arc::new([const { AtomicU64::new(INACTIVE_LANE) }; LANES]),
            dropped_file: Arc::new(Mutex::new(None)),
            drag_hover: Arc::new(AtomicBool::new(false)),
            pending_space: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn push_dropped_file(&self, path: PathBuf) {
        *self.dropped_file.lock() = Some(path);
    }

    pub fn take_dropped_file(&self) -> Option<PathBuf> {
        self.dropped_file.lock().take()
    }

    pub fn set_drag_hover(&self, hovered: bool) {
        self.drag_hover.store(hovered, Ordering::Relaxed);
    }

    pub fn drag_hover(&self) -> bool {
        self.drag_hover.load(Ordering::Relaxed)
    }

    pub fn request_space_toggle(&self) {
        self.pending_space.store(true, Ordering::Relaxed);
    }

    pub fn take_space_toggle(&self) -> bool {
        self.pending_space.swap(false, Ordering::Relaxed)
    }

    pub fn set_status(&self, status: LoadStatus) {
        *self.status.lock() = status;
    }

    pub fn store_sample(&self, data: SampleData) {
        self.sample.store(Some(Arc::new(data)));
        self.set_status(LoadStatus::Idle);
    }
}

pub enum LoadStatus {
    Idle,
    Loading { name: String },
    Failed { message: String },
}

/// Host transport after the standalone exception has been applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    pub host_playing: bool,
    pub host_tempo: bool,
    pub bpm: f32,
}

pub fn running(host_playing: bool, audition: bool) -> bool {
    host_playing || audition
}

impl Clock {
    pub fn bpm_tenth(self) -> i16 {
        (self.bpm * 10.0).round() as i16
    }

    pub fn running(self, audition: bool) -> bool {
        running(self.host_playing, audition)
    }

    pub fn from_transport(
        standalone: bool,
        transport_playing: bool,
        host_tempo: Option<f64>,
        tempo_param: f64,
    ) -> Self {
        let host_playing = transport_playing && !standalone;
        let synced = if standalone { None } else { host_tempo };
        let bpm = synced.unwrap_or(tempo_param);
        Self {
            host_playing,
            host_tempo: synced.is_some(),
            bpm: bpm.clamp(20.0, 999.0) as f32,
        }
    }
}

/// Samples and quarter notes share one conversion, used both to read a host
/// position and to advance a free-running clock.
pub fn beats_from_samples(samples: f64, bpm: f64, sample_rate: f64) -> f64 {
    samples / sample_rate * bpm / 60.0
}

/// Beat position for one process block. `start` is the position of the first frame.
pub struct BeatBlock {
    pub start: f64,
    pub disarm: bool,
    host_playing: bool,
    audition: bool,
    has_position: bool,
}

#[derive(Clone, Copy)]
pub struct BeatCursor {
    audition_beats: f64,
    free_beats: f64,
    audition_was_on: bool,
    host_was_playing: bool,
}

impl Default for BeatCursor {
    fn default() -> Self {
        Self {
            audition_beats: 0.0,
            free_beats: 0.0,
            audition_was_on: false,
            host_was_playing: false,
        }
    }
}

impl BeatCursor {
    pub fn begin(
        &mut self,
        clock: Clock,
        audition: bool,
        pos_beats: Option<f64>,
        pos_samples: Option<i64>,
        sample_rate: f64,
    ) -> BeatBlock {
        let has_position = pos_beats.is_some() || pos_samples.is_some();
        let transport_started = clock.host_playing && !self.host_was_playing;
        let audition_started = audition && !self.audition_was_on && !clock.host_playing;
        if audition_started {
            self.audition_beats = 0.0;
        }
        if transport_started && !has_position {
            self.free_beats = 0.0;
        }
        self.host_was_playing = clock.host_playing;
        self.audition_was_on = audition;

        let bpm = f64::from(clock.bpm);
        let start = if clock.host_playing {
            if let Some(beats) = pos_beats {
                beats
            } else if let Some(samples) = pos_samples {
                beats_from_samples(samples as f64, bpm, sample_rate)
            } else {
                self.free_beats
            }
        } else {
            self.audition_beats
        };

        BeatBlock {
            start,
            disarm: transport_started || audition_started,
            host_playing: clock.host_playing,
            audition,
            has_position,
        }
    }

    pub fn commit(&mut self, block: &BeatBlock, advanced: f64) {
        if block.host_playing && !block.has_position {
            self.free_beats = block.start + advanced;
        } else if !block.host_playing && block.audition {
            self.audition_beats = block.start + advanced;
        }
    }
}

#[derive(Clone, Copy)]
pub struct Snapshot {
    pub pattern: Pattern,
    pub playhead: Option<usize>,
    pub clock: Clock,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            pattern: Pattern::default(),
            playhead: None,
            clock: Clock {
                host_playing: false,
                host_tempo: false,
                bpm: DEFAULT_BPM,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_tempo_locks_even_when_daw_is_stopped() {
        let stopped_daw = Clock::from_transport(false, false, Some(128.0), 120.0);
        assert!(!stopped_daw.host_playing);
        assert!(stopped_daw.host_tempo);
        assert_eq!(stopped_daw.bpm, 128.0);

        let playing_daw = Clock::from_transport(false, true, Some(135.5), 120.0);
        assert!(playing_daw.host_playing);
        assert!(playing_daw.host_tempo);
        assert_eq!(playing_daw.bpm, 135.5);

        let standalone = Clock::from_transport(true, true, Some(128.0), 110.0);
        assert!(!standalone.host_playing);
        assert!(!standalone.host_tempo);
        assert_eq!(standalone.bpm, 110.0);
    }

    #[test]
    fn lane_playhead_packs_and_unpacks_atomically() {
        assert_eq!(LanePlayhead::unpack(INACTIVE_LANE), None);
        assert_eq!(
            LanePlayhead::pack_option(None),
            INACTIVE_LANE
        );

        let head = LanePlayhead {
            hit_id: 42,
            start: 0.25,
            pos: 0.625,
        };
        let unpacked = LanePlayhead::unpack(head.pack()).expect("active playhead");
        assert_eq!(unpacked.hit_id, 42);
        assert!((unpacked.start - 0.25).abs() < 1.0e-4);
        assert!((unpacked.pos - 0.625).abs() < 1.0e-4);
    }
}
