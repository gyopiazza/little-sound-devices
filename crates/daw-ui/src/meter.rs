//! Reusable stereo level meter component.

use std::rc::Rc;

use daw_core::{ChannelLevel, MeterLevel, MeterZone, meter_position, meter_position_db};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::{StudioPalette, tint};

/// Levels marked beside the meter, in dB. The first is where clipping starts.
const MARKS_DB: [f32; 5] = [0.0, -12.0, -24.0, -36.0, -48.0];
/// Room for the marks, with the space before them.
const MARKS_W: f32 = 6.0;
const CHANNEL_GAP: f32 = 1.5;

/// Lightweight vertical stereo meter (`RenderOnce`) drawn in a single `canvas`: the average power
/// in front of the peak, a line at the held peak, and marks in dB.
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
    /// Of the bars for the peaks, which are behind those for the average power.
    pub const PEAK_OPACITY: f32 = 0.45;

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

    /// Report the window-space bounds of the bars during paint (for `LiveOverlay` meter slot registration).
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
        let bars_w = ch_w * 2.0 + CHANNEL_GAP;
        let level = self.level;
        let overlay_active = self.overlay_active;
        let on_bounds = self.on_bounds;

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
                for db in MARKS_DB {
                    let (w, color) = if db == 0.0 { (4.0, p.text_muted) } else { (3.0, p.border_strong) };
                    let y = oy + h * (1.0 - meter_position_db(db));
                    paint(ox + bars_w + MARKS_W - 4.0, y, w, 1.0, rgb(color));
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
                    paint_bar(level.peak, tint(color, Self::PEAK_OPACITY));
                    paint_bar(level.rms, rgb(color));
                    let held = meter_position(level.held);
                    if held > 0.0 {
                        paint(x, oy + h * (1.0 - held), ch_w, 1.0, rgb(zone_color(level.held)));
                    }
                };
                paint_ch(ox, level.left);
                paint_ch(ox + ch_w + CHANNEL_GAP, level.right);
            },
        )
        .w(px(bars_w + MARKS_W))
        .when_some(height, |el, h| el.h(px(h)))
        .when(height.is_none(), |el| el.h_full())
    }
}
