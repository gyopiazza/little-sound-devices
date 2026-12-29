//! Reusable horizontal audio slider and vertical mixer fader components.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::*;

use crate::{parts::nested_radius, text::paint_text_cached, theme::theme};

pub(crate) type MouseDownHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>;
pub(crate) type DragStartHandler = Box<dyn Fn(SliderDrag, &mut Window, &mut App) + 'static>;

/// A slider being dragged. The value moves as far as the pointer does, whatever size the slider
/// is drawn at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderDrag {
    start_value: f32,
    min: f32,
    max: f32,
    start: Point<Pixels>,
    /// How far the pointer moves from `min` to `max`; along y, upwards, if `vertical`.
    travel: f32,
    vertical: bool,
}

impl SliderDrag {
    /// Of a value between 0 and 1, up and down.
    pub(crate) fn vertical(start_value: f32, start: Point<Pixels>, travel: f32) -> Self {
        Self { start_value, min: 0.0, max: 1.0, start, travel, vertical: true }
    }

    pub fn value_at(&self, pointer: Point<Pixels>) -> f32 {
        let moved = if self.vertical {
            self.start.y - pointer.y
        } else {
            pointer.x - self.start.x
        };
        let change = f32::from(moved) / self.travel.max(1.0) * (self.max - self.min);
        (self.start_value + change).clamp(self.min, self.max)
    }

    /// The mouse cursor over the slider, to keep while dragging it.
    pub fn cursor(&self) -> CursorStyle {
        if self.vertical {
            CursorStyle::ResizeUpDown
        } else {
            CursorStyle::ResizeLeftRight
        }
    }
}

/// Mouse handling shared by sliders and knobs.
pub(crate) fn on_pointer<E: InteractiveElement>(
    el: E,
    drag: impl Fn(Point<Pixels>) -> SliderDrag + 'static,
    on_drag_start: Option<DragStartHandler>,
    on_double_click: Option<MouseDownHandler>,
) -> E {
    if on_drag_start.is_none() && on_double_click.is_none() {
        return el;
    }
    el.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
        cx.stop_propagation();
        match (&on_double_click, &on_drag_start) {
            (Some(double_click), _) if ev.click_count >= 2 => double_click(ev, window, cx),
            (_, Some(start)) => start(drag(ev.position), window, cx),
            _ => {}
        }
    })
}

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
    height: f32,
    label: Option<SharedString>,
    fill_color: u32,
    thumb_color: u32,
    on_drag_start: Option<DragStartHandler>,
    on_double_click: Option<MouseDownHandler>,
}

