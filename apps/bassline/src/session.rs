//! State shared between the audio thread, the editor, and the live overlay.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

pub const DEFAULT_BPM: f32 = 120.0;

/// UI-to-audio commands sent over a lock-free ring buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCommand {
    ToggleRun,
}

#[derive(Clone)]
pub struct Shared {
    /// True when running under the nice-plug standalone wrapper.
    pub standalone: Arc<AtomicBool>,
    pub running: Arc<AtomicBool>,
    /// Position in the pattern that plays now, or `-1` when stopped.
    pub active_step: Arc<AtomicI32>,
    /// MIDI key that sounds now, or `-1` when silent.
    pub active_note: Arc<AtomicI32>,
    /// Set by the macOS local key monitor when Spacebar is pressed in standalone mode.
    pending_space: Arc<AtomicBool>,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            standalone: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
            active_step: Arc::new(AtomicI32::new(-1)),
            active_note: Arc::new(AtomicI32::new(-1)),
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

/// What the audio thread last told the editor. Changes only when something
/// other than the playhead does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snapshot {
    pub running: bool,
    pub host_playing: bool,
    /// The tempo comes from the host.
    pub host_tempo: bool,
    pub bpm: f32,
    /// Root note set from the keyboard with MIDI Pitch.
    pub played_root: Option<u8>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            running: false,
            host_playing: false,
            host_tempo: false,
            bpm: DEFAULT_BPM,
            played_root: None,
        }
    }
}
