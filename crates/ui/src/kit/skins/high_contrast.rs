//! High Contrast skin: pure-black canvas, crisp edges, and lime active buttons.

use nice_plug_iced::iced::Color;

use crate::kit::tokens::high_contrast;
use crate::kit::{Skin, Tokens, button, knob, panel, recessed_knob_painter};

use super::SkinPreset;

pub fn high_contrast_panel_style(tokens: &Tokens) -> panel::Style {
    panel::Style {
        stroke_width: 1.5,
        stroke_fade: 0.85,
        ..panel::default_style(tokens)
    }
}

pub fn high_contrast_button_style(tokens: &Tokens, status: button::Status) -> button::Style {
    let base = button::default_style(tokens, status);
    match status {
        button::Status::Active => button::Style {
            edge: tokens.palette.accent,
            face: Color::from_rgba8(34, 40, 12, 1.0),
            ..base
        },
        _ => base,
    }
}

pub const SKIN: Skin = Skin {
    tokens: high_contrast::TOKENS,
    panel_style: high_contrast_panel_style,
    button_style: high_contrast_button_style,
    knob_style: knob::default_style,
    knob_painter: recessed_knob_painter,
    ..Skin::DEFAULT
};

pub const PRESET: SkinPreset = SkinPreset {
    id: "high-contrast",
    name: "High Contrast",
    subtitle: "Pure-black canvas, crisp edges, and electric lime accents",
    skin: SKIN,
};
