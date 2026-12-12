//! Reusable horizontal audio slider and vertical mixer fader components.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::StudioPalette;

type MouseDownHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>;
type FaderMouseDownHandler = Box<dyn Fn(&MouseDownEvent, f32, &mut Window, &mut App) + 'static>;

/// Reusable horizontal slider (`RenderOnce`) for volume, pan, send, or parameter controls.
///
/// Supports optional unity-tick markers, bipolar center-origin fills (for Pan),
/// custom fill colors, and an arbitrary `on_mouse_down` callback for root-level dragging.
#[derive(IntoElement)]
pub struct HorizontalSlider {
    id: ElementId,
    value: f32,
    min: f32,
    max: f32,
    unity: Option<f32>,
    bipolar: bool,
    width: Option<f32>,
    height: f32,
    label: Option<SharedString>,
    fill_color: u32,
    thumb_color: u32,
    palette: StudioPalette,
    on_mouse_down: Option<MouseDownHandler>,
    on_double_click: Option<MouseDownHandler>,
}

impl HorizontalSlider {
    pub fn new(id: impl Into<ElementId>, value: f32, min: f32, max: f32) -> Self {
        let palette = StudioPalette::DARK;
        Self {
            id: id.into(),
            value,
            min,
            max,
            unity: None,
            bipolar: false,
            width: Some(100.0),
            height: 16.0,
            label: None,
            fill_color: palette.accent_dim,
            thumb_color: palette.accent,
            palette,
            on_mouse_down: None,
            on_double_click: None,
        }
    }

    pub fn unity(mut self, unity: f32) -> Self {
        self.unity = Some(unity);
        self
    }

    pub fn bipolar(mut self) -> Self {
        self.bipolar = true;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Stretch to fill the parent's full width (`w_full()`).
    pub fn fill_width(mut self) -> Self {
        self.width = None;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn fill_color(mut self, hex: u32) -> Self {
        self.fill_color = hex;
        self
    }

    pub fn thumb_color(mut self, hex: u32) -> Self {
        self.thumb_color = hex;
        self
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }

    pub fn on_mouse_down(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_down = Some(Box::new(handler));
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

impl RenderOnce for HorizontalSlider {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let span = (self.max - self.min).max(f32::EPSILON);
        let norm = ((self.value - self.min) / span).clamp(0.0, 1.0);
        let p = self.palette;

        let (fill_left_rel, fill_w_rel) = if self.bipolar {
            if norm >= 0.5 {
                (0.5, norm - 0.5)
            } else {
                (norm, 0.5 - norm)
            }
        } else {
            (0.0, norm)
        };

        let unity_rel = self
            .unity
            .map(|u| ((u - self.min) / span).clamp(0.0, 1.0));

        let on_mouse_down = self.on_mouse_down;
        let on_double_click = self.on_double_click;
        let has_pointer_handler = on_mouse_down.is_some() || on_double_click.is_some();

        div()
            .id(self.id)
            .relative()
            .when_some(self.width, |el, w| el.w(px(w)))
            .when(self.width.is_none(), |el| el.w_full())
            .h(px(self.height))
            .rounded(px(2.0))
            .bg(rgb(p.bg_dark))
            .border_1()
            .border_color(rgb(p.border))
            .cursor_ew_resize()
            .overflow_hidden()
            .when(has_pointer_handler, |el| {
                el.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if ev.click_count >= 2 {
                        if let Some(ref dbl) = on_double_click {
                            cx.stop_propagation();
                            dbl(ev, window, cx);
                            return;
                        }
                    }
                    if let Some(ref down) = on_mouse_down {
                        down(ev, window, cx);
                    }
                })
            })
            // Fill bar
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(fill_left_rel))
                    .w(relative(fill_w_rel))
                    .bg(rgb(self.fill_color)),
            )
            // Optional center / unity tick
            .when_some(unity_rel, |el, ur| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(ur))
                        .w(px(1.0))
                        .bg(rgb(p.border_strong)),
                )
            })
            .when(self.bipolar && unity_rel.is_none(), |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(0.5))
                        .w(px(1.0))
                        .bg(rgb(p.border_strong)),
                )
            })
            // Thumb indicator
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(norm))
                    .ml(px(-1.0))
                    .w(px(2.0))
                    .bg(rgb(self.thumb_color)),
            )
            // Optional centered readout label
            .when_some(self.label, |el, label| {
                el.child(
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(rgb(p.text_primary))
                        .child(label),
                )
            })
    }
}

