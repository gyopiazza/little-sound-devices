//! Where playback is, shared by the audio thread with whoever draws it.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use atomic_float::AtomicF64;

use crate::engine::TransportSnapshot;

const STOPPED: u8 = 0;
const COUNTING_IN: u8 = 1;
const PLAYING: u8 = 2;

/// Lock-free atomic transport telemetry shared between audio and UI threads.
#[derive(Debug)]
pub struct SharedTransport {
    /// `STOPPED`, `COUNTING_IN` or `PLAYING`. One value, so that readers never see a stopped
    /// transport between the count-in and playback.
    phase: AtomicU8,
    is_recording: AtomicBool,
    sample_position: AtomicU64,
    sample_rate: AtomicU32,
    bpm: AtomicF64,
    /// Both 0 without a loop.
    loop_start: AtomicU64,
    loop_end: AtomicU64,
}

impl SharedTransport {
    pub fn new(sample_rate: u32, bpm: f64) -> Self {
        Self {
            phase: AtomicU8::new(STOPPED),
            is_recording: AtomicBool::new(false),
            sample_position: AtomicU64::new(0),
            sample_rate: AtomicU32::new(sample_rate),
            bpm: AtomicF64::new(bpm),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn store(&self, snap: TransportSnapshot) {
        let (loop_start, loop_end) = snap.loop_samples.unwrap_or_default();
        self.sample_position.store(snap.sample_position, Ordering::Relaxed);
        self.sample_rate.store(snap.sample_rate, Ordering::Relaxed);
        self.bpm.store(snap.bpm, Ordering::Relaxed);
        self.loop_start.store(loop_start, Ordering::Relaxed);
        self.loop_end.store(loop_end, Ordering::Relaxed);
        self.is_recording.store(snap.is_recording, Ordering::Relaxed);
        let phase = match (snap.is_playing, snap.counting_in) {
            (true, _) => PLAYING,
            (false, true) => COUNTING_IN,
            (false, false) => STOPPED,
        };
        self.phase.store(phase, Ordering::Release);
    }

    #[inline]
    pub fn snapshot(&self) -> TransportSnapshot {
        let phase = self.phase.load(Ordering::Acquire);
        let loop_start = self.loop_start.load(Ordering::Relaxed);
        let loop_end = self.loop_end.load(Ordering::Relaxed);
        TransportSnapshot {
            is_playing: phase == PLAYING,
            counting_in: phase == COUNTING_IN,
            is_recording: self.is_recording.load(Ordering::Relaxed),
            sample_position: self.sample_position.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            bpm: self.bpm.load(Ordering::Relaxed),
            loop_samples: (loop_end > loop_start).then_some((loop_start, loop_end)),
        }
    }
}
