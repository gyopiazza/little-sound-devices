//! Daylight matte-aluminum faceplate palette.

use nice_plug_iced::iced::Color;

use crate::kit::{Palette, Tokens};

pub const TOKENS: Tokens = Tokens {
    palette: Palette {
        canvas: Color::from_rgba8(212, 214, 218, 1.0),
        surface: Color::from_rgba8(232, 234, 238, 1.0),
        well: Color::from_rgba8(220, 223, 229, 1.0),
        panel_stroke: Color::from_rgba8(255, 255, 255, 1.0),
        text: Color::from_rgba8(28, 30, 34, 1.0),
        muted: Color::from_rgba8(102, 106, 114, 1.0),
        accent: Color::from_rgba8(232, 68, 28, 1.0),
        knob_hole: Color::from_rgba8(178, 181, 188, 1.0),
        knob_face: Color::from_rgba8(238, 240, 244, 1.0),
        knob_edge: Color::from_rgba8(255, 255, 255, 1.0),
        knob_hole_light: Color::from_rgba8(246, 247, 250, 1.0),
        knob_mark: Color::from_rgba8(44, 46, 52, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
        knob_hole_lip: Color::from_rgba(0.35, 0.37, 0.42, 0.28),
        tick: Color::from_rgba8(146, 150, 158, 1.0),
    },
    ..Tokens::DEFAULT
};
