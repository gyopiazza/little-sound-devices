//! Teal Synth skin: borderless flat cards, accent button edges, and flat arc dials.

use nice_plug_iced::iced::widget::canvas::{self, LineCap, Path, Stroke};
use nice_plug_iced::iced::{Color, Point, Radians, Size};

use crate::kit::knob::{SWEEP, SWEEP_START};
use crate::kit::themes::teal_synth;
use crate::kit::{KnobPaintState, Skin, Theme, button, knob, panel, ring_fader_painter};

use super::SkinPreset;

pub fn flat_panel_style(theme: &Theme) -> panel::Style {
    panel::Style {
        stroke_width: 0.0,
        ..panel::default_style(theme)
    }
}

pub fn synth_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let base = button::default_style(theme, status);
    match status {
        button::Status::Active => button::Style {
            edge: theme.palette.accent,
            active_content: theme.palette.accent,
            ..base
        },
        button::Status::Hovered => button::Style {
            edge: Color {
                a: 0.75,
                ..theme.palette.accent
            },
            ..base
        },
        _ => base,
    }
}

/// Tier 3 flat vector arc painter: clean 270° background arc, accent progress
/// arc, flat circular cap, and crisp radial pointer line.
pub fn flat_arc_knob_painter(
    frame: &mut canvas::Frame,
    _bounds: Size,
    state: KnobPaintState,
    _theme: &Theme,
    style: knob::Style,
) {
    let metrics = state.metrics;
    let center = frame.center();
    let arc_r = metrics.hole * 0.5 + metrics.tick_gap + metrics.tick_length * 0.5;
    let arc_width = (metrics.tick_length * 0.65).max(2.0);
    let cap_r = metrics.face * 0.5;

    // Background 270° track arc.
    let track = Path::new(|b| {
        b.arc(canvas::path::Arc {
            center,
            radius: arc_r,
            start_angle: Radians(SWEEP_START),
            end_angle: Radians(SWEEP_START + SWEEP),
        });
    });
    frame.stroke(
        &track,
        Stroke::default()
            .with_color(style.tick)
            .with_width(arc_width)
            .with_line_cap(LineCap::Round),
    );

    // Active value arc.
    let val = state.value.clamp(0.0, 1.0);
    if val > 0.004 {
        let active_arc = Path::new(|b| {
            b.arc(canvas::path::Arc {
                center,
                radius: arc_r,
                start_angle: Radians(SWEEP_START),
                end_angle: Radians(SWEEP_START + SWEEP * val),
            });
        });
        frame.stroke(
            &active_arc,
            Stroke::default()
                .with_color(style.accent)
                .with_width(arc_width)
                .with_line_cap(LineCap::Round),
        );
    }

    // Flat dial cap + crisp outline.
    frame.fill(&Path::circle(center, cap_r), style.face);
    let outline_w = (metrics.face_stroke * 0.9).max(1.0);
    frame.stroke(
        &Path::circle(center, cap_r - outline_w * 0.5),
        Stroke::default()
            .with_color(style.edge)
            .with_width(outline_w),
    );

    // Radial pointer line.
    let angle = SWEEP_START + SWEEP * val;
    let (sin, cos) = angle.sin_cos();
    let inner = cap_r * 0.34;
    let outer = cap_r * 0.80;
    let pointer = Path::line(
        Point::new(center.x + cos * inner, center.y + sin * inner),
        Point::new(center.x + cos * outer, center.y + sin * outer),
    );
    frame.stroke(
        &pointer,
        Stroke::default()
            .with_color(style.mark)
            .with_width(metrics.indicator_thickness.max(1.8))
            .with_line_cap(LineCap::Round),
    );
}

pub const SKIN: Skin = Skin {
    theme: teal_synth::THEME,
    panel_style: flat_panel_style,
    button_style: synth_button_style,
    knob_style: knob::default_style,
    knob_painter: flat_arc_knob_painter,
    fader_painter: ring_fader_painter,
    ..Skin::DEFAULT
};

pub const PRESET: SkinPreset = SkinPreset {
    id: "teal-synth",
    name: "Teal Synth",
    subtitle: "Borderless flat cards, sharp corners, and flat arc dials",
    skin: SKIN,
};
