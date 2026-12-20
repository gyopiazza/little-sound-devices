//! Shared lock-free state between the audio thread, editor, and Core Animation overlay.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};

pub const DEFAULT_BPM: f32 = 120.0;

/// UI-to-audio commands sent over a lock-free ring buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCommand {
    ToggleKey(u8),
    PressKey(u8),
    ClearHeld,
}

#[derive(Clone)]
pub struct Shared {
    /// True when running under the nice-plug standalone wrapper.
    pub standalone: Arc<AtomicBool>,
    /// True while the arpeggiator is actively running (has held/latched notes and is enabled).
    pub running: Arc<AtomicBool>,
    /// Current step index (`0..16`), or `-1` when idle.
    pub active_step: Arc<AtomicI32>,
    /// Currently sounding MIDI output key (`0..=127`), or `-1` when silent.
    pub active_note: Arc<AtomicI32>,
    /// Bitmask of held/latched input notes `0..64`.
    pub held_low: Arc<AtomicU64>,
    /// Bitmask of held/latched input notes `64..128`.
    pub held_high: Arc<AtomicU64>,
    /// Set by the macOS local key monitor when Spacebar is pressed in standalone mode.
    pub pending_space: Arc<AtomicBool>,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            standalone: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
            active_step: Arc::new(AtomicI32::new(-1)),
            active_note: Arc::new(AtomicI32::new(-1)),
            held_low: Arc::new(AtomicU64::new(0)),
            held_high: Arc::new(AtomicU64::new(0)),
            pending_space: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn request_space_toggle(&self) {
        self.pending_space.store(true, Ordering::Relaxed);
    }

    pub fn take_space_toggle(&self) -> bool {
        self.pending_space.swap(false, Ordering::Relaxed)
    }
}

/// Host transport after the standalone exception has been applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    pub host_playing: bool,
    pub host_tempo: bool,
    pub bpm: f32,
}

impl Clock {
    pub fn bpm_tenth(self) -> i16 {
        (self.bpm * 10.0).round() as i16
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

#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub clock: Clock,
    pub held_low: u64,
    pub held_high: u64,
    pub held_count: u8,
    pub has_clearable: bool,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            clock: Clock {
                host_playing: false,
                host_tempo: false,
                bpm: DEFAULT_BPM,
            },
            held_low: 0,
            held_high: 0,
            held_count: 0,
            has_clearable: false,
        }
    }
}

impl Snapshot {
    pub fn is_key_held(&self, key: u8) -> bool {
        if key < 64 {
            (self.held_low & (1u64 << key)) != 0
        } else if key < 128 {
            (self.held_high & (1u64 << (key - 64))) != 0
        } else {
            false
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

        let standalone = Clock::from_transport(true, true, Some(128.0), 110.0);
        assert!(!standalone.host_playing);
        assert!(!standalone.host_tempo);
        assert_eq!(standalone.bpm, 110.0);
    }
}
