//! What shows the sound as it is now, such as meters.
//!
//! Where a playhead goes is known in advance, so it glides there between the slow ticks of the
//! overlay. A level is not, so it has to be drawn often to be on time. Nearly all of the cost is
//! in waking up and committing, not in what is drawn. That is why all live views share one clock
//! ([`LIVE_TICK_SECS`]) and one commit: another view adds little, another timer as much as the
//! first.

use super::*;

/// Something on the live clock. Nothing may be lost between two reads: let the audio thread sum
/// up what happened, as `daw-engine/src/graph/meter.rs` does, or put it in a ring buffer.
pub(super) trait LiveView {
    /// The clock only runs while a view is in view.
    fn is_in_view(&self, layout: &OverlayLayout) -> bool;

    /// Take over what the audio thread published last. Returns whether there is still something
    /// to show, which keeps the clock running after playback stops.
    fn read(&mut self) -> bool;

    /// Draw what was read last. With `layout_only`, only where the layout changed.
    fn show(&mut self, layout: &OverlayLayout, layout_only: bool, commit: &mut Commit);
}

/// All live views, in the order they are drawn.
pub(super) struct LiveViews(pub(super) Vec<Box<dyn LiveView>>);

impl LiveViews {
    pub(super) fn is_in_view(&self, layout: &OverlayLayout) -> bool {
        self.0.iter().any(|view| view.is_in_view(layout))
    }

    pub(super) fn read(&mut self) -> bool {
        self.0.iter_mut().fold(false, |active, view| view.read() || active)
    }

    pub(super) fn show(&mut self, layout: &OverlayLayout, layout_only: bool, commit: &mut Commit) {
        for view in &mut self.0 {
            view.show(layout, layout_only, commit);
        }
    }
}
