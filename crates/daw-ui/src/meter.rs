//! Reusable stereo peak level meter component.

use std::rc::Rc;

use daw_core::MeterLevel;
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::StudioPalette;

/// Lightweight vertical stereo peak meter (`RenderOnce`) drawn in a single `canvas`.
#[derive(IntoElement)]
pub struct PeakMeter {
    level: MeterLevel,
    height: Option<f32>,
    channel_width: f32,
    palette: StudioPalette,
    overlay_active: bool,
    on_bounds: Option<Rc<dyn Fn(Bounds<Pixels>)>>,
}

impl PeakMeter {
    pub fn new(level: MeterLevel) -> Self {
        Self {
            level,
            height: Some(64.0),
            channel_width: 4.0,
            palette: StudioPalette::DARK,
            overlay_active: false,
            on_bounds: None,
        }
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height.max(12.0));
        self
    }

    /// Stretch to fill the parent flex container height (for mixer channel strips).
    pub fn fill_height(mut self) -> Self {
        self.height = None;
        self
    }

    pub fn channel_width(mut self, width: f32) -> Self {
        self.channel_width = width.max(2.0);
        self
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }

    /// When true, skip drawing dynamic L/R fill bars (owned by Core Animation `LiveOverlay`).
    pub fn overlay_active(mut self, active: bool) -> Self {
        self.overlay_active = active;
        self
    }

    /// Report painted window-space bounds during paint (for `LiveOverlay` meter slot registration).
    pub fn on_bounds(mut self, handler: Rc<dyn Fn(Bounds<Pixels>)>) -> Self {
        self.on_bounds = Some(handler);
        self
    }
}

impl RenderOnce for PeakMeter {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let p = self.palette;
        let height = self.height;
        let ch_w = self.channel_width;
        let gap = 1.5f32;
        let total_w = ch_w * 2.0 + gap;
        let level = self.level;
        let overlay_active = self.overlay_active;
        let on_bounds = self.on_bounds;
        let on_bounds_paint = on_bounds.clone();

        canvas(
            move |bounds, _w, _cx| {
                if let Some(ref cb) = on_bounds {
                    cb(bounds);
                }
            },
            move |bounds, _, window, _cx| {
                if let Some(ref cb) = on_bounds_paint {
                    cb(bounds);
                }
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let h = f32::from(bounds.size.height);
                if h <= 0.0 {
                    return;
                }
                let bg: Hsla = rgb(p.bg_dark).into();
                let mut paint_ch = |x: f32, val: f32| {
                    let ch_bounds = Bounds::new(point(px(x), px(oy)), size(px(ch_w), px(h)));
                    window.paint_quad(fill(ch_bounds, bg));
                    if overlay_active {
                        return;
                    }
                    let clamped = val.clamp(0.0, 1.0);
                    let fill_h = clamped * h;
                    if fill_h <= 0.5 {
                        return;
                    }
                    let color: Hsla = rgb(if clamped > 0.95 {
                        p.meter_red
                    } else if clamped > 0.72 {
                        p.meter_amber
                    } else {
                        p.meter_green
                    })
                    .into();
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(oy + (h - fill_h))), size(px(ch_w), px(fill_h))),
                        color,
                    ));
                };
                paint_ch(ox, level.left);
                paint_ch(ox + ch_w + gap, level.right);
            },
        )
        .w(px(total_w))
        .when_some(height, |el, h| el.h(px(h)))
        .when(height.is_none(), |el| el.h_full())
    }
}
