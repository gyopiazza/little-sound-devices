//! Frame rate counters and audio-thread UI wake gating.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use nice_plug_iced::iced::PollSubNotifier;

/// Snapshot of [`PerfCounters`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PerfSnapshot {
    pub presents: u64,
    pub present_hz: u64,
    pub overlay: u64,
    pub overlay_hz: u64,
}

/// Lock-free atomic counters for wgpu presents and Core Animation overlay ticks.
///
/// Designed to live in a `static` and be updated from both the iced draw path
/// and the 8 Hz Core Animation timer with negligible overhead.
pub struct PerfCounters {
    pub presents: AtomicU64,
    pub present_hz: AtomicU64,
    pub overlay: AtomicU64,
    pub overlay_hz: AtomicU64,
    origin: OnceLock<Instant>,
    window_start_ms: AtomicU64,
    window_presents: AtomicU64,
    window_overlay: AtomicU64,
}

impl PerfCounters {
    pub const fn new() -> Self {
        Self {
            presents: AtomicU64::new(0),
            present_hz: AtomicU64::new(0),
            overlay: AtomicU64::new(0),
            overlay_hz: AtomicU64::new(0),
            origin: OnceLock::new(),
            window_start_ms: AtomicU64::new(0),
            window_presents: AtomicU64::new(0),
            window_overlay: AtomicU64::new(0),
        }
    }

    /// Record one wgpu present and update the 1-second rate window if elapsed.
    pub fn record_present(&self) {
        self.presents.fetch_add(1, Ordering::Relaxed);
        self.publish_rates();
    }

    /// Record one Core Animation overlay tick and update the 1-second rate window if elapsed.
    pub fn record_overlay(&self) {
        self.overlay.fetch_add(1, Ordering::Relaxed);
        self.publish_rates();
    }

    /// Read a relaxed snapshot of cumulative counts and 1-second rates.
    pub fn snapshot(&self) -> PerfSnapshot {
        PerfSnapshot {
            presents: self.presents.load(Ordering::Relaxed),
            present_hz: self.present_hz.load(Ordering::Relaxed),
            overlay: self.overlay.load(Ordering::Relaxed),
            overlay_hz: self.overlay_hz.load(Ordering::Relaxed),
        }
    }

    fn publish_rates(&self) {
        let origin = self.origin.get_or_init(Instant::now);
        let now_ms = origin.elapsed().as_millis() as u64;
        let start = self.window_start_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(start) < 1_000 {
            return;
        }
        if self
            .window_start_ms
            .compare_exchange(start, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let seconds = (now_ms - start).max(1) as f64 / 1_000.0;
        let presents = self.presents.load(Ordering::Relaxed);
        let previous_presents = self.window_presents.swap(presents, Ordering::Relaxed);
        let present_hz =
            (presents.saturating_sub(previous_presents) as f64 / seconds).round() as u64;
        self.present_hz.store(present_hz, Ordering::Relaxed);
        let overlays = self.overlay.load(Ordering::Relaxed);
        let previous_overlays = self.window_overlay.swap(overlays, Ordering::Relaxed);
        let overlay_hz =
            (overlays.saturating_sub(previous_overlays) as f64 / seconds).round() as u64;
        self.overlay_hz.store(overlay_hz, Ordering::Relaxed);
    }
}

impl Default for PerfCounters {
    fn default() -> Self {
        Self::new()
    }
}

/// Audio-thread helper that wakes the editor only when structural state
/// (`epoch`) or the active/idle motion edge (`active`) changes — never on
/// every audio block during a steady loop.
#[derive(Clone, Copy, Debug)]
pub struct UiWakeGate {
    epoch: u64,
    active: bool,
    initialized: bool,
}

impl UiWakeGate {
    pub const fn new() -> Self {
        Self {
            epoch: 0,
            active: false,
            initialized: false,
        }
    }

    /// Returns `true` if `epoch` or `active` changed since the last call (or on
    /// the first call), updating the stored state.
    #[inline]
    pub fn should_wake(&mut self, epoch: u64, active: bool) -> bool {
        let changed = !self.initialized || self.epoch != epoch || self.active != active;
        if changed {
            self.epoch = epoch;
            self.active = active;
            self.initialized = true;
        }
        changed
    }

    /// Calls [`Self::should_wake`] and notifies `repaint` when the editor is open
    /// and a structural or active/idle edge occurred. Returns whether the state
    /// changed.
    #[inline]
    pub fn maybe_wake(
        &mut self,
        epoch: u64,
        active: bool,
        is_open: bool,
        repaint: &PollSubNotifier,
    ) -> bool {
        let changed = self.should_wake(epoch, active);
        if changed && is_open {
            super::shell::request_repaint(repaint);
        }
        changed
    }
}

impl Default for UiWakeGate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{PerfCounters, UiWakeGate};

    #[test]
    fn wake_gate_fires_only_on_structural_or_edge_changes() {
        let mut gate = UiWakeGate::new();
        assert!(gate.should_wake(1, false));
        // Steady idle: no wake.
        assert!(!gate.should_wake(1, false));
        // Start playback (edge): wake.
        assert!(gate.should_wake(1, true));
        // Steady playback: no wake.
        assert!(!gate.should_wake(1, true));
        // Structural change during playback: wake.
        assert!(gate.should_wake(2, true));
        assert!(!gate.should_wake(2, true));
        // Stop playback (edge): wake.
        assert!(gate.should_wake(2, false));
        assert!(!gate.should_wake(2, false));
    }

    #[test]
    fn perf_counters_increment_totals() {
        let counters = PerfCounters::new();
        counters.record_present();
        counters.record_overlay();
        counters.record_overlay();
        let snap = counters.snapshot();
        assert_eq!(snap.presents, 1);
        assert_eq!(snap.overlay, 2);
    }
}
