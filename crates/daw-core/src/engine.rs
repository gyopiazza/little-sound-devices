//! Lock-free UI <-> Audio Engine communication types.

use std::sync::Arc;

use crate::audio::{AudioBuffer, AudioProcessor, MidiEventKind};
use crate::automation::AutomationLane;
use crate::meter::MeterLevel;
use crate::metronome::MetronomeConfig;
use crate::model::{
    AudioChannel, AudioInputSource, AudioOutputDest, Clip, DeviceId, MidiChannelFilter,
    MidiInputSource, MidiOutputDest, MonitorMode, SendLevel, TrackId, TrackKind, TrackRouting,
    TrackTapPoint,
};

/// Real-time (`Copy`, zero-heap) mirror of [`AudioInputSource`].
/// Device names are pre-resolved to `TrackRuntimeState::audio_in_slot` on the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RtAudioInputSource {
    NoInput,
    #[default]
    ExtIn,
    Device,
    Track(TrackId),
}

impl From<&AudioInputSource> for RtAudioInputSource {
    #[inline]
    fn from(src: &AudioInputSource) -> Self {
        match src {
            AudioInputSource::NoInput => Self::NoInput,
            AudioInputSource::ExtIn => Self::ExtIn,
            AudioInputSource::Device(_) => Self::Device,
            AudioInputSource::Track(id) => Self::Track(*id),
        }
    }
}

/// Real-time (`Copy`, zero-heap) mirror of [`MidiInputSource`].
/// Device names are pre-resolved to `TrackRuntimeState::midi_in_port` on the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RtMidiInputSource {
    NoInput,
    #[default]
    AllIns,
    Device,
    Track(TrackId),
}

impl From<&MidiInputSource> for RtMidiInputSource {
    #[inline]
    fn from(src: &MidiInputSource) -> Self {
        match src {
            MidiInputSource::NoInput => Self::NoInput,
            MidiInputSource::AllIns => Self::AllIns,
            MidiInputSource::Device(_) => Self::Device,
            MidiInputSource::Track(id) => Self::Track(*id),
        }
    }
}

/// Real-time (`Copy`, zero-heap) mirror of [`MidiOutputDest`].
/// Device names are pre-resolved to `TrackRuntimeState::midi_out_port` on the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RtMidiOutputDest {
    #[default]
    NoOutput,
    Device,
    Track(TrackId),
}

impl From<&MidiOutputDest> for RtMidiOutputDest {
    #[inline]
    fn from(dst: &MidiOutputDest) -> Self {
        match dst {
            MidiOutputDest::NoOutput => Self::NoOutput,
            MidiOutputDest::Device(_) => Self::Device,
            MidiOutputDest::Track(id) => Self::Track(*id),
        }
    }
}

/// Real-time (`Copy`, zero-heap) mirror of [`TrackRouting`].
/// Never owns heap `String`s, so replacing routing on the audio thread never calls `free()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtTrackRouting {
    pub monitor: MonitorMode,
    pub audio_in: RtAudioInputSource,
    pub audio_in_channel: AudioChannel,
    pub audio_in_tap: TrackTapPoint,
    pub audio_out: AudioOutputDest,
    pub audio_out_channel: AudioChannel,
    pub midi_in: RtMidiInputSource,
    pub midi_in_channel: MidiChannelFilter,
    pub midi_out: RtMidiOutputDest,
    pub midi_out_channel: u8,
    pub mpe: bool,
}

impl From<&TrackRouting> for RtTrackRouting {
    #[inline]
    fn from(r: &TrackRouting) -> Self {
        Self {
            monitor: r.monitor,
            audio_in: RtAudioInputSource::from(&r.audio_in),
            audio_in_channel: r.audio_in_channel,
            audio_in_tap: r.audio_in_tap,
            audio_out: r.audio_out.clone(),
            audio_out_channel: r.audio_out_channel,
            midi_in: RtMidiInputSource::from(&r.midi_in),
            midi_in_channel: r.midi_in_channel,
            midi_out: RtMidiOutputDest::from(&r.midi_out),
            midi_out_channel: r.midi_out_channel,
            mpe: r.mpe,
        }
    }
}

impl Default for RtTrackRouting {
    fn default() -> Self {
        Self::from(&TrackRouting::default())
    }
}

