//! A knob for a value between 0 and 1.

use std::f32::consts::PI;

use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::{
    slider::{DragStartHandler, MouseDownHandler, SliderDrag, on_pointer},
    theme::theme,
};

/// Where the scale starts and ends, in radians clockwise from the top.
const START: f32 = -0.75 * PI;
const END: f32 = 0.75 * PI;

/// A knob to drag up and down. One without `on_drag_start` is dimmed.
#[derive(IntoElement)]
pub struct Knob {
    id: ElementId,
    value: f32,
    bipolar: bool,
    color: u32,
    on_drag_start: Option<DragStartHandler>,
    on_double_click: Option<MouseDownHandler>,
}

impl Knob {
    pub fn new(id: impl Into<ElementId>, value: f32) -> Self {
        Self {
            id: id.into(),
            value: value.clamp(0.0, 1.0),
            bipolar: false,
            color: theme().colors.accent,
            on_drag_start: None,
            on_double_click: None,
        }
    }

    /// Show the value from the middle of the scale.
    pub fn bipolar(mut self, bipolar: bool) -> Self {
        self.bipolar = bipolar;
        self
    }

    pub fn color(mut self, hex: u32) -> Self {
        self.color = hex;
        self
    }

    pub fn on_drag_start(
        mut self,
        handler: impl Fn(SliderDrag, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_drag_start = Some(Box::new(handler));
        self
    }

    pub fn on_double_click(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_double_click = Some(Box::new(handler));
        self
    }
}

fn angle(value: f32) -> f32 {
    START + value * (END - START)
}

/// The part of the scale that is lit.
fn lit(value: f32, bipolar: bool) -> (f32, f32) {
    let from = if bipolar { 0.5 } else { 0.0 };
    (angle(value.min(from)), angle(value.max(from)))
}

fn on_circle(center: Point<Pixels>, radius: f32, angle: f32) -> Point<Pixels> {
    center + point(px(radius * angle.sin()), px(-radius * angle.cos()))
}

fn paint_arc(window: &mut Window, center: Point<Pixels>, radius: f32, (from, to): (f32, f32), color: Rgba) {
    // Lines of about a pixel and a half look round.
    let steps = ((to - from) * radius / 1.5).ceil();
    if steps < 1.0 {
        return;
    }
    let mut arc = PathBuilder::stroke(px(theme().stroke.thick));
    arc.move_to(on_circle(center, radius, from));
    for step in 1..=steps as usize {
        arc.line_to(on_circle(center, radius, from + (to - from) * step as f32 / steps));
    }
    if let Ok(path) = arc.build() {
        window.paint_path(path, color);
    }
}

impl RenderOnce for Knob {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        let (value, bipolar, color) = (self.value, self.bipolar, self.color);
        let enabled = self.on_drag_start.is_some();
        let drag = move |start| SliderDrag::vertical(value, start, t.slider.knob_travel);
        let knob = div()
            .id(self.id)
            .flex_none()
            .size(px(t.slider.knob))
            .when(enabled, |el| el.cursor_ns_resize());
        on_pointer(knob, drag, self.on_drag_start, self.on_double_click)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let center = bounds.center();
                        let line = t.stroke.thick;
                        let ring = (f32::from(bounds.size.width) - line) * 0.5;
                        paint_arc(window, center, ring, (START, END), rgb(p.bg_inset));
                        paint_arc(window, center, ring, lit(value, bipolar), rgb(color));

                        let cap = ring - line - t.stroke.thin;
                        let across = px(cap * 2.0);
                        let mut body = fill(
                            Bounds::centered_at(center, size(across, across)),
                            rgb(p.bg_elevated),
                        );
                        body.corner_radii = Corners::all(px(cap));
                        body.border_widths = Edges::all(px(t.stroke.thin));
                        body.border_color = rgb(p.border_strong).into();
                        window.paint_quad(body);

                        let mut hand = PathBuilder::stroke(px(line));
                        hand.move_to(on_circle(center, cap * 0.35, angle(value)));
                        hand.line_to(on_circle(center, cap, angle(value)));
                        if let Ok(path) = hand.build() {
                            let hand = if enabled { p.text_primary } else { p.text_muted };
                            window.paint_path(path, rgb(hand));
                        }
                    },
                )
                .size_full(),
            )
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use super::{START, angle, lit};

    #[test]
    fn a_bipolar_knob_is_lit_from_the_top() {
        assert_eq!(lit(0.25, false), (START, angle(0.25)));
        assert_eq!(lit(0.75, true), (0.0, angle(0.75)));
        assert_eq!(lit(0.25, true), (angle(0.25), 0.0));
        assert_eq!(lit(0.5, true), (0.0, 0.0));
    }
}