impl HorizontalSlider {
    pub fn new(id: impl Into<ElementId>, value: f32, min: f32, max: f32) -> Self {
        let t = theme();
        let p = &t.colors;
        Self {
            id: id.into(),
            value,
            min,
            max,
            unity: None,
            bipolar: false,
            height: t.control.small,
            label: None,
            fill_color: p.accent_dim,
            thumb_color: p.accent,
            on_drag_start: None,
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

impl RenderOnce for HorizontalSlider {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let span = (self.max - self.min).max(f32::EPSILON);
        let norm = ((self.value - self.min) / span).clamp(0.0, 1.0);
        let p = &t.colors;

        let (fill_left_rel, fill_w_rel) = if self.bipolar {
            if norm >= 0.5 {
                (0.5, norm - 0.5)
            } else {
                (norm, 0.5 - norm)
            }
        } else {
            (0.0, norm)
        };

        let unity_rel = self.unity.map(|u| ((u - self.min) / span).clamp(0.0, 1.0));
        let marker_rel = unity_rel.or(if self.bipolar { Some(0.5) } else { None });

        let rendered_w = Rc::new(Cell::new(0.0f32));
        let measured_w = Rc::clone(&rendered_w);
        let (start_value, min, max) = (self.value, self.min, self.max);
        let drag = move |start| SliderDrag {
            start_value,
            min,
            max,
            start,
            travel: rendered_w.get() - 2.0 * t.stroke.thin,
            vertical: false,
        };
        let fill_color = self.fill_color;
        let thumb_color = self.thumb_color;
        let label = self.label;

        let track = div()
            .id(self.id)
            .relative()
            .w_full()
            .h(px(self.height))
            .cursor_ew_resize();
        on_pointer(track, drag, self.on_drag_start, self.on_double_click)
            .child(
                canvas(
                    move |bounds, _, _| measured_w.set(f32::from(bounds.size.width)),
                    move |bounds, _, window, cx| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        if w <= 1.0 || h <= 1.0 {
                            return;
                        }
                        let mut track = fill(bounds, rgb(p.bg_dark));
                        track.corner_radii = Corners::all(px(t.radius.medium));
                        track.border_widths = Edges::all(px(t.stroke.thin));
                        track.border_color = rgb(p.border).into();
                        window.paint_quad(track);

                        let edge = t.stroke.thin;
                        let inner_x = ox + edge;
                        let inner_y = oy + edge;
                        let inner_w = (w - 2.0 * edge).max(0.0);
                        let inner_h = (h - 2.0 * edge).max(0.0);

                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: Bounds::new(
                                    point(px(inner_x), px(inner_y)),
                                    size(px(inner_w), px(inner_h)),
                                ),
                            }),
                            |window| {
                                if fill_w_rel > 0.001 && inner_w > 0.0 {
                                    let mut bar = fill(
                                        Bounds::new(
                                            point(px(inner_x + inner_w * fill_left_rel), px(inner_y)),
                                            size(px(inner_w * fill_w_rel), px(inner_h)),
                                        ),
                                        rgb(fill_color),
                                    );
                                    // Round where it meets an end of the track.
                                    let round = |meets: bool| {
                                        px(if meets { nested_radius(t.radius.medium, edge) } else { 0.0 })
                                    };
                                    let left = round(fill_left_rel <= 0.0);
                                    let right = round(fill_left_rel + fill_w_rel >= 1.0);
                                    bar.corner_radii = Corners {
                                        top_left: left,
                                        bottom_left: left,
                                        top_right: right,
                                        bottom_right: right,
                                    };
                                    window.paint_quad(bar);
                                }
                                if let Some(mr) = marker_rel {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(inner_x + inner_w * mr), px(inner_y)),
                                            size(px(t.stroke.thin), px(inner_h)),
                                        ),
                                        rgb(p.border_strong),
                                    ));
                                }
                                let thumb = t.stroke.thick;
                                let tx = (inner_x + inner_w * norm - thumb * 0.5)
                                    .clamp(inner_x, (inner_x + inner_w - thumb).max(inner_x));
                                window.paint_quad(fill(
                                    Bounds::new(point(px(tx), px(inner_y)), size(px(thumb), px(inner_h))),
                                    rgb(thumb_color),
                                ));
                                if let Some(ref label) = label {
                                    paint_text_cached(
                                        window,
                                        cx,
                                        label,
                                        t.text.label,
                                        p.text_primary,
                                        rgb(p.text_primary).into(),
                                        point(px(ox), px(oy)),
                                        h,
                                        TextAlign::Center,
                                        Some(px(w)),
                                    );
                                }
                            },
                        );
                    },
                )
                .size_full(),
            )
            .test_support()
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
    is_bare: bool,
    on_drag_start: Option<DragStartHandler>,
    on_double_click: Option<MouseDownHandler>,
}

impl VerticalFader {
    pub fn new(id: impl Into<ElementId>, value: f32, min: f32, max: f32) -> Self {
        let t = theme();
        Self {
            id: id.into(),
            value,
            min,
            max,
            unity: None,
            width: t.slider.fader_w,
            is_bare: false,
            on_drag_start: None,
            on_double_click: None,
        }
    }

    pub fn unity(mut self, unity: f32) -> Self {
        self.unity = Some(unity);
        self
    }

