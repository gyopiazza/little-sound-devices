//! Cool verdigris-and-charcoal palette with thin-line vector controls and
//! flush architectural bands.

use nice_plug_iced::iced::Color;

use crate::kit::{ButtonMetrics, KnobMetrics, Palette, Radii, Space, Tokens};

/// Light seafoam-verdigris header band (left active section).
pub const HEADER_LIGHT: Color = Color::from_rgba8(131, 196, 197, 1.0);
/// Full-bleed slate-verdigris display well (waveform / visual deck).
pub const DISPLAY_WELL: Color = Color::from_rgba8(94, 155, 154, 1.0);
/// Deep abyssal pine ink for waveform strokes and high-contrast pills.
pub const DEEP_INK: Color = Color::from_rgba8(25, 51, 50, 1.0);
/// Deep matte charcoal lower dock / right header band.
pub const DOCK_DARK: Color = Color::from_rgba8(34, 34, 37, 1.0);
/// Darker footer strip beneath the lower dock.
pub const FOOTER_DARK: Color = Color::from_rgba8(24, 24, 27, 1.0);
/// Light mist-white ink for controls on the dark charcoal dock.
pub const DOCK_TEXT: Color = Color::from_rgba8(218, 227, 229, 1.0);
/// Muted cool-gray ink for secondary labels on the dark charcoal dock.
pub const DOCK_MUTED: Color = Color::from_rgba8(154, 162, 165, 1.0);
/// Subtle vertical divider on the verdigris deck.
pub const DIVIDER_LIGHT: Color = Color::from_rgba(0.04, 0.14, 0.14, 0.18);
/// Subtle vertical divider on the dark charcoal dock.
pub const DIVIDER_DARK: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.08);

/// Compact hero dial (71 px) for primary focal parameters.
pub const KNOB_HERO: KnobMetrics = KnobMetrics {
    diameter: 71.0,
    hole: 56.0,
    face: 50.0,
    face_stroke: 1.6,
    tick_count: 21,
    tick_length: 4.0,
    tick_width: 1.25,
    tick_gap: 2.5,
    indicator_length: 10.0,
    indicator_thickness: 1.8,
    indicator_distance: 13.0,
    travel: 112.0,
};

pub const BUTTON_FLAT_REGULAR: ButtonMetrics = ButtonMetrics {
    ring: 2.0,
    face_stroke: 1.0,
    shadow_pad: 1.5,
    round_hole: 30.0,
    rect_hole_height: 26.0,
    rect_radius: 4.0,
    text_size: 11.5,
    icon_size: 12.5,
    icon_gap: 5.0,
    pad_x: 9.0,
};

pub const BUTTON_FLAT_SMALL: ButtonMetrics = ButtonMetrics {
    ring: 1.5,
    face_stroke: 1.0,
    shadow_pad: 1.0,
    round_hole: 22.0,
    rect_hole_height: 22.0,
    rect_radius: 3.5,
    text_size: 10.5,
    icon_size: 10.0,
    icon_gap: 4.0,
    pad_x: 5.0,
};

pub const TOKENS: Tokens = Tokens {
    palette: Palette {
        canvas: DOCK_DARK,
        surface: Color::from_rgba8(91, 175, 168, 1.0),
        well: Color::from_rgba8(79, 159, 153, 1.0),
        panel_stroke: DIVIDER_LIGHT,
        text: Color::from_rgba8(15, 26, 26, 1.0),
        muted: Color::from_rgba8(24, 52, 51, 1.0),
        accent: DEEP_INK,
        knob_hole: Color::from_rgba(0.04, 0.14, 0.14, 0.14),
        knob_face: Color::from_rgba8(91, 175, 168, 1.0),
        knob_edge: Color::from_rgba8(17, 29, 29, 0.88),
        knob_hole_light: Color::from_rgba(0.78, 0.96, 0.96, 0.18),
        knob_mark: Color::from_rgba8(13, 24, 24, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.0),
        knob_hole_lip: Color::from_rgba(0.0, 0.0, 0.0, 0.0),
        tick: Color::from_rgba(0.06, 0.22, 0.22, 0.28),
    },
    space: Space {
        page: 0.0,
        gap: 0.0,
        panel: 10.0,
        control: 6.0,
    },
    radii: Radii { panel: 0.0 },
    panel_stroke: 0.0,
    knob_medium: KNOB_HERO,
    button_regular: BUTTON_FLAT_REGULAR,
    button_small: BUTTON_FLAT_SMALL,
    ..Tokens::DEFAULT
};