impl RtTrackRouting {
    #[inline]
    pub fn default_for(kind: TrackKind) -> Self {
        Self::from(&TrackRouting::default_for(kind))
    }

    #[inline]
    pub fn has_input(&self, kind: TrackKind) -> bool {
        match kind {
            TrackKind::Audio => self.audio_in != RtAudioInputSource::NoInput,
            TrackKind::Midi => self.midi_in != RtMidiInputSource::NoInput,
            TrackKind::Return | TrackKind::Master => false,
        }
    }
}

/// Runtime state of a track sent from UI to audio thread when tracks are added/synced.
#[derive(Debug, Clone)]
pub struct TrackRuntimeState {
    pub id: TrackId,
    pub kind: TrackKind,
    pub volume: f32,
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
    pub armed: bool,
    pub routing: RtTrackRouting,
    /// Resolved 0-based hardware audio input slot index (for `AudioInputSource::ExtIn` / `Device`).
    pub audio_in_slot: Option<usize>,
    /// Resolved 0-based external MIDI input port index (for `MidiInputSource::Device`).
    pub midi_in_port: Option<usize>,
    /// Resolved 0-based external MIDI output port index (for `MidiOutputDest::Device`).
    pub midi_out_port: Option<usize>,
    pub clips: Vec<Clip>,
    pub sends: Vec<SendLevel>,
    /// Active automation envelopes (lanes with at least one breakpoint).
    pub automation: Vec<AutomationLane>,
}

impl TrackRuntimeState {
    /// An empty track as it is by default. Does not allocate.
    pub fn new(id: TrackId, kind: TrackKind) -> Self {
        Self {
            id,
            kind,
            volume: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            armed: false,
            routing: RtTrackRouting::default_for(kind),
            audio_in_slot: None,
            midi_in_port: None,
            midi_out_port: None,
            clips: Vec::new(),
            sends: Vec::new(),
            automation: Vec::new(),
        }
    }
}

/// Boxed payload for [`EngineCommand::SyncTracks`] so the command enum stays compact
/// and fits in L1 cache inside the lock-free `rtrb` ring buffer.
#[derive(Debug, Clone)]
pub struct SyncTracksPayload {
    pub tracks: Vec<TrackRuntimeState>,
    pub returns: Vec<TrackRuntimeState>,
    pub master: TrackRuntimeState,
}

/// Fixed inline frame count per lock-free recorded audio chunk sent from RT -> UI thread.
pub const RECORD_AUDIO_CHUNK_FRAMES: usize = 256;

/// Lock-free, fixed-size stereo audio chunk captured on the real-time thread for an armed track.
#[derive(Debug, Clone, Copy)]
pub struct RecordedAudioChunk {
    pub track_id: TrackId,
    /// Timeline sample position of `left[0]` / `right[0]`.
    pub start_sample: u64,
    /// Number of valid frames in `left` / `right` (`1..=RECORD_AUDIO_CHUNK_FRAMES`).
    pub frames: u16,
    pub left: [f32; RECORD_AUDIO_CHUNK_FRAMES],
    pub right: [f32; RECORD_AUDIO_CHUNK_FRAMES],
}

/// Lock-free MIDI event captured on the real-time thread for an armed MIDI track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedMidiEvent {
    pub track_id: TrackId,
    /// Exact timeline sample position when the MIDI event arrived.
    pub sample_position: u64,
    pub event: MidiEventKind,
}

/// Boxed payload for [`EngineCommand::SetTrackRouting`] so `EngineCommand` stays compact (≤40 bytes).
#[derive(Debug, Clone, Copy)]
pub struct SetTrackRoutingPayload {
    pub track_id: TrackId,
    pub routing: RtTrackRouting,
    pub audio_in_slot: Option<usize>,
    pub midi_in_port: Option<usize>,
    pub midi_out_port: Option<usize>,
}

