//! Pure-black high-contrast palette with electric lime accents.

use nice_plug_iced::iced::Color;

use crate::kit::{Palette, Radii, Tokens};

pub const TOKENS: Tokens = Tokens {
    palette: Palette {
        canvas: Color::from_rgba8(0, 0, 0, 1.0),
        surface: Color::from_rgba8(16, 16, 18, 1.0),
        well: Color::from_rgba8(8, 8, 10, 1.0),
        panel_stroke: Color::from_rgba8(130, 136, 148, 1.0),
        text: Color::from_rgba8(255, 255, 255, 1.0),
        muted: Color::from_rgba8(178, 184, 196, 1.0),
        accent: Color::from_rgba8(216, 255, 42, 1.0),
        knob_hole: Color::from_rgba8(0, 0, 0, 1.0),
        knob_face: Color::from_rgba8(28, 28, 32, 1.0),
        knob_edge: Color::from_rgba8(170, 176, 188, 1.0),
        knob_hole_light: Color::from_rgba8(90, 96, 108, 1.0),
        knob_mark: Color::from_rgba8(255, 255, 255, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.6),
        knob_hole_lip: Color::from_rgba(0.85, 1.0, 0.16, 0.25),
        tick: Color::from_rgba8(120, 126, 138, 1.0),
    },
    radii: Radii { panel: 4.0 },
    panel_stroke: 1.5,
    panel_stroke_fade: 0.65,
    ..Tokens::DEFAULT
};
