//! Warm analog console palette with rounded panel corners.

use nice_plug_iced::iced::Color;

use crate::kit::{Palette, Radii, Tokens};

pub const TOKENS: Tokens = Tokens {
    palette: Palette {
        canvas: Color::from_rgba8(22, 19, 17, 1.0),
        surface: Color::from_rgba8(38, 33, 29, 1.0),
        well: Color::from_rgba8(29, 25, 22, 1.0),
        panel_stroke: Color::from_rgba8(74, 62, 52, 1.0),
        text: Color::from_rgba8(242, 232, 218, 1.0),
        muted: Color::from_rgba8(162, 146, 130, 1.0),
        accent: Color::from_rgba8(245, 166, 35, 1.0),
        knob_hole: Color::from_rgba8(15, 12, 10, 1.0),
        knob_face: Color::from_rgba8(46, 40, 35, 1.0),
        knob_edge: Color::from_rgba8(90, 76, 64, 1.0),
        knob_hole_light: Color::from_rgba8(68, 56, 46, 1.0),
        knob_mark: Color::from_rgba8(245, 166, 35, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.42),
        knob_hole_lip: Color::from_rgba(0.96, 0.65, 0.14, 0.18),
        tick: Color::from_rgba8(102, 90, 78, 1.0),
    },
    radii: Radii { panel: 8.0 },
    ..Tokens::DEFAULT
};