    /// Leave out the cap, for something else to draw.
    pub fn bare(mut self, is_bare: bool) -> Self {
        self.is_bare = is_bare;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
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

impl RenderOnce for VerticalFader {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let span = (self.max - self.min).max(f32::EPSILON);
        let norm = ((self.value - self.min) / span).clamp(0.0, 1.0);
        let unity_rel = self
            .unity
            .map(|u| 1.0 - ((u - self.min) / span).clamp(0.0, 1.0));
        let p = &t.colors;
        let cap_h = t.slider.fader_cap;
        let is_bare = self.is_bare;
        let measured_h = Rc::new(Cell::new(cap_h));
        let measured_h_paint = Rc::clone(&measured_h);
        let (start_value, min, max) = (self.value, self.min, self.max);
        let drag = move |start| SliderDrag {
            start_value,
            min,
            max,
            start,
            travel: measured_h.get() - cap_h,
            vertical: true,
        };

        let rail = div()
            .id(self.id)
            .relative()
            .w(px(self.width))
            .h_full()
            .cursor_ns_resize();
        on_pointer(rail, drag, self.on_drag_start, self.on_double_click)
            .child(
                canvas(
                    move |bounds, _w, _cx| {
                        measured_h_paint.set(f32::from(bounds.size.height));
                    },
                    move |bounds, _, window, _cx| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        if w <= 2.0 || h <= cap_h {
                            return;
                        }
                        let travel = (h - cap_h).max(1.0);

                        // Center rail (full height)
                        let rail_w = t.slider.fader_rail;
                        let rail_x = ox + (w - rail_w) * 0.5;
                        let mut rail = fill(
                            Bounds::new(point(px(rail_x), px(oy)), size(px(rail_w), px(h))),
                            rgb(p.bg_dark),
                        );
                        rail.corner_radii = Corners::all(px(t.radius.small));
                        rail.border_widths = Edges::all(px(t.stroke.thin));
                        rail.border_color = rgb(p.border).into();
                        window.paint_quad(rail);

                        // Unity tick centered vertically on thumb travel
                        if let Some(ur) = unity_rel {
                            let uy = oy + ur * travel + cap_h * 0.5;
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox + t.space.s2), px(uy)),
                                    size(px((w - 2.0 * t.space.s2).max(0.0)), px(t.stroke.thin)),
                                ),
                                rgb(p.border_strong),
                            ));
                        }

                        if is_bare {
                            return;
                        }
                        // Fader cap with dark border and center grip line
                        let cap_y = oy + (1.0 - norm) * travel;
                        let cap_w = (w - 2.0 * t.stroke.thin).max(2.0);
                        let mut cap = fill(
                            Bounds::new(point(px(ox + t.stroke.thin), px(cap_y)), size(px(cap_w), px(cap_h))),
                            rgb(p.text_primary),
                        );
                        cap.corner_radii = Corners::all(px(t.radius.small));
                        cap.border_widths = Edges::all(px(t.stroke.thin));
                        cap.border_color = rgb(p.bg_dark).into();
                        window.paint_quad(cap);

                        let grip_w = t.slider.fader_grip.min((cap_w - 4.0).max(2.0));
                        let grip_x = ox + (w - grip_w) * 0.5;
                        let grip_y = cap_y + (cap_h - t.stroke.thick) * 0.5;
                        window.paint_quad(fill(
                            Bounds::new(point(px(grip_x), px(grip_y)), size(px(grip_w), px(t.stroke.thick))),
                            rgb(p.bg_dark),
                        ));
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px};

    use super::SliderDrag;

    #[test]
    fn a_drag_over_the_whole_slider_covers_its_range() {
        let pan = SliderDrag {
            start_value: 0.0,
            min: -1.0,
            max: 1.0,
            start: point(px(10.0), px(5.0)),
            travel: 80.0,
            vertical: false,
        };
        assert_eq!(pan.value_at(point(px(50.0), px(99.0))), 1.0);
        assert_eq!(pan.value_at(point(px(-10.0), px(5.0))), -0.5);
        assert_eq!(pan.value_at(point(px(500.0), px(5.0))), 1.0);

        let fader = SliderDrag { vertical: true, ..pan };
        assert_eq!(fader.value_at(point(px(10.0), px(-15.0))), 0.5);
    }
}
