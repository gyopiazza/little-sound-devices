//! Reusable stereo peak level meter component.

use daw_core::MeterLevel;
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::StudioPalette;

/// Lightweight vertical stereo peak meter (`RenderOnce`).
#[derive(IntoElement)]
pub struct PeakMeter {
    level: MeterLevel,
    height: Option<f32>,
    channel_width: f32,
    palette: StudioPalette,
}

impl PeakMeter {
    pub fn new(level: MeterLevel) -> Self {
        Self {
            level,
            height: Some(92.0),
            channel_width: 4.0,
            palette: StudioPalette::DARK,
        }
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

    pub fn channel_width(mut self, width: f32) -> Self {
        self.channel_width = width;
        self
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }
}

impl RenderOnce for PeakMeter {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let p = self.palette;
        let height = self.height;
        let bar = |val: f32| {
            let clamped = val.clamp(0.0, 1.0);
            let color = if clamped > 0.95 {
                p.meter_red
            } else if clamped > 0.72 {
                p.meter_amber
            } else {
                p.meter_green
            };
            div()
                .relative()
                .w(px(self.channel_width))
                .when_some(height, |el, h| el.h(px(h)))
                .when(height.is_none(), |el| el.h_full())
                .rounded(px(1.0))
                .bg(rgb(p.bg_dark))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(relative(clamped))
                        .bg(rgb(color)),
                )
        };

        div()
            .flex()
            .flex_row()
            .gap(px(1.5))
            .when_some(height, |el, h| el.h(px(h)))
            .when(height.is_none(), |el| el.h_full())
            .child(bar(self.level.left))
            .child(bar(self.level.right))
    }
}
