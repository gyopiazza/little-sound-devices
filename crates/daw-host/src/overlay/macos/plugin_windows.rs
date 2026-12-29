//! Open plugin windows that have to be told what automation does.

use super::*;

/// Ticks of the live clock from one time to the next. A plugin draws its whole window for it.
const TICKS: usize = 3;

pub(super) struct PluginWindows {
    tx: async_channel::Sender<OverlayTick>,
    ticks: usize,
}

impl PluginWindows {
    pub(super) fn new(tx: async_channel::Sender<OverlayTick>) -> Self {
        Self { tx, ticks: 0 }
    }
}

impl LiveView for PluginWindows {
    fn is_in_view(&self, layout: &OverlayLayout) -> bool {
        layout.automates_open_window
    }

    /// Nothing moves after playback stops.
    fn read(&mut self) -> bool {
        false
    }

    fn show(&mut self, layout: &OverlayLayout, layout_only: bool, _: &mut Commit) {
        if layout_only || !layout.automates_open_window {
            return;
        }
        self.ticks = (self.ticks + 1) % TICKS;
        if self.ticks == 0 {
            let _ = self.tx.try_send(OverlayTick::PluginWindows);
        }
    }
}
