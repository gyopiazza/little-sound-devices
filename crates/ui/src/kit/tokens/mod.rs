//! Tier 1 — App-Wide Design [`Tokens`] and built-in token presets.
//!
//! A new control reads these tokens via [`Tokens`] instead of picking its own
//! hex values or magic geometry numbers. Panel and knob defaults match the
//! Figma components `Panel` (`1:8`) and `Knob` (`1:60`). Color floats are
//! straight sRGB; the renderer premultiplies.
//!
//! Each submodule defines one built-in [`Tokens`] preset without custom widget
//! styles or painters. Built-in [`crate::kit::skins`] pair these tokens with
//! Tier 2 styles and Tier 3 painters, or plugins can pass any token set
//! directly to `Skin::from_tokens(tokens)` or widget `.tokens(tokens)`
//! builders.

pub mod amber_console;
pub mod hardware_dark;
pub mod high_contrast;
pub mod studio_light;
pub mod teal_synth;
pub mod verdigris;

use nice_plug_iced::iced::{Color, Font};

pub use amber_console::TOKENS as AMBER_CONSOLE;
pub use hardware_dark::TOKENS as HARDWARE_DARK;
pub use high_contrast::TOKENS as HIGH_CONTRAST;
pub use studio_light::TOKENS as STUDIO_LIGHT;
pub use teal_synth::TOKENS as TEAL_SYNTH;
pub use verdigris::TOKENS as VERDIGRIS;

/// Descriptor for one built-in Tier 1 design-token preset.
#[derive(Clone, Copy)]
pub struct TokenPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub tokens: Tokens,
}

/// All built-in Tier 1 token presets shipped with `ui::kit`, ordered to match
/// [`crate::kit::skins::ALL`].
pub const ALL: &[TokenPreset] = &[
    TokenPreset {
        id: "hardware-dark",
        name: "Hardware Dark",
        subtitle: "Default Sonomori recessed charcoal & orange",
        tokens: HARDWARE_DARK,
    },
    TokenPreset {
        id: "hardware-light",
        name: "Studio Light",
        subtitle: "Daylight matte-aluminum faceplate palette",
        tokens: STUDIO_LIGHT,
    },
    TokenPreset {
        id: "teal-synth",
        name: "Teal Synth",
        subtitle: "Cool slate & cyan synth palette",
        tokens: TEAL_SYNTH,
    },
    TokenPreset {
        id: "amber-console",
        name: "Amber Console",
        subtitle: "Warm vintage walnut & amber palette",
        tokens: AMBER_CONSOLE,
    },
    TokenPreset {
        id: "high-contrast",
        name: "High Contrast",
        subtitle: "Pure black & electric lime palette",
        tokens: HIGH_CONTRAST,
    },
    TokenPreset {
        id: "verdigris",
        name: "Verdigris",
        subtitle: "Cool verdigris & charcoal architectural palette",
        tokens: VERDIGRIS,
    },
];

/// Page, gap, and the padding inside a panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    pub page: f32,
    pub gap: f32,
    pub panel: f32,
    /// Gap between knobs in one card. Tighter than [`Self::gap`] so a row of
    /// seven captions still fits the minimum window.
    pub control: f32,
}

pub const SPACE: Space = Space {
    page: 1.0,
    gap: 1.0,
    panel: 10.0,
    control: 4.0,
};

/// Default UI font. Uses `Helvetica Neue` on macOS so `Regular`, `Medium`, and
/// `Bold` resolve to real static font faces instead of collapsing to a single
/// variable-font default weight.
#[cfg(target_os = "macos")]
pub const DEFAULT_FONT: Font = Font::with_name("Helvetica Neue");
/// Default UI font on non-macOS targets.
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_FONT: Font = Font::DEFAULT;
/// Default monospace font for numeric readouts, hex codes, and token metadata.
pub const MONO_FONT: Font = Font::MONOSPACE;

