//! Terracotta skin: warm terracotta faceplate, crisp thin-line vector dials,
//! flat tactile pill buttons, and sleek ring-thumb vertical faders.

use nice_plug_iced::iced::widget::canvas::{self, LineCap, Path, Stroke};
use nice_plug_iced::iced::{Color, Point, Radians, Size};

use crate::kit::knob::{SWEEP, SWEEP_START};
use crate::kit::tokens::terracotta;
use crate::kit::{
    KnobPaintState, Skin, Tokens, button, fader, flat_button_painter, knob, panel,
    ring_fader_painter,
};

use super::SkinPreset;

pub fn terracotta_panel_style(tokens: &Tokens) -> panel::Style {
    panel::Style {
        stroke_width: 0.0,
        radius: 0.0,
        ..panel::default_style(tokens)
    }
}

pub fn terracotta_button_style(tokens: &Tokens, status: button::Status) -> button::Style {
    let base = button::default_style(tokens, status);
    match status {
        button::Status::Active => button::Style {
            face: terracotta::ESPRESSO,
            edge: terracotta::ESPRESSO,
            content: terracotta::HEADER_WARM,
            active_content: terracotta::HEADER_WARM,
            ..base
        },
        button::Status::Pressed => button::Style {
            face: Color::from_rgba(0.22, 0.11, 0.05, 0.34),
            edge: Color::from_rgba(0.22, 0.11, 0.05, 0.45),
            content: tokens.palette.text,
            active_content: terracotta::HEADER_WARM,
            ..base
        },
        button::Status::Hovered => button::Style {
            face: Color::from_rgba(0.26, 0.13, 0.06, 0.22),
            edge: Color::from_rgba(0.22, 0.11, 0.05, 0.35),
            content: tokens.palette.text,
            active_content: terracotta::HEADER_WARM,
            ..base
        },
        button::Status::Idle => button::Style {
            face: Color::from_rgba(0.26, 0.13, 0.06, 0.13),
            edge: Color::from_rgba(0.22, 0.11, 0.05, 0.18),
            content: tokens.palette.text,
            active_content: terracotta::HEADER_WARM,
            ..base
        },
    }
}

/// Dark-dock button style for buttons placed on the matte charcoal dock/header.
pub fn dark_dock_button_style(_tokens: &Tokens, status: button::Status) -> button::Style {
    let base = button::default_style(&terracotta::TOKENS, status);
    match status {
        button::Status::Active => button::Style {
            face: Color::from_rgba8(232, 124, 78, 1.0),
            edge: Color::from_rgba8(242, 160, 110, 1.0),
            content: Color::from_rgba8(32, 18, 10, 1.0),
            active_content: Color::from_rgba8(32, 18, 10, 1.0),
            ..base
        },
        button::Status::Pressed => button::Style {
            face: Color::from_rgba8(54, 54, 60, 1.0),
            edge: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            content: terracotta::DOCK_TEXT,
            active_content: Color::from_rgba8(32, 18, 10, 1.0),
            ..base
        },
        button::Status::Hovered => button::Style {
            face: Color::from_rgba8(48, 48, 53, 1.0),
            edge: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            content: terracotta::DOCK_TEXT,
            active_content: Color::from_rgba8(32, 18, 10, 1.0),
            ..base
        },
        button::Status::Idle => button::Style {
            face: Color::from_rgba8(42, 42, 46, 1.0),
            edge: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
            content: terracotta::DOCK_MUTED,
            active_content: Color::from_rgba8(32, 18, 10, 1.0),
            ..base
        },
    }
}

pub fn terracotta_knob_style(tokens: &Tokens, status: knob::Status) -> knob::Style {
    let base = knob::default_style(tokens, status);
    match status {
        knob::Status::Hovered | knob::Status::Dragging => knob::Style {
            face: Color::from_rgba(0.24, 0.12, 0.05, 0.10),
            edge: tokens.palette.text,
            mark: tokens.palette.text,
            ..base
        },
        knob::Status::Idle => knob::Style {
            face: Color::TRANSPARENT,
            ..base
        },
        knob::Status::Disabled => knob::Style {
            face: Color::TRANSPARENT,
            edge: Color {
                a: 0.35,
                ..tokens.palette.muted
            },
            mark: Color {
                a: 0.45,
                ..tokens.palette.muted
            },
            tick: Color {
                a: 0.18,
                ..tokens.palette.muted
            },
            accent: Color {
                a: 0.35,
                ..tokens.palette.muted
            },
            ..base
        },
    }
}

