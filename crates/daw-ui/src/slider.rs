//! Reusable horizontal audio slider and vertical mixer fader components.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::{StudioPalette, paint_text_cached};

type MouseDownHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>;
type DragStartHandler = Box<dyn Fn(SliderDrag, &mut Window, &mut App) + 'static>;

/// Height of the cap of a [`VerticalFader`].
const THUMB_H: f32 = 10.0;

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
    pub fn value_at(&self, pointer: Point<Pixels>) -> f32 {
        let moved = if self.vertical {
            self.start.y - pointer.y
        } else {
            pointer.x - self.start.x
        };
        let change = f32::from(moved) / self.travel.max(1.0) * (self.max - self.min);
        (self.start_value + change).clamp(self.min, self.max)
    }
}

/// Mouse handling shared by both sliders.
fn on_pointer<E: InteractiveElement>(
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
    width: Option<f32>,
    height: f32,
    label: Option<SharedString>,
    fill_color: u32,
    thumb_color: u32,
    palette: StudioPalette,
    on_drag_start: Option<DragStartHandler>,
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

        let unity_rel = self.unity.map(|u| ((u - self.min) / span).clamp(0.0, 1.0));
        let marker_rel = unity_rel.or(if self.bipolar { Some(0.5) } else { None });

        let rendered_w = Rc::new(Cell::new(self.width.unwrap_or(100.0)));
        let measured_w = Rc::clone(&rendered_w);
        let (start_value, min, max) = (self.value, self.min, self.max);
        let drag = move |start| SliderDrag {
            start_value,
            min,
            max,
            start,
            travel: rendered_w.get() - 2.0,
            vertical: false,
        };
        let fill_color = self.fill_color;
        let thumb_color = self.thumb_color;
        let label = self.label;

        let track = div()
            .id(self.id)
            .relative()
            .when_some(self.width, |el, w| el.w(px(w)))
            .when(self.width.is_none(), |el| el.w_full())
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
                        track.corner_radii = Corners::all(px(2.0));
                        track.border_widths = Edges::all(px(1.0));
                        track.border_color = rgb(p.border).into();
                        window.paint_quad(track);

                        let inner_x = ox + 1.0;
                        let inner_y = oy + 1.0;
                        let inner_w = (w - 2.0).max(0.0);
                        let inner_h = (h - 2.0).max(0.0);

                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: Bounds::new(
                                    point(px(inner_x), px(inner_y)),
                                    size(px(inner_w), px(inner_h)),
                                ),
                            }),
                            |window| {
                                if fill_w_rel > 0.001 && inner_w > 0.0 {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(inner_x + inner_w * fill_left_rel), px(inner_y)),
                                            size(px(inner_w * fill_w_rel), px(inner_h)),
                                        ),
                                        rgb(fill_color),
                                    ));
                                }
                                if let Some(mr) = marker_rel {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(inner_x + inner_w * mr), px(inner_y)),
                                            size(px(1.0), px(inner_h)),
                                        ),
                                        rgb(p.border_strong),
                                    ));
                                }
                                let tx = (inner_x + inner_w * norm - 1.0)
                                    .clamp(inner_x, (inner_x + inner_w - 2.0).max(inner_x));
                                window.paint_quad(fill(
                                    Bounds::new(point(px(tx), px(inner_y)), size(px(2.0), px(inner_h))),
                                    rgb(thumb_color),
                                ));
                                if let Some(ref label) = label {
                                    let text_h = 12.0;
                                    let text_y = oy + ((h - text_h) * 0.5).max(0.0);
                                    paint_text_cached(
                                        window,
                                        cx,
                                        label,
                                        10.0,
                                        p.text_primary,
                                        rgb(p.text_primary).into(),
                                        point(px(ox), px(text_y)),
                                        text_h,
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
    height: Option<f32>,
    palette: StudioPalette,
    on_drag_start: Option<DragStartHandler>,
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
            on_drag_start: None,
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
        let span = (self.max - self.min).max(f32::EPSILON);
        let norm = ((self.value - self.min) / span).clamp(0.0, 1.0);
        let unity_rel = self
            .unity
            .map(|u| 1.0 - ((u - self.min) / span).clamp(0.0, 1.0));
        let p = self.palette;
        let measured_h = Rc::new(Cell::new(self.height.unwrap_or(92.0)));
        let measured_h_paint = Rc::clone(&measured_h);
        let (start_value, min, max) = (self.value, self.min, self.max);
        let drag = move |start| SliderDrag {
            start_value,
            min,
            max,
            start,
            travel: measured_h.get() - THUMB_H,
            vertical: true,
        };

        let rail = div()
            .id(self.id)
            .relative()
            .w(px(self.width))
            .when_some(self.height, |el, h| el.h(px(h)))
            .when(self.height.is_none(), |el| el.h_full())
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
                        if w <= 2.0 || h <= THUMB_H {
                            return;
                        }
                        let travel = (h - THUMB_H).max(1.0);

                        // Center rail (3px wide, full height)
                        let rail_w = 3.0;
                        let rail_x = ox + (w - rail_w) * 0.5;
                        let mut rail = fill(
                            Bounds::new(point(px(rail_x), px(oy)), size(px(rail_w), px(h))),
                            rgb(p.bg_dark),
                        );
                        rail.corner_radii = Corners::all(px(1.5));
                        rail.border_widths = Edges::all(px(1.0));
                        rail.border_color = rgb(p.border).into();
                        window.paint_quad(rail);

                        // Unity tick centered vertically on thumb travel
                        if let Some(ur) = unity_rel {
                            let uy = oy + ur * travel + THUMB_H * 0.5;
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox + 2.0), px(uy)),
                                    size(px((w - 4.0).max(0.0)), px(1.0)),
                                ),
                                rgb(p.border_strong),
                            ));
                        }

                        // Fader cap with dark border and center grip line
                        let cap_y = oy + (1.0 - norm) * travel;
                        let cap_w = (w - 2.0).max(2.0);
                        let mut cap = fill(
                            Bounds::new(point(px(ox + 1.0), px(cap_y)), size(px(cap_w), px(THUMB_H))),
                            rgb(p.text_primary),
                        );
                        cap.corner_radii = Corners::all(px(2.0));
                        cap.border_widths = Edges::all(px(1.0));
                        cap.border_color = rgb(p.bg_dark).into();
                        window.paint_quad(cap);

                        let grip_w = 12.0f32.min((cap_w - 4.0).max(2.0));
                        let grip_x = ox + (w - grip_w) * 0.5;
                        let grip_y = cap_y + (THUMB_H - 1.5) * 0.5;
                        window.paint_quad(fill(
                            Bounds::new(point(px(grip_x), px(grip_y)), size(px(grip_w), px(1.5))),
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