/// Section heading and title size, in logical pixels.
pub const HEADING_SIZE: f32 = 14.0;
/// Primary body and card title size, in logical pixels.
pub const BODY_SIZE: f32 = 12.5;
/// Control name and readout, in pixels. One line, so a longer number cannot
/// push the disc around.
pub const CAPTION_SIZE: f32 = 12.0;
pub const CAPTION_LINE: f32 = 16.0;

/// Clear pixels between the disc and a caption.
pub const CAPTION_GAP: f32 = 4.0;

/// Typography tokens: font families/weights (via [`iced::Font`]) and text sizes
/// for headings, body copy, and control captions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Typography {
    /// Primary UI font used by buttons, captions, headings, and labels.
    pub font: Font,
    /// Monospace font for numeric readouts, hex swatches, and token metadata.
    pub mono_font: Font,
    /// Section heading / title size in logical pixels.
    pub heading_size: f32,
    /// Primary body / card title size in logical pixels.
    pub body_size: f32,
    /// Control name and readout size in logical pixels.
    pub caption_size: f32,
    /// Fixed single-line height for control captions in logical pixels.
    pub caption_line: f32,
    /// Clear pixels between a control and its caption.
    pub caption_gap: f32,
}

pub const TYPOGRAPHY: Typography = Typography {
    font: DEFAULT_FONT,
    mono_font: MONO_FONT,
    heading_size: HEADING_SIZE,
    body_size: BODY_SIZE,
    caption_size: CAPTION_SIZE,
    caption_line: CAPTION_LINE,
    caption_gap: CAPTION_GAP,
};

/// Corner radius of a panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radii {
    pub panel: f32,
}

pub const RADII: Radii = Radii { panel: 5.0 };

/// Inside stroke of a panel, in pixels.
pub const PANEL_STROKE: f32 = 1.0;

/// Where the panel stroke has faded out, as a fraction of the card height.
///
/// Figma linear stop on the base rectangle: opaque at the top, clear at
/// `0.34134498` of the height. The rest of the stroke is invisible.
pub const PANEL_STROKE_FADE: f32 = 0.3413449823856354;

/// Colors. Straight sRGB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Window fill behind the panels.
    pub canvas: Color,
    /// Panel fill. Figma base `rgb(0.2, 0.2, 0.2)`.
    pub surface: Color,
    /// Recessed sub-container fill inside a panel (same contrast polarity as [`Self::surface`]).
    pub well: Color,
    /// Panel stroke at the top edge, before it fades.
    pub panel_stroke: Color,
    pub text: Color,
    pub muted: Color,
    /// Lit ticks and other active marks.
    pub accent: Color,
    /// Black ring under the knob face. Figma layer `Hole`.
    pub knob_hole: Color,
    /// Knob face. Same gray as the panel fill in the file.
    pub knob_face: Color,
    /// Face stroke. Opaque at the up-left and down-right poles.
    pub knob_edge: Color,
    /// Hard inner light on the hole. Figma inner shadow color.
    pub knob_hole_light: Color,
    /// The capsule on the knob face. Figma layer `Indicator`.
    pub knob_mark: Color,
    /// Drop shadow under the hole. Black at 35%.
    pub knob_shadow: Color,
    /// Hard lip just above the hole. Offset `(0, -1)`, blur `0`, alpha `0.25`.
    pub knob_hole_lip: Color,
    /// A tick the value has not reached.
    pub tick: Color,
}

