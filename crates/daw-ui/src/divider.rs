//! Panel resize gutter: a dark seam between stacked panels with a centered grip.
//!
//! Pair [`panel_divider_appearance`] (passed to a resizable group's
//! `with_handle_appearance`) with `panels.gutter` of top padding and
//! `colors.seam` background on every panel after the first. The gutter makes
//! the panel boundary obvious and the grip marks where to grab it. A panel that is
//! resized in steps has a [`panel_edge`] instead, which looks the same.

use std::rc::Rc;

use gpui_kit::{
    base::{ResizeHandleContext, ResizeHandleRenderer, ResizeHandleState},
    *,
};

use crate::theme::theme;

/// Static (no animation) divider: a grip centered in the gutter
/// that lengthens and brightens on hover and turns accent while dragging.
pub fn panel_divider_appearance() -> ResizeHandleRenderer {
    Rc::new(|handle: &ResizeHandleContext, _window, _cx| {
        let t = theme();
        let (p, m) = (&t.colors, &t.panels);
        let (length, color) = match handle.state() {
            ResizeHandleState::Idle => (m.grip_idle, p.seam_grip),
            ResizeHandleState::Hovered => (m.grip_hover, p.text_muted),
            ResizeHandleState::Pressed | ResizeHandleState::Dragging => (m.grip_drag, p.accent),
        };
        // The handle's content box is the 1px line at the panel's leading edge;
        // offset the grip so it sits centered in the gutter below/right of it.
        let offset = px((m.gutter - m.grip) * 0.5);
        let grip = div().flex_none().rounded_full().bg(rgb(color));
        let line = div().flex_none().flex().justify_center();
        Some(
            match handle.axis() {
                Axis::Horizontal => line
                    .flex_col()
                    .w(px(t.stroke.thin))
                    .h_full()
                    .child(grip.w(px(m.grip)).h(px(length)).ml(offset)),
                _ => line
                    .h(px(t.stroke.thin))
                    .w_full()
                    .child(grip.h(px(m.grip)).w(px(length)).mt(offset)),
            }
            .into_any_element(),
        )
    })
}

/// The edge above a panel whose height the app sets itself. Lies over the gutter at the top of the
/// panel, which must be `relative`. Give it an `on_mouse_down`.
pub fn panel_edge(id: &'static str, dragging: bool) -> impl InteractiveElement + IntoElement {
    let t = theme();
    let (p, m) = (&t.colors, &t.panels);
    let (length, color) = if dragging { (m.grip_drag, p.accent) } else { (m.grip_idle, p.seam_grip) };
    // Easier to hit than the gutter alone.
    let reach = t.space.s2;
    div()
        .id(id)
        .group(id)
        .absolute()
        .top(px(-reach))
        .left_0()
        .right_0()
        .h(px(m.gutter + 2.0 * reach))
        .flex()
        .items_center()
        .justify_center()
        .cursor_ns_resize()
        .child(
            div()
                .flex_none()
                .rounded_full()
                .h(px(m.grip))
                .w(px(length))
                .bg(rgb(color))
                .group_hover(id, |s| s.w(px(m.grip_hover)).bg(rgb(p.text_muted))),
        )
        .test_support()
}
