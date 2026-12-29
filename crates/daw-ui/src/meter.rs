//! Reusable stereo level meter component.

use std::rc::Rc;

use daw_core::{ChannelLevel, MeterLevel, MeterZone, meter_position, meter_position_db};
use gpui_kit::*;

use crate::theme::{theme, tint};

/// Levels marked beside the meter, in dB. The first is where clipping starts.
const MARKS_DB: [f32; 5] = [0.0, -12.0, -24.0, -36.0, -48.0];

/// Lightweight vertical stereo meter (`RenderOnce`) drawn in a single `canvas`: the average power
/// in front of the peak, a line at the held peak, and marks in dB.
#[derive(IntoElement)]
pub struct PeakMeter {
    level: MeterLevel,
    overlay_active: bool,
    has_marks: bool,
    on_bounds: Option<Rc<dyn Fn(Bounds<Pixels>)>>,
}

impl PeakMeter {
    pub fn new(level: MeterLevel) -> Self {
        Self {
            level,
            overlay_active: false,
            has_marks: true,
            on_bounds: None,
        }
    }

    /// When true, skip drawing dynamic L/R fill bars (owned by Core Animation `LiveOverlay`).
    pub fn overlay_active(mut self, active: bool) -> Self {
        self.overlay_active = active;
        self
    }

    /// Leave out the marks beside the bars, where there is little room.
    pub fn without_marks(mut self) -> Self {
        self.has_marks = false;
        self
    }

    /// Report the window-space bounds of the bars during paint (for `LiveOverlay` meter slot registration).
    pub fn on_bounds(mut self, handler: Rc<dyn Fn(Bounds<Pixels>)>) -> Self {
        self.on_bounds = Some(handler);
        self
    }
}

impl RenderOnce for PeakMeter {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        let ch_w = t.meter.channel_w;
        let m = &t.meter;
        let bars_w = ch_w * 2.0 + m.channel_gap;
        let level = self.level;
        let overlay_active = self.overlay_active;
        let on_bounds = self.on_bounds;
        let marks: &[f32] = if self.has_marks { &MARKS_DB } else { &[] };
        let marks_w = if self.has_marks { m.marks_w } else { 0.0 };

        canvas(
            |_bounds, _w, _cx| {},
            move |bounds, _, window, _cx| {
                let bars = Bounds::new(bounds.origin, size(px(bars_w), bounds.size.height));
                if let Some(ref cb) = on_bounds {
                    cb(bars);
                }
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let h = f32::from(bounds.size.height);
                if h <= 0.0 {
                    return;
                }
                let mut paint = |x: f32, y: f32, w: f32, h: f32, color: Rgba| {
                    let place = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
                    window.paint_quad(fill(place, color));
                };
                for &db in marks {
                    let (w, color) = if db == 0.0 {
                        (m.zero_mark, p.text_muted)
                    } else {
                        (m.mark, p.border_strong)
                    };
                    let y = oy + h * (1.0 - meter_position_db(db));
                    paint(ox + bars_w + m.marks_w - m.zero_mark, y, w, t.stroke.thin, rgb(color));
                }
                let zone_color = |level: f32| match MeterZone::of(level) {
                    MeterZone::Low => p.meter_green,
                    MeterZone::Mid => p.meter_amber,
                    MeterZone::Clipping => p.meter_red,
                };
                let mut paint_ch = |x: f32, level: ChannelLevel| {
                    paint(x, oy, ch_w, h, rgb(p.bg_dark));
                    if overlay_active {
                        return;
                    }
                    let color = zone_color(level.peak);
                    let mut paint_bar = |level: f32, color: Rgba| {
                        let bar_h = meter_position(level) * h;
                        paint(x, oy + h - bar_h, ch_w, bar_h, color);
                    };
                    paint_bar(level.peak, tint(color, t.opacity.meter_peak));
                    paint_bar(level.rms, rgb(color));
                    let held = meter_position(level.held);
                    if held > 0.0 {
                        paint(x, oy + h * (1.0 - held), ch_w, t.stroke.thin, rgb(zone_color(level.held)));
                    }
                };
                paint_ch(ox, level.left);
                paint_ch(ox + ch_w + m.channel_gap, level.right);
            },
        )
        .flex_none()
        .w(px(bars_w + marks_w))
        .h_full()
    }
}