pub const PALETTE: Palette = Palette {
    canvas: Color::from_rgba8(18, 18, 20, 1.0),
    surface: Color::from_rgb(0.2, 0.2, 0.2),
    well: Color::from_rgba8(34, 34, 36, 1.0),
    panel_stroke: Color::from_rgb(0.2773505747318268, 0.2773505747318268, 0.2773505747318268),
    text: Color::from_rgba8(232, 232, 236, 1.0),
    muted: Color::from_rgba8(140, 144, 150, 1.0),
    accent: Color::from_rgba8(255, 90, 36, 1.0),
    knob_hole: Color::from_rgb(0.0470588244497776, 0.0470588244497776, 0.0470588244497776),
    knob_face: Color::from_rgb(0.2, 0.2, 0.2),
    knob_edge: Color::from_rgb(0.2862745225429535, 0.2862745225429535, 0.2862745225429535),
    knob_hole_light: Color::from_rgb(
        0.20972473919391632,
        0.20972473919391632,
        0.20972473919391632,
    ),
    knob_mark: Color::from_rgb(
        0.40784314274787903,
        0.40784314274787903,
        0.40784314274787903,
    ),
    knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
    knob_hole_lip: Color::from_rgba(
        0.21800509095191956,
        0.217993825674057,
        0.217993825674057,
        0.25,
    ),
    tick: Color::from_rgba8(110, 110, 118, 1.0),
};

/// Shift-drag rate: normalized range per pixel.
pub const FINE_PER_PX: f32 = 0.0015;

/// Figma `Knob` component. The hole is the black disc. The face sits inside
/// it. Dashes are not in the file; they are drawn outside the hole.
pub const FIGMA_HOLE: f32 = 299.0;
pub(super) const FIGMA_FACE: f32 = 271.0;
pub(super) const FIGMA_FACE_STROKE: f32 = 3.0;
pub(super) const FIGMA_INDICATOR_LENGTH: f32 = 60.0;
pub(super) const FIGMA_INDICATOR_THICKNESS: f32 = 20.0;
/// Center of the indicator, measured from the hole center.
///
/// The rectangle sits at `(190, 114)` with size `60×20` before its rotation,
/// so its center is `(220, 124)`. The hole center is `(149.5, 149.5)`.
pub(super) const FIGMA_INDICATOR_DISTANCE: f32 = 74.96999;
/// Bottom rim catch-light just below the hole: offset `(0, 2)`, blur `0`.
/// Painted behind the black well so the hole itself stays perfectly concentric
/// with the knob/button face.
pub(super) const FIGMA_HOLE_LIGHT_OFFSET_Y: f32 = 2.0;
/// Drop shadow on the hole: offset `(0, 3)`, blur `6`, spread `0`.
pub(super) const FIGMA_SHADOW_OFFSET_Y: f32 = 3.0;
pub(super) const FIGMA_SHADOW_BLUR: f32 = 6.0;
/// Hard lip above the hole: offset `(0, -1)`, blur `0`.
pub(super) const FIGMA_LIP_OFFSET_Y: f32 = -1.0;
/// Clear pixels between the hole's edge and the inner end of a tick.
///
/// The knob component is 391 px. The hole sits at `(46, 46)`. A 22 px tick
/// ends 21.5 px outside the hole. Our dashes are shorter; this gap stays.
pub(super) const FIGMA_RING_GAP: f32 = 21.5;

/// Geometry of one knob size.
///
/// `hole` is the black disc. `face` is the gray disc inside it, always
/// smaller, so the ring shows. `tick_gap` is the clear space between the
/// hole and our dashes. `diameter` includes that ring. `travel` is the
/// vertical drag that covers the normalized range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnobMetrics {
    pub diameter: f32,
    pub hole: f32,
    pub face: f32,
    pub face_stroke: f32,
    pub tick_count: u16,
    pub tick_length: f32,
    pub tick_width: f32,
    pub tick_gap: f32,
    pub indicator_length: f32,
    pub indicator_thickness: f32,
    /// Center of the indicator, measured from the disc center.
    pub indicator_distance: f32,
    pub travel: f32,
}

/// The control mounted on every parameter.
///
/// Same 48 px footprint as the first small knob: a 28 px face, 17 dashes of
/// 4×1 with a 2 px gap, and the short radial mark. The hole is 34 px, so the
/// black ring is 3 px all the way around.
pub const KNOB_SMALL: KnobMetrics = KnobMetrics {
    diameter: 48.0,
    hole: 34.0,
    face: 28.0,
    face_stroke: 1.5,
    tick_count: 17,
    tick_length: 4.0,
    tick_width: 1.0,
    tick_gap: 2.0,
    indicator_length: 8.0,
    indicator_thickness: 2.0,
    indicator_distance: 8.5,
    travel: 96.0,
};