pub fn terracotta_fader_style(tokens: &Tokens, status: fader::Status) -> fader::Style {
    match status {
        fader::Status::Disabled => fader::Style {
            track: Color {
                a: 0.25,
                ..tokens.palette.muted
            },
            active: Color {
                a: 0.35,
                ..tokens.palette.muted
            },
            thumb_fill: tokens.palette.surface,
            thumb_ring: Color {
                a: 0.45,
                ..tokens.palette.muted
            },
            center_mark: Color {
                a: 0.25,
                ..tokens.palette.muted
            },
        },
        fader::Status::Idle => fader::Style {
            track: Color::from_rgba(0.24, 0.12, 0.06, 0.32),
            active: tokens.palette.text,
            thumb_fill: tokens.palette.surface,
            thumb_ring: tokens.palette.text,
            center_mark: Color::from_rgba(0.24, 0.12, 0.06, 0.45),
        },
        fader::Status::Hovered | fader::Status::Dragging => fader::Style {
            track: Color::from_rgba(0.24, 0.12, 0.06, 0.38),
            active: tokens.palette.text,
            thumb_fill: terracotta::HEADER_WARM,
            thumb_ring: tokens.palette.text,
            center_mark: Color::from_rgba(0.24, 0.12, 0.06, 0.55),
        },
    }
}

/// Tier 3 crisp thin-line vector dial painter: subtle 270° outer value arc,
/// clean circular outline ring, and radial needle reaching the rim.
pub fn line_dial_knob_painter(
    frame: &mut canvas::Frame,
    _bounds: Size,
    state: KnobPaintState,
    _tokens: &Tokens,
    style: knob::Style,
) {
    let metrics = state.metrics;
    let center = frame.center();
    let ring_r = metrics.face * 0.52;
    let arc_r = ring_r + metrics.tick_gap + 1.5;
    let arc_w = (metrics.tick_width * 1.45).max(1.5);
    let outline_w = metrics.face_stroke.clamp(1.25, 1.75);
    let val = state.value.clamp(0.0, 1.0);

    // Subtle 270° background arc.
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
            .with_width(arc_w)
            .with_line_cap(LineCap::Round),
    );

    // Active progress arc.
    if val > 0.004 {
        let active = Path::new(|b| {
            b.arc(canvas::path::Arc {
                center,
                radius: arc_r,
                start_angle: Radians(SWEEP_START),
                end_angle: Radians(SWEEP_START + SWEEP * val),
            });
        });
        frame.stroke(
            &active,
            Stroke::default()
                .with_color(style.accent)
                .with_width(arc_w)
                .with_line_cap(LineCap::Round),
        );
    }

    // Subtle hover/drag fill inside the ring.
    if style.face.a > 0.004 {
        frame.fill(&Path::circle(center, ring_r), style.face);
    }

    // Crisp circular outline.
    frame.stroke(
        &Path::circle(center, ring_r),
        Stroke::default()
            .with_color(style.edge)
            .with_width(outline_w),
    );

    // Radial needle touching the rim (matches reference dials).
    let angle = SWEEP_START + SWEEP * val;
    let (sin, cos) = angle.sin_cos();
    let inner = ring_r * 0.28;
    let outer = ring_r - outline_w * 0.35;
    let needle = Path::line(
        Point::new(center.x + cos * inner, center.y + sin * inner),
        Point::new(center.x + cos * outer, center.y + sin * outer),
    );
    frame.stroke(
        &needle,
        Stroke::default()
            .with_color(style.mark)
            .with_width(outline_w.max(1.5))
            .with_line_cap(LineCap::Round),
    );
}

pub const SKIN: Skin = Skin {
    tokens: terracotta::TOKENS,
    panel_style: terracotta_panel_style,
    button_style: terracotta_button_style,
    button_painter: flat_button_painter,
    knob_style: terracotta_knob_style,
    knob_painter: line_dial_knob_painter,
    fader_style: terracotta_fader_style,
    fader_painter: ring_fader_painter,
};

pub const PRESET: SkinPreset = SkinPreset {
    id: "terracotta",
    name: "Terracotta",
    subtitle: "Warm terracotta faceplate, thin-line vector dials, and matte charcoal dock",
    skin: SKIN,
};
