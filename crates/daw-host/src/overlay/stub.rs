//! Platforms without the overlay: the views draw everything.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use daw_core::{MeterSnapshot, Scopes, SharedTransport};
use parking_lot::Mutex;
use raw_window_handle::HasWindowHandle;

use super::{OverlayLayout, OverlayStyle, OverlayTick};

pub struct LiveOverlay {
    ticks: Arc<AtomicU64>,
    commits: Arc<AtomicU64>,
}

impl LiveOverlay {
    pub fn disabled(ticks: Arc<AtomicU64>, commits: Arc<AtomicU64>) -> Self {
        Self { ticks, commits }
    }

    pub fn attach<W: HasWindowHandle>(
        _window: &W,
        _transport: Arc<SharedTransport>,
        _meters: Arc<Mutex<triple_buffer::Output<MeterSnapshot>>>,
        _scopes: Arc<Scopes>,
        _style: &OverlayStyle,
        ticks: Arc<AtomicU64>,
        commits: Arc<AtomicU64>,
        _ui_tick_tx: Option<async_channel::Sender<OverlayTick>>,
    ) -> Option<Self> {
        let _ = (ticks, commits);
        None
    }

    pub fn is_ready(&self) -> bool {
        false
    }

    pub fn wake(&self) {}

    pub fn wake_at_sample(
        &self,
        _start_sample: u64,
        _stop_at_sample: Option<u64>,
        _counting_in: bool,
    ) {
    }

    pub fn wake_for_stop(&self, _stop_sample: u64) {}

    pub fn set_monitoring_active(&self, _active: bool) {}

    pub fn sync_layout(&self, _layout: &OverlayLayout) {}

    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }

    pub fn commits(&self) -> u64 {
        self.commits.load(Ordering::Relaxed)
    }

    pub fn shutdown(&mut self) {}
}