/// Midpoint between [`KNOB_SMALL`] and [`KNOB_LARGE`], scaled from the Figma knob.
pub const KNOB_MEDIUM: KnobMetrics = scaled_knob(90.0, 21, 5.0, 1.25, 114.0);

/// Half-scale of the Figma knob (`150 px` hole).
pub const KNOB_LARGE: KnobMetrics = scaled_knob(150.0, 25, 6.0, 1.5, 130.0);

const fn scaled_knob(
    hole: f32,
    tick_count: u16,
    tick_length: f32,
    tick_width: f32,
    travel: f32,
) -> KnobMetrics {
    let scale = hole / FIGMA_HOLE;
    let face = FIGMA_FACE * scale;
    let tick_gap = FIGMA_RING_GAP * scale;
    KnobMetrics {
        diameter: diameter_for(hole, tick_gap, tick_length),
        hole,
        face,
        face_stroke: FIGMA_FACE_STROKE * scale,
        tick_count,
        tick_length,
        tick_width,
        tick_gap,
        indicator_length: FIGMA_INDICATOR_LENGTH * scale,
        indicator_thickness: FIGMA_INDICATOR_THICKNESS * scale,
        indicator_distance: FIGMA_INDICATOR_DISTANCE * scale,
        travel,
    }
}

pub const fn tick_outer(metrics: KnobMetrics) -> f32 {
    metrics.hole * 0.5 + metrics.tick_gap + metrics.tick_length
}

const fn diameter_for(hole: f32, tick_gap: f32, tick_length: f32) -> f32 {
    (hole * 0.5 + tick_gap + tick_length) * 2.0 + 2.0
}

/// The disc, the pip, and the tick ring all sit inside `diameter`.
pub const fn metrics_fit(metrics: KnobMetrics) -> bool {
    let outer = tick_outer(metrics);
    let scale = metrics.hole / FIGMA_HOLE;
    let shadow = (FIGMA_SHADOW_OFFSET_Y + FIGMA_SHADOW_BLUR) * scale;
    metrics.diameter >= outer * 2.0 + 2.0
        && metrics.hole > metrics.face
        && metrics.face > 0.0
        && metrics.tick_gap > shadow
        && metrics.indicator_distance + metrics.indicator_length * 0.5 < metrics.face * 0.5
        && metrics.indicator_thickness > 0.0
        && metrics.tick_count >= 2
        && metrics.tick_length > 0.0
        && metrics.tick_width > 0.0
        && metrics.travel > 0.0
}

/// Geometry of one button size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonMetrics {
    pub ring: f32,
    pub face_stroke: f32,
    pub shadow_pad: f32,
    pub round_hole: f32,
    pub rect_hole_height: f32,
    pub rect_radius: f32,
    pub text_size: f32,
    pub icon_size: f32,
    pub icon_gap: f32,
    pub pad_x: f32,
}

/// Geometry of the kit button. Shares the small knob's 3 px black bezel and
/// 1.5 px diagonal face bevel.
pub const BUTTON_RING: f32 = 3.0;
pub const BUTTON_FACE_STROKE: f32 = KNOB_SMALL.face_stroke;
/// Clear margin around a button's hole so its drop shadow and top lip never clip.
pub const BUTTON_SHADOW_PAD: f32 = 2.0;
/// Outer hole diameter of the round button.
pub const BUTTON_ROUND_HOLE: f32 = 38.0;
/// Outer hole height of the rectangular button.
pub const BUTTON_RECT_HOLE_HEIGHT: f32 = 30.0;
/// Corner radius of the rectangular button's hole. The face radius shrinks by
/// [`BUTTON_RING`] so both shapes stay concentric.
pub const BUTTON_RECT_RADIUS: f32 = 9.0;
pub const BUTTON_TEXT_SIZE: f32 = 12.5;
pub const BUTTON_ICON_SIZE: f32 = 13.0;
pub const BUTTON_ICON_GAP: f32 = 6.0;
pub const BUTTON_PAD_X: f32 = 10.0;

