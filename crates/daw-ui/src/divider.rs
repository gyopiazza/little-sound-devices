//! Panel resize gutter: a dark seam between stacked panels with a centered grip.
//!
//! Pair [`panel_divider_appearance`] (passed to a resizable group's
//! `with_handle_appearance`) with [`PANEL_GUTTER`] of top padding and
//! `palette.seam` background on every panel after the first. The gutter makes
//! the panel boundary obvious and the grip marks where to grab it.

use std::rc::Rc;

use gpui_kit::{
    base::{ResizeHandleContext, ResizeHandleRenderer, ResizeHandleState},
    *,
};

use crate::theme::StudioPalette;

/// Height (or width, for horizontal groups) of the seam between panels.
pub const PANEL_GUTTER: f32 = 3.0;

const GRIP_THICKNESS: f32 = 2.0;

/// Static (no animation) divider: a grip centered in the [`PANEL_GUTTER`]
/// that lengthens and brightens on hover and turns accent while dragging.
pub fn panel_divider_appearance(palette: StudioPalette) -> ResizeHandleRenderer {
    Rc::new(move |handle: &ResizeHandleContext, _window, _cx| {
        let (length, color) = match handle.state() {
            ResizeHandleState::Idle => (28.0, palette.seam_grip),
            ResizeHandleState::Hovered => (48.0, palette.text_muted),
            ResizeHandleState::Pressed | ResizeHandleState::Dragging => (64.0, palette.accent),
        };
        // The handle's content box is the 1px line at the panel's leading edge;
        // offset the grip so it sits centered in the gutter below/right of it.
        let offset = px((PANEL_GUTTER - GRIP_THICKNESS) * 0.5);
        let grip = div().flex_none().rounded_full().bg(rgb(color));
        let line = div().flex_none().flex().justify_center();
        Some(
            match handle.axis() {
                Axis::Horizontal => line
                    .flex_col()
                    .w(px(1.0))
                    .h_full()
                    .child(grip.w(px(GRIP_THICKNESS)).h(px(length)).ml(offset)),
                _ => line
                    .h(px(1.0))
                    .w_full()
                    .child(grip.h(px(GRIP_THICKNESS)).w(px(length)).mt(offset)),
            }
            .into_any_element(),
        )
    })
}