/// Commands sent lock-free over `rtrb` from UI thread -> Audio thread.
pub enum EngineCommand {
    Play,
    /// Click for `bars` bars with the transport held at its position, then play.
    PlayAfterCountIn {
        bars: u32,
    },
    Stop,
    /// Optional sample-accurate auto-stop position (used by Play Selection).
    /// Cleared automatically when reached or on `Stop`.
    SetStopAtSample(Option<u64>),
    SetRecording(bool),
    SeekSamples(u64),
    SetBpm(f64),
    SetBeatsPerBar(u32),
    SetMetronome(MetronomeConfig),
    /// Audition a buffer from `start_frame`, independent of the transport and the mixer.
    PlayPreview {
        buffer: Arc<AudioBuffer>,
        start_frame: u64,
    },
    StopPreview,
    /// Linear gain of the preview.
    SetPreviewGain(f32),
    SetLoop {
        enabled: bool,
        start_beat: f64,
        end_beat: f64,
    },
    /// Replace track/return/master layout & clips (built on UI thread, swapped on RT thread;
    /// old buffers are pushed back to the drop queue so the RT thread never deallocates).
    SyncTracks(Box<SyncTracksPayload>),
    /// Replace only a single track's clips (preserving device chains, routing plan, and ramp state;
    /// old clip vector is pushed back to the drop queue so the RT thread never deallocates).
    SyncTrackClips {
        track_id: TrackId,
        clips: Vec<Clip>,
    },
    SetVolume {
        track_id: TrackId,
        volume: f32,
    },
    SetPan {
        track_id: TrackId,
        pan: f32,
    },
    SetMute {
        track_id: TrackId,
        muted: bool,
    },
    SetSolo {
        track_id: TrackId,
        soloed: bool,
    },
    SetArmed {
        track_id: TrackId,
        armed: bool,
    },
    SetMonitorMode {
        track_id: TrackId,
        monitor: MonitorMode,
    },
    SetTrackRouting(Box<SetTrackRoutingPayload>),
    /// Hot-attach or detach a hardware audio input stream slot without restarting output.
    SetAudioInputSlot {
        slot: usize,
        rx: Option<rtrb::Consumer<f32>>,
        channels: usize,
        sample_rate: u32,
    },
    SetSend {
        track_id: TrackId,
        return_id: TrackId,
        amount: f32,
    },
    InsertDevice {
        track_id: TrackId,
        device_id: DeviceId,
        processor: Box<dyn AudioProcessor>,
    },
    RemoveDevice {
        track_id: TrackId,
        device_id: DeviceId,
    },
    /// Put a device at `index` in its track's chain. `InsertDevice` adds it at the end.
    MoveDevice {
        track_id: TrackId,
        device_id: DeviceId,
        index: usize,
    },
    SetDeviceBypass {
        track_id: TrackId,
        device_id: DeviceId,
        bypassed: bool,
    },
    /// Move a parameter of a plugin with the next block, while the user drags a control. Does
    /// nothing while the device is bypassed.
    SetDeviceParameter {
        track_id: TrackId,
        device_id: DeviceId,
        param_id: u32,
        normalized: f64,
    },
    /// Replace a track's active automation envelopes (cheap live update while editing;
    /// the previous lanes are retired to the UI thread for deallocation).
    SetTrackAutomation {
        track_id: TrackId,
        lanes: Vec<AutomationLane>,
    },
    /// Measure what the devices of this track put out, for [`MeterSnapshot::device_meters`]. One
    /// track at a time, as only one is shown.
    WatchDevices(TrackId),
    /// Immediate live MIDI event (e.g. piano roll key auditioning) delivered on the next audio block.
    LiveMidiEvent {
        track_id: TrackId,
        event: MidiEventKind,
    },
}

/// Snapshot published lock-free via `triple_buffer` from Audio thread -> UI thread.
#[derive(Debug)]
pub struct MeterSnapshot {
    pub track_meters: Vec<(TrackId, MeterLevel)>,
    pub return_meters: Vec<(TrackId, MeterLevel)>,
    pub master_meter: MeterLevel,
    /// Of the devices of the watched track.
    pub device_meters: Vec<(DeviceId, MeterLevel)>,
}

impl Clone for MeterSnapshot {
    fn clone(&self) -> Self {
        Self {
            track_meters: self.track_meters.clone(),
            return_meters: self.return_meters.clone(),
            master_meter: self.master_meter,
            device_meters: self.device_meters.clone(),
        }
    }