pub const BUTTON_REGULAR: ButtonMetrics = ButtonMetrics {
    ring: BUTTON_RING,
    face_stroke: BUTTON_FACE_STROKE,
    shadow_pad: BUTTON_SHADOW_PAD,
    round_hole: BUTTON_ROUND_HOLE,
    rect_hole_height: BUTTON_RECT_HOLE_HEIGHT,
    rect_radius: BUTTON_RECT_RADIUS,
    text_size: BUTTON_TEXT_SIZE,
    icon_size: BUTTON_ICON_SIZE,
    icon_gap: BUTTON_ICON_GAP,
    pad_x: BUTTON_PAD_X,
};

/// Compact button variant for inline controls such as lane mute/solo toggles.
/// Total footprint is 26×26 px (24 px hole + 1 px shadow pad each side).
pub const BUTTON_SMALL: ButtonMetrics = ButtonMetrics {
    ring: 2.0,
    face_stroke: 1.0,
    shadow_pad: 1.0,
    round_hole: 24.0,
    rect_hole_height: 24.0,
    rect_radius: 6.0,
    text_size: 10.5,
    icon_size: 10.0,
    icon_gap: 4.0,
    pad_x: 4.0,
};

/// Widget footprints, including [`BUTTON_SHADOW_PAD`].
pub const BUTTON_ROUND_SIZE: f32 = BUTTON_ROUND_HOLE + BUTTON_SHADOW_PAD * 2.0;
pub const BUTTON_RECT_HEIGHT: f32 = BUTTON_RECT_HOLE_HEIGHT + BUTTON_SHADOW_PAD * 2.0;
pub const BUTTON_SMALL_RECT_HEIGHT: f32 =
    BUTTON_SMALL.rect_hole_height + BUTTON_SMALL.shadow_pad * 2.0;

/// Geometry of a vertical [`super::fader::Fader`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaderMetrics {
    /// Fixed width of the fader track canvas in logical pixels.
    pub width: f32,
    /// Radius of the thumb (or half-height of a rectangular cap).
    pub thumb_radius: f32,
    /// Clear vertical padding above and below the track endpoints.
    pub track_pad: f32,
    /// Stroke width of the inactive background track.
    pub track_width: f32,
    /// Stroke width of the active value segment.
    pub active_width: f32,
    /// Stroke width of the thumb outline/ring.
    pub thumb_stroke: f32,
}

pub const FADER_METRICS: FaderMetrics = FaderMetrics {
    width: 28.0,
    thumb_radius: 5.5,
    track_pad: 7.5,
    track_width: 1.5,
    active_width: 2.2,
    thumb_stroke: 1.6,
};

/// Geometry of a binary [`super::switch::Switch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchMetrics {
    /// Width of the pill track in logical pixels (excluding `shadow_pad`).
    pub track_width: f32,
    /// Height of the pill track in logical pixels (excluding `shadow_pad`).
    pub track_height: f32,
    /// Inset between the track edge and the sliding thumb in logical pixels.
    pub thumb_pad: f32,
    /// Clear margin around the track so recessed shadows and lips never clip.
    pub shadow_pad: f32,
    /// Border stroke width on flat/outlined switch painters.
    pub border_width: f32,
    /// Gap between flanking off/on labels and the switch track.
    pub label_gap: f32,
    /// Font size of flanking off/on labels in logical pixels.
    pub label_size: f32,
}

pub const SWITCH_METRICS: SwitchMetrics = SwitchMetrics {
    track_width: 34.0,
    track_height: 18.0,
    thumb_pad: 2.5,
    shadow_pad: 1.5,
    border_width: 1.25,
    label_gap: 6.0,
    label_size: 11.0,
};

