//! Cool slate-and-teal synthesizer palette with sharp corners.

use nice_plug_iced::iced::Color;

use crate::kit::{Palette, Radii, Tokens};

pub const TOKENS: Tokens = Tokens {
    palette: Palette {
        canvas: Color::from_rgba8(12, 16, 20, 1.0),
        surface: Color::from_rgba8(22, 29, 36, 1.0),
        well: Color::from_rgba8(16, 22, 28, 1.0),
        panel_stroke: Color::from_rgba8(46, 62, 76, 1.0),
        text: Color::from_rgba8(226, 240, 244, 1.0),
        muted: Color::from_rgba8(116, 140, 154, 1.0),
        accent: Color::from_rgba8(46, 217, 184, 1.0),
        knob_hole: Color::from_rgba8(10, 14, 18, 1.0),
        knob_face: Color::from_rgba8(30, 39, 48, 1.0),
        knob_edge: Color::from_rgba8(62, 82, 98, 1.0),
        knob_hole_light: Color::from_rgba8(38, 52, 64, 1.0),
        knob_mark: Color::from_rgba8(226, 240, 244, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.30),
        knob_hole_lip: Color::from_rgba(0.18, 0.85, 0.72, 0.14),
        tick: Color::from_rgba8(68, 86, 100, 1.0),
    },
    radii: Radii { panel: 2.0 },
    panel_stroke: 0.0,
    ..Tokens::DEFAULT
};
