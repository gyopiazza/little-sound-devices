//! Pieces that panels are put together from. Each is an element that is styled, but not laid out
//! any further, so that a view adds its own children, handlers and padding.

use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::{input::field_line_height, theme::theme};

/// The space beside a control at the end of a bar: as much as there is above and below it. In a
/// frame with a border, take off the width of the border, which padding comes on top of.
pub fn end_inset(bar: f32, control: f32) -> f32 {
    (bar - control) * 0.5
}

/// The corner radius of what sits in a rounded corner, `gap` away from the outer edge of what it is
/// in, border included: with it the two curves share a centre, and the gap is as wide in the corner
/// as along the sides.
pub fn nested_radius(outer: f32, gap: f32) -> f32 {
    (outer - gap).max(0.0)
}

/// The bar at the top of a panel, or of a section in it. It is padded for text: where a control is
/// at an end of it, pad that end with [`header_end_inset`].
pub fn panel_header() -> Div {
    let t = theme();
    div()
        .flex_none()
        .h(px(t.control.large))
        .px(px(t.space.s12))
        .bg(rgb(t.colors.bg_panel))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(t.colors.border))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
}

/// The [`end_inset`] of a control in a [`panel_header`].
pub fn header_end_inset() -> f32 {
    let t = theme();
    end_inset(t.control.large, t.control.small)
}

pub fn panel_title(title: impl Into<SharedString>) -> Div {
    let t = theme();
    div()
        .text_size(px(t.text.title))
        .font_weight(t.weight.strong)
        .text_color(rgb(t.colors.text_primary))
        .child(title.into())
}

/// What an empty panel says.
pub fn panel_message(message: impl Into<SharedString>) -> Div {
    let t = theme();
    div()
        .text_size(px(t.text.body))
        .text_color(rgb(t.colors.text_muted))
        .child(message.into())
}

/// The square in the colour of a track or clip.
pub fn swatch(color: Rgba) -> Div {
    let t = theme();
    div().flex_none().size(px(t.parts.dot)).rounded(px(t.radius.small)).bg(color)
}

/// Children below each other, as wide as there is room.
pub fn stack(gap: f32) -> Div {
    div().w_full().min_w_0().flex().flex_col().gap(px(gap))
}

/// A line between two groups of controls.
pub fn vertical_rule(height: f32) -> Div {
    let t = theme();
    div().w(px(t.stroke.thin)).h(px(height)).bg(rgb(t.colors.border))
}

/// What follows the pointer while something is dragged.
pub fn drag_preview() -> Div {
    let t = theme();
    div()
        .bg(rgb(t.colors.bg_elevated))
        .border(px(t.stroke.thin))
        .border_color(rgb(t.colors.accent))
        .text_size(px(t.text.body))
        .text_color(rgb(t.colors.text_primary))
}

/// The arrow that shows and hides what belongs to a row.
pub fn fold_arrow(id: impl Into<ElementId>, unfolded: bool, color: u32) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .flex_none()
        .size(px(t.control.small))
        .rounded(px(t.radius.small))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(t.colors.bg_elevated)))
        .text_size(px(t.text.caption))
        .text_color(rgb(color))
        .child(if unfolded { t.glyph.unfolded } else { t.glyph.folded })
}

/// The place of a name that can be edited, as high as the field that replaces it.
pub fn name_label(id: impl Into<ElementId>, name: impl Into<SharedString>) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(t.control.small))
        .flex()
        .items_center()
        .text_size(px(t.text.body))
        .line_height(px(field_line_height(t.control.small)))
        .font_weight(t.weight.medium)
        .text_color(rgb(t.colors.text_primary))
        .child(div().w_full().truncate().child(name.into()))
}

/// A small framed field in a bar of controls.
pub fn control_frame(id: impl Into<ElementId>) -> Stateful<Div> {
    let t = theme();
    let p = &t.colors;
    div()
        .id(id)
        .flex_none()
        .h(px(t.control.small))
        .rounded(px(t.radius.medium))
        .bg(rgb(p.bg_dark))
        .border(px(t.stroke.thin))
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(t.space.s4))
        .text_size(px(t.text.caption))
        .text_color(rgb(p.text_primary))
}

/// A [`control_frame`] with a value to drag.
pub fn control_field(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    let t = theme();
    let frame = control_frame(id);
    if enabled {
        // Also while dragging, when nothing is hovered.
        let lit = |s: StyleRefinement| s.border_color(rgb(theme().colors.accent));
        frame.hover(lit).active(lit)
    } else {
        frame.opacity(t.opacity.disabled)
    }
}

/// The value in a [`control_field`], next to what it is called.
pub fn field_value(value: impl Into<SharedString>) -> Div {
    let t = theme();
    div()
        .text_size(px(t.text.label))
        .font_weight(t.weight.medium)
        .text_color(rgb(t.colors.text_primary))
        .child(value.into())
}

/// One of several buttons side by side of which one is on.
pub fn segment(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let t = theme();
    let p = &t.colors;
    let (bg, border, text, weight) = if active {
        (p.accent, p.accent, p.bg_dark, t.weight.strong)
    } else {
        (p.bg_surface, p.border, p.text_primary, t.weight.regular)
    };
    div()
        .id(id)
        .flex_1()
        .h(px(t.control.small))
        .rounded(px(t.radius.medium))
        .bg(rgb(bg))
        .when(!active, |el| el.hover(|s| s.bg(rgb(p.bg_elevated))))
        .border(px(t.stroke.thin))
        .border_color(rgb(border))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(t.text.caption))
        .font_weight(weight)
        .text_color(rgb(text))
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::{end_inset, nested_radius};
    use crate::theme::theme;

    #[test]
    fn a_control_in_a_frame_as_round_as_a_button_is_still_round() {
        let t = theme();
        assert!(nested_radius(t.radius.medium, t.stroke.thin + t.space.s2) > 0.0);
        let gap = end_inset(t.control.large, t.control.small);
        assert_eq!(nested_radius(t.radius.small, gap), 0.0);
    }
}