/// Complete design-token set for the widget kit.
///
/// Stored by value (`Copy`) in each widget, defaulting to [`Tokens::DEFAULT`],
/// and overridable per widget via `.tokens(...)` or via the factory methods on
/// [`Tokens`] (`tokens.panel(...)`, `tokens.button(...)`, `tokens.knob(...)`,
/// `tokens.fader(...)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub palette: Palette,
    pub space: Space,
    pub radii: Radii,
    pub typography: Typography,
    pub panel_stroke: f32,
    pub panel_stroke_fade: f32,
    pub fine_per_px: f32,
    pub knob_small: KnobMetrics,
    pub knob_medium: KnobMetrics,
    pub knob_large: KnobMetrics,
    pub button_regular: ButtonMetrics,
    pub button_small: ButtonMetrics,
    pub fader: FaderMetrics,
    pub switch: SwitchMetrics,
}

impl Tokens {
    /// Default Sonomori dark hardware design tokens.
    pub const DEFAULT: Self = Self {
        palette: PALETTE,
        space: SPACE,
        radii: RADII,
        typography: TYPOGRAPHY,
        panel_stroke: PANEL_STROKE,
        panel_stroke_fade: PANEL_STROKE_FADE,
        fine_per_px: FINE_PER_PX,
        knob_small: KNOB_SMALL,
        knob_medium: KNOB_MEDIUM,
        knob_large: KNOB_LARGE,
        button_regular: BUTTON_REGULAR,
        button_small: BUTTON_SMALL,
        fader: FADER_METRICS,
        switch: SWITCH_METRICS,
    };
}

