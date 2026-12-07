//! Warm terracotta-and-charcoal palette with thin-line vector controls and
//! flush architectural bands.

use nice_plug_iced::iced::Color;

use crate::kit::{ButtonMetrics, KnobMetrics, Palette, Radii, Space, Tokens};

/// Warm apricot-peach header band (left active section).
pub const HEADER_WARM: Color = Color::from_rgba8(242, 160, 110, 1.0);
/// Full-bleed terracotta-rust display well (waveform / visual deck).
pub const DISPLAY_WARM: Color = Color::from_rgba8(198, 120, 78, 1.0);
/// Deep roasted espresso ink for waveform strokes and high-contrast pills.
pub const ESPRESSO: Color = Color::from_rgba8(68, 36, 18, 1.0);
/// Deep matte charcoal lower dock / right header band.
pub const DOCK_DARK: Color = Color::from_rgba8(34, 34, 37, 1.0);
/// Darker footer strip beneath the lower dock.
pub const FOOTER_DARK: Color = Color::from_rgba8(24, 24, 27, 1.0);
/// Light warm-white ink for controls on the dark charcoal dock.
pub const DOCK_TEXT: Color = Color::from_rgba8(230, 224, 218, 1.0);
/// Muted warm-gray ink for secondary labels on the dark charcoal dock.
pub const DOCK_MUTED: Color = Color::from_rgba8(146, 142, 138, 1.0);
/// Subtle vertical divider on the warm terracotta deck.
pub const DIVIDER_WARM: Color = Color::from_rgba(0.18, 0.09, 0.04, 0.18);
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
        surface: Color::from_rgba8(232, 124, 78, 1.0),
        well: Color::from_rgba8(214, 110, 67, 1.0),
        panel_stroke: DIVIDER_WARM,
        text: Color::from_rgba8(34, 20, 12, 1.0),
        muted: Color::from_rgba8(92, 48, 26, 1.0),
        accent: ESPRESSO,
        knob_hole: Color::from_rgba(0.18, 0.09, 0.04, 0.14),
        knob_face: Color::from_rgba8(232, 124, 78, 1.0),
        knob_edge: Color::from_rgba8(38, 22, 14, 0.88),
        knob_hole_light: Color::from_rgba(1.0, 0.88, 0.78, 0.18),
        knob_mark: Color::from_rgba8(32, 18, 10, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.0),
        knob_hole_lip: Color::from_rgba(0.0, 0.0, 0.0, 0.0),
        tick: Color::from_rgba(0.28, 0.14, 0.07, 0.28),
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