/// Reusable vertical mixer fader (`RenderOnce`) with unity tick and thumb cap.
#[derive(IntoElement)]
pub struct VerticalFader {
    id: ElementId,
    value: f32,
    min: f32,
    max: f32,
    unity: Option<f32>,
    width: f32,
    height: Option<f32>,
    palette: StudioPalette,
    on_mouse_down: Option<MouseDownHandler>,
    on_mouse_down_with_travel: Option<FaderMouseDownHandler>,
    on_double_click: Option<MouseDownHandler>,
}

impl VerticalFader {
    pub fn new(id: impl Into<ElementId>, value: f32, min: f32, max: f32) -> Self {
        Self {
            id: id.into(),
            value,
            min,
            max,
            unity: None,
            width: 22.0,
            height: Some(92.0),
            palette: StudioPalette::DARK,
            on_mouse_down: None,
            on_mouse_down_with_travel: None,
            on_double_click: None,
        }
    }

    pub fn unity(mut self, unity: f32) -> Self {
        self.unity = Some(unity);
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// Stretch to fill all available vertical space (`h_full()`).
    pub fn fill_height(mut self) -> Self {
        self.height = None;
        self
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }

    pub fn on_mouse_down(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_down = Some(Box::new(handler));
        self
    }

    /// Like [`Self::on_mouse_down`], also passing the exact rendered vertical travel
    /// distance in pixels (`actual_height - thumb_h`) for 1:1 mouse tracking.
    pub fn on_mouse_down_with_travel(
        mut self,
        handler: impl Fn(&MouseDownEvent, f32, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_down_with_travel = Some(Box::new(handler));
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

impl RenderOnce for VerticalFader {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let span = (self.max - self.min).max(f32::EPSILON);
        let norm = ((self.value - self.min) / span).clamp(0.0, 1.0);
        let thumb_h = 10.0;
        let unity_rel = self
            .unity
            .map(|u| 1.0 - ((u - self.min) / span).clamp(0.0, 1.0));
        let p = self.palette;
        let measured_h = Rc::new(Cell::new(self.height.unwrap_or(92.0)));
        let measured_h_paint = Rc::clone(&measured_h);
        let measured_h_click = Rc::clone(&measured_h);

        let on_mouse_down = self.on_mouse_down;
        let on_mouse_down_with_travel = self.on_mouse_down_with_travel;
        let on_double_click = self.on_double_click;
        let has_pointer_handler = on_mouse_down.is_some()
            || on_mouse_down_with_travel.is_some()
            || on_double_click.is_some();

        div()
            .id(self.id)
            .relative()
            .w(px(self.width))
            .when_some(self.height, |el, h| el.h(px(h)))
            .when(self.height.is_none(), |el| el.h_full())
            .flex()
            .items_center()
            .justify_center()
            .cursor_ns_resize()
            .when(has_pointer_handler, |el| {
                el.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if ev.click_count >= 2 {
                        if let Some(ref dbl) = on_double_click {
                            cx.stop_propagation();
                            dbl(ev, window, cx);
                            return;
                        }
                    }
                    if let Some(ref down) = on_mouse_down {
                        down(ev, window, cx);
                    }
                    if let Some(ref down_travel) = on_mouse_down_with_travel {
                        let travel = (measured_h_click.get() - thumb_h).max(1.0);
                        down_travel(ev, travel, window, cx);
                    }
                })
            })
            // Measure actual rendered height for 1:1 mouse drag tracking
            .child(
                canvas(
                    move |bounds, _w, _cx| {
                        measured_h_paint.set(f32::from(bounds.size.height));
                    },
                    |_bounds, _, _w, _cx| {},
                )
                .absolute()
                .inset_0(),
            )
            // Center rail
            .child(
                div()
                    .w(px(3.0))
                    .h_full()
                    .rounded(px(1.5))
                    .bg(rgb(p.bg_dark))
                    .border_1()
                    .border_color(rgb(p.border)),
            )
            // Usable travel track (inset bottom by thumb_h so relative(0..1) maps cleanly)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom(px(thumb_h))
                    .left_0()
                    .right_0()
                    // Unity tick (centered vertically on the thumb center)
                    .when_some(unity_rel, |el, ur| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(2.0))
                                .right(px(2.0))
                                .top(relative(ur))
                                .mt(px(thumb_h * 0.5))
                                .h(px(1.0))
                                .bg(rgb(p.border_strong)),
                        )
                    })
                    // Fader cap
                    .child(
                        div()
                            .absolute()
                            .left(px(1.0))
                            .right(px(1.0))
                            .top(relative(1.0 - norm))
                            .h(px(thumb_h))
                            .rounded(px(2.0))
                            .bg(rgb(p.text_primary))
                            .border_1()
                            .border_color(rgb(p.bg_dark))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().w(px(12.0)).h(px(1.5)).bg(rgb(p.bg_dark))),
                    ),
            )
    }
}