impl Default for Tokens {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ALL, BUTTON_FACE_STROKE, BUTTON_RECT_HOLE_HEIGHT, BUTTON_RECT_RADIUS, BUTTON_REGULAR,
        BUTTON_RING, BUTTON_ROUND_HOLE, BUTTON_SHADOW_PAD, BUTTON_SMALL, FIGMA_FACE,
        FIGMA_FACE_STROKE, FIGMA_HOLE, FIGMA_INDICATOR_DISTANCE, FIGMA_INDICATOR_LENGTH,
        FIGMA_INDICATOR_THICKNESS, FIGMA_RING_GAP, FIGMA_SHADOW_BLUR, FIGMA_SHADOW_OFFSET_Y,
        KNOB_LARGE, KNOB_MEDIUM, KNOB_SMALL, Tokens, metrics_fit,
    };

    #[test]
    fn default_tokens_match_const_default() {
        assert_eq!(Tokens::default(), Tokens::DEFAULT);
    }

    #[test]
    fn all_builtin_token_presets_have_unique_ids_and_valid_metrics() {
        assert_eq!(ALL.len(), crate::kit::skins::ALL.len());
        let mut ids = std::collections::HashSet::new();
        for (preset, skin) in ALL.iter().zip(crate::kit::skins::ALL.iter()) {
            assert!(ids.insert(preset.id), "duplicate token preset id {}", preset.id);
            assert_eq!(preset.id, skin.id);
            assert_eq!(preset.tokens, skin.skin.tokens);
            assert!(metrics_fit(preset.tokens.knob_small));
            assert!(metrics_fit(preset.tokens.knob_medium));
            assert!(metrics_fit(preset.tokens.knob_large));
        }
    }

    #[test]
    fn the_three_sizes_grow_and_each_holds_its_ring() {
        assert!(KNOB_SMALL.diameter < KNOB_MEDIUM.diameter);
        assert!(KNOB_MEDIUM.diameter < KNOB_LARGE.diameter);
        assert!(KNOB_SMALL.face < KNOB_MEDIUM.face);
        assert!(KNOB_MEDIUM.face < KNOB_LARGE.face);
        assert!(metrics_fit(KNOB_SMALL));
        assert!(metrics_fit(KNOB_MEDIUM));
        assert!(metrics_fit(KNOB_LARGE));
    }

    #[test]
    fn the_large_knob_is_half_scale_of_the_figma_component() {
        let scale = 150.0 / FIGMA_HOLE;
        assert_eq!(KNOB_LARGE.hole, 150.0);
        assert!((KNOB_LARGE.face - FIGMA_FACE * scale).abs() < 1.0e-3);
        assert!((KNOB_LARGE.face_stroke - FIGMA_FACE_STROKE * scale).abs() < 1.0e-3);
        assert!((KNOB_LARGE.indicator_length - FIGMA_INDICATOR_LENGTH * scale).abs() < 1.0e-3);
        assert!(
            (KNOB_LARGE.indicator_thickness - FIGMA_INDICATOR_THICKNESS * scale).abs() < 1.0e-3
        );
        assert!((KNOB_LARGE.indicator_distance - FIGMA_INDICATOR_DISTANCE * scale).abs() < 1.0e-3);
        let dx = 220.0_f32 - 149.5;
        let dy = 124.0_f32 - 149.5;
        let distance = (dx * dx + dy * dy).sqrt();
        assert!((FIGMA_INDICATOR_DISTANCE - distance).abs() < 1.0e-3);
        assert!((KNOB_LARGE.tick_gap - FIGMA_RING_GAP * scale).abs() < 1.0e-3);
    }

    #[test]
    fn the_small_knob_keeps_its_original_footprint() {
        assert_eq!(KNOB_SMALL.diameter, 48.0);
        assert_eq!(KNOB_SMALL.face, 28.0);
        assert_eq!(KNOB_SMALL.hole, 34.0);
        assert_eq!(KNOB_SMALL.tick_count, 17);
        assert_eq!(KNOB_SMALL.tick_length, 4.0);
        assert_eq!(KNOB_SMALL.tick_gap, 2.0);
        let ring = (KNOB_SMALL.hole - KNOB_SMALL.face) * 0.5;
        assert!((ring - 3.0).abs() < 1.0e-3);
        assert!(metrics_fit(KNOB_SMALL));
    }

    #[test]
    fn every_size_shows_the_hole_clear_of_the_dashes() {
        for metrics in [KNOB_SMALL, KNOB_MEDIUM, KNOB_LARGE] {
            let ring = (metrics.hole - metrics.face) * 0.5;
            assert!(ring > 2.5, "the ring is {ring} px");
            assert!(metrics.tick_gap > 0.0);
            assert!(metrics_fit(metrics));
        }
    }

    #[test]
    fn button_metrics_match_the_knob_ring_and_clear_its_shadow() {
        let knob_ring = (KNOB_SMALL.hole - KNOB_SMALL.face) * 0.5;
        assert!((BUTTON_RING - knob_ring).abs() < 1.0e-3);
        assert_eq!(BUTTON_FACE_STROKE, KNOB_SMALL.face_stroke);
        for hole in [BUTTON_ROUND_HOLE, BUTTON_RECT_HOLE_HEIGHT] {
            let scale = hole / FIGMA_HOLE;
            let overhang = (FIGMA_SHADOW_OFFSET_Y + FIGMA_SHADOW_BLUR) * scale;
            assert!(
                BUTTON_SHADOW_PAD > overhang,
                "shadow overhang {overhang} clips pad {BUTTON_SHADOW_PAD}"
            );
            assert!(hole > BUTTON_RING * 2.0);
        }
        assert!(BUTTON_RECT_RADIUS > BUTTON_RING);
        for metrics in [BUTTON_REGULAR, BUTTON_SMALL] {
            for hole in [metrics.round_hole, metrics.rect_hole_height] {
                let scale = hole / FIGMA_HOLE;
                let overhang = (FIGMA_SHADOW_OFFSET_Y + FIGMA_SHADOW_BLUR) * scale;
                assert!(
                    metrics.shadow_pad > overhang,
                    "shadow overhang {overhang} clips pad {}",
                    metrics.shadow_pad
                );
                assert!(hole > metrics.ring * 2.0);
            }
            assert!(metrics.rect_radius > metrics.ring);
        }
        // Small button fits comfortably within a 30 px inline lane row.
        assert!(BUTTON_SMALL.rect_hole_height + BUTTON_SMALL.shadow_pad * 2.0 <= 30.0);
    }
}