    #[inline]
    fn clone_from(&mut self, source: &Self) {
        self.track_meters.clear();
        self.track_meters.extend_from_slice(&source.track_meters);
        self.return_meters.clear();
        self.return_meters.extend_from_slice(&source.return_meters);
        self.master_meter = source.master_meter;
        self.device_meters.clear();
        self.device_meters.extend_from_slice(&source.device_meters);
    }
}

impl Default for MeterSnapshot {
    fn default() -> Self {
        Self {
            track_meters: Vec::new(),
            return_meters: Vec::new(),
            master_meter: MeterLevel::default(),
            device_meters: Vec::new(),
        }
    }
}

/// Lightweight transport telemetry read by the UI thread via atomics (zero locks).
#[derive(Debug, Clone, Copy, Default)]
pub struct TransportSnapshot {
    pub is_playing: bool,
    /// The count-in is clicking; playback has not started and `sample_position` holds still.
    pub counting_in: bool,
    pub is_recording: bool,
    pub sample_position: u64,
    pub sample_rate: u32,
    pub bpm: f64,
    /// First sample of the loop playback goes round in, and the one after its last.
    pub loop_samples: Option<(u64, u64)>,
}

impl TransportSnapshot {
    /// Where playback gets to in `samples` more samples, going round the loop.
    pub fn position_after(&self, samples: f64) -> f64 {
        let position = self.sample_position as f64 + samples;
        match self.loop_samples {
            // Playback that starts past the loop never enters it.
            Some((start, end)) if self.sample_position <= end && position >= end as f64 => {
                start as f64 + (position - end as f64) % (end - start) as f64
            }
            _ => position,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meter::ChannelLevel;

    fn assert_copy<T: Copy>() {}

    #[test]
    fn rt_mirror_types_are_copy() {
        assert_copy::<RtTrackRouting>();
        assert_copy::<RtAudioInputSource>();
        assert_copy::<RtMidiInputSource>();
        assert_copy::<RtMidiOutputDest>();
        assert_copy::<MeterLevel>();
        assert_copy::<RecordedAudioChunk>();
        assert_copy::<RecordedMidiEvent>();
        assert_copy::<TransportSnapshot>();
    }

    #[test]
    fn position_goes_round_the_loop() {
        let at = |sample_position| TransportSnapshot {
            sample_position,
            loop_samples: Some((100, 200)),
            ..Default::default()
        };
        assert_eq!(at(50).position_after(100.0), 150.0);
        assert_eq!(at(190).position_after(9.0), 199.0);
        assert_eq!(at(190).position_after(10.0), 100.0);
        assert_eq!(at(190).position_after(230.0), 120.0);
        assert_eq!(at(201).position_after(10.0), 211.0);
    }

    #[test]
    fn engine_command_stays_compact() {
        let size = std::mem::size_of::<EngineCommand>();
        assert!(
            size <= 48,
            "EngineCommand grew to {size} bytes (budget <= 48 bytes, fits in one 64B cache line); box rare large variants"
        );
    }

    #[test]
    fn meter_snapshot_clone_from_reuses_capacity() {
        let mut dst = MeterSnapshot {
            track_meters: Vec::with_capacity(16),
            return_meters: Vec::with_capacity(8),
            master_meter: MeterLevel::default(),
            device_meters: Vec::with_capacity(8),
        };
        let track_ptr = dst.track_meters.as_ptr();
        let ret_ptr = dst.return_meters.as_ptr();
        let device_ptr = dst.device_meters.as_ptr();

        let level = |peak| {
            let channel = ChannelLevel { peak, ..Default::default() };
            MeterLevel { left: channel, right: channel }
        };
        let src = MeterSnapshot {
            track_meters: vec![(TrackId(1), level(0.5))],
            return_meters: vec![(TrackId(2), level(0.1))],
            master_meter: level(0.8),
            device_meters: vec![(DeviceId(3), level(0.3))],
        };
        dst.clone_from(&src);

        assert_eq!(dst.track_meters.as_ptr(), track_ptr);
        assert_eq!(dst.return_meters.as_ptr(), ret_ptr);
        assert_eq!(dst.device_meters.as_ptr(), device_ptr);
        assert_eq!(dst.device_meters, src.device_meters);
        assert_eq!(dst.track_meters.len(), 1);
        assert_eq!(dst.return_meters.len(), 1);
        assert_eq!(dst.master_meter, src.master_meter);
    }
}
