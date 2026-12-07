//! Unified Design Tokens section for Storybook: Font & Size playground,
//! live Token Overrides, and live Palette/Caption/Metric inspector.

use ui::kit::{ButtonContent, ButtonShape, ButtonSize, KnobSize, Skin, Tokens, Track, caption};
use ui::nice_plug_iced::iced::alignment::{Horizontal, Vertical};
use ui::nice_plug_iced::iced::font::{Family, Style as FontStyle, Weight};
use ui::nice_plug_iced::iced::widget::{button as iced_button, column, container, row, space, text};
use ui::nice_plug_iced::iced::{Background, Border, Color, Font, Length, Padding};

use crate::icons;
use crate::ui::{DemoState, El, Message, cull, format_color, section_header, section_sublabel};

/// Curated font family options for live testing.
#[derive(Clone, Copy, Debug)]
pub struct FontFamilyOption {
    pub label: &'static str,
    pub family: Family,
}

pub const FONT_FAMILIES: &[FontFamilyOption] = &[
    FontFamilyOption {
        label: "Fira Sans (Default)",
        family: Font::DEFAULT.family,
    },
    FontFamilyOption {
        label: "Helvetica Neue",
        family: Family::Name("Helvetica Neue"),
    },
    FontFamilyOption {
        label: "Avenir Next",
        family: Family::Name("Avenir Next"),
    },
    FontFamilyOption {
        label: "Avenir Condensed",
        family: Family::Name("Avenir Next Condensed"),
    },
    FontFamilyOption {
        label: "Menlo",
        family: Family::Name("Menlo"),
    },
    FontFamilyOption {
        label: "Monaco",
        family: Family::Name("Monaco"),
    },
    FontFamilyOption {
        label: "Monospace",
        family: Family::Monospace,
    },
    FontFamilyOption {
        label: "Optima",
        family: Family::Name("Optima"),
    },
    FontFamilyOption {
        label: "Palatino",
        family: Family::Name("Palatino"),
    },
    FontFamilyOption {
        label: "Serif",
        family: Family::Serif,
    },
];

pub const FONT_WEIGHTS: &[(&str, Weight)] = &[
    ("Light", Weight::Light),
    ("Normal", Weight::Normal),
    ("Medium", Weight::Medium),
    ("Semibold", Weight::Semibold),
    ("Bold", Weight::Bold),
];

pub const FONT_STYLES: &[(&str, FontStyle)] = &[
    ("Normal", FontStyle::Normal),
    ("Italic", FontStyle::Italic),
];

/// Numeric design tokens that can be nudged on the fly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenField {
    HeadingSize,
    BodySize,
    CaptionSize,
    CaptionLine,
    CaptionGap,
    ButtonRegTextSize,
    ButtonSmallTextSize,
    PanelRadius,
    PanelStroke,
    PanelStrokeFade,
    SpacePanel,
    SpaceGap,
    SpaceControl,
    ButtonRegRadius,
}

impl TokenField {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HeadingSize => "Heading Size",
            Self::BodySize => "Body Size",
            Self::CaptionSize => "Caption Size",
            Self::CaptionLine => "Caption Line",
            Self::CaptionGap => "Caption Gap",
            Self::ButtonRegTextSize => "Btn Reg Text",
            Self::ButtonSmallTextSize => "Btn Sm Text",
            Self::PanelRadius => "Panel Radius",
            Self::PanelStroke => "Panel Stroke",
            Self::PanelStrokeFade => "Stroke Fade",
            Self::SpacePanel => "Space · Panel",
            Self::SpaceGap => "Space · Gap",
            Self::SpaceControl => "Space · Ctrl",
            Self::ButtonRegRadius => "Btn Radius",
        }
    }

    pub const fn step(self) -> f32 {
        match self {
            Self::HeadingSize
            | Self::BodySize
            | Self::CaptionSize
            | Self::ButtonRegTextSize
            | Self::ButtonSmallTextSize
            | Self::PanelStroke => 0.5,
            Self::PanelStrokeFade => 0.05,
            Self::SpacePanel => 2.0,
            Self::CaptionLine
            | Self::CaptionGap
            | Self::PanelRadius
            | Self::SpaceGap
            | Self::SpaceControl
            | Self::ButtonRegRadius => 1.0,
        }
    }

    pub const fn range(self) -> (f32, f32) {
        match self {
            Self::HeadingSize => (10.0, 24.0),
            Self::BodySize => (9.0, 20.0),
            Self::CaptionSize => (8.0, 20.0),
            Self::CaptionLine => (10.0, 28.0),
            Self::CaptionGap => (0.0, 14.0),
            Self::ButtonRegTextSize => (8.0, 20.0),
            Self::ButtonSmallTextSize => (7.5, 16.0),
            Self::PanelRadius => (0.0, 20.0),
            Self::PanelStroke => (0.0, 4.0),
            Self::PanelStrokeFade => (0.0, 1.0),
            Self::SpacePanel => (0.0, 24.0),
            Self::SpaceGap => (0.0, 20.0),
            Self::SpaceControl => (0.0, 16.0),
            Self::ButtonRegRadius => (3.5, 16.0),
        }
    }

    pub fn get(self, tokens: &Tokens) -> f32 {
        match self {
            Self::HeadingSize => tokens.typography.heading_size,
            Self::BodySize => tokens.typography.body_size,
            Self::CaptionSize => tokens.typography.caption_size,
            Self::CaptionLine => tokens.typography.caption_line,
            Self::CaptionGap => tokens.typography.caption_gap,
            Self::ButtonRegTextSize => tokens.button_regular.text_size,
            Self::ButtonSmallTextSize => tokens.button_small.text_size,
            Self::PanelRadius => tokens.radii.panel,
            Self::PanelStroke => tokens.panel_stroke,
            Self::PanelStrokeFade => tokens.panel_stroke_fade,
            Self::SpacePanel => tokens.space.panel,
            Self::SpaceGap => tokens.space.gap,
            Self::SpaceControl => tokens.space.control,
            Self::ButtonRegRadius => tokens.button_regular.rect_radius,
        }
    }

    pub fn nudge(self, tokens: &mut Tokens, delta: f32) -> f32 {
        let (min, max) = self.range();
        let next = ((self.get(tokens) + delta) * 100.0).round() / 100.0;
        let clamped = next.clamp(min, max);
        match self {
            Self::HeadingSize => tokens.typography.heading_size = clamped,
            Self::BodySize => tokens.typography.body_size = clamped,
            Self::CaptionSize => {
                tokens.typography.caption_size = clamped;
                if tokens.typography.caption_line < clamped + 3.0 {
                    tokens.typography.caption_line = (clamped + 4.0).clamp(10.0, 28.0);
                }
            }
            Self::CaptionLine => tokens.typography.caption_line = clamped,
            Self::CaptionGap => tokens.typography.caption_gap = clamped,
            Self::ButtonRegTextSize => tokens.button_regular.text_size = clamped,
            Self::ButtonSmallTextSize => tokens.button_small.text_size = clamped,
            Self::PanelRadius => tokens.radii.panel = clamped,
            Self::PanelStroke => tokens.panel_stroke = clamped,
            Self::PanelStrokeFade => tokens.panel_stroke_fade = clamped,
            Self::SpacePanel => tokens.space.panel = clamped,
            Self::SpaceGap => tokens.space.gap = clamped,
            Self::SpaceControl => tokens.space.control = clamped,
            Self::ButtonRegRadius => tokens.button_regular.rect_radius = clamped,
        }
        clamped
    }

    pub fn format_value(self, value: f32) -> String {
        match self {
            Self::PanelStrokeFade => format!("{value:.2}"),
            _ if (value.fract()).abs() < 0.01 => format!("{value:.0}"),
            _ => format!("{value:.1}"),
        }
    }
}

/// Palette color slots that can be overridden quickly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteSlot {
    Accent,
    Surface,
    Well,
    Canvas,
    Text,
    Muted,
}

impl PaletteSlot {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Accent => "accent",
            Self::Surface => "surface",
            Self::Well => "well",
            Self::Canvas => "canvas",
            Self::Text => "text",
            Self::Muted => "muted",
        }
    }

    pub fn get(self, tokens: &Tokens) -> Color {
        match self {
            Self::Accent => tokens.palette.accent,
            Self::Surface => tokens.palette.surface,
            Self::Well => tokens.palette.well,
            Self::Canvas => tokens.palette.canvas,
            Self::Text => tokens.palette.text,
            Self::Muted => tokens.palette.muted,
        }
    }

    pub fn set(self, tokens: &mut Tokens, color: Color) {
        match self {
            Self::Accent => tokens.palette.accent = color,
            Self::Surface => tokens.palette.surface = color,
            Self::Well => tokens.palette.well = color,
            Self::Canvas => tokens.palette.canvas = color,
            Self::Text => tokens.palette.text = color,
            Self::Muted => tokens.palette.muted = color,
        }
    }
}

const ACCENT_CHIPS: &[(&str, Color)] = &[
    ("Orange", Color::from_rgba8(255, 90, 36, 1.0)),
    ("Cyan", Color::from_rgba8(56, 198, 180, 1.0)),
    ("Amber", Color::from_rgba8(244, 164, 60, 1.0)),
    ("Violet", Color::from_rgba8(168, 112, 255, 1.0)),
    ("Lime", Color::from_rgba8(130, 224, 72, 1.0)),
    ("Rose", Color::from_rgba8(240, 88, 122, 1.0)),
    ("Sky", Color::from_rgba8(92, 184, 255, 1.0)),
    ("Yellow", Color::from_rgba8(255, 230, 0, 1.0)),
    ("Deep Pine", Color::from_rgba8(25, 51, 50, 1.0)),
];

const SURFACE_CHIPS: &[(&str, Color)] = &[
    ("Charcoal", Color::from_rgb(0.2, 0.2, 0.2)),
    ("Slate", Color::from_rgba8(26, 36, 43, 1.0)),
    ("Walnut", Color::from_rgba8(48, 40, 34, 1.0)),
    ("Black", Color::from_rgba8(20, 20, 20, 1.0)),
    ("Aluminum", Color::from_rgba8(232, 234, 238, 1.0)),
    ("Verdigris", Color::from_rgba8(91, 175, 168, 1.0)),
];

const WELL_CHIPS: &[(&str, Color)] = &[
    ("Charcoal", Color::from_rgba8(34, 34, 36, 1.0)),
    ("Slate", Color::from_rgba8(16, 22, 28, 1.0)),
    ("Walnut", Color::from_rgba8(29, 25, 22, 1.0)),
    ("Black", Color::from_rgba8(8, 8, 10, 1.0)),
    ("Aluminum", Color::from_rgba8(220, 223, 229, 1.0)),
    ("Verdigris", Color::from_rgba8(79, 159, 153, 1.0)),
];

const CANVAS_CHIPS: &[(&str, Color)] = &[
    ("Obsidian", Color::from_rgba8(18, 18, 20, 1.0)),
    ("Deep Slate", Color::from_rgba8(16, 22, 27, 1.0)),
    ("Dark Wood", Color::from_rgba8(28, 24, 20, 1.0)),
    ("Pure Black", Color::from_rgba8(0, 0, 0, 1.0)),
    ("Daylight", Color::from_rgba8(212, 214, 218, 1.0)),
    ("Dock", Color::from_rgba8(34, 34, 37, 1.0)),
];

const TEXT_CHIPS: &[(&str, Color)] = &[
    ("Off-White", Color::from_rgba8(232, 232, 236, 1.0)),
    ("White", Color::from_rgba8(255, 255, 255, 1.0)),
    ("Warm Cream", Color::from_rgba8(242, 232, 218, 1.0)),
    ("Ice", Color::from_rgba8(226, 240, 244, 1.0)),
    ("Ink", Color::from_rgba8(28, 30, 34, 1.0)),
    ("Deep Pine", Color::from_rgba8(15, 26, 26, 1.0)),
];

const MUTED_CHIPS: &[(&str, Color)] = &[
    ("Cool Gray", Color::from_rgba8(140, 144, 150, 1.0)),
    ("Slate Mist", Color::from_rgba8(120, 148, 156, 1.0)),
    ("Warm Gray", Color::from_rgba8(158, 142, 126, 1.0)),
    ("Silver", Color::from_rgba8(184, 184, 184, 1.0)),
    ("Aluminum Ink", Color::from_rgba8(102, 106, 114, 1.0)),
    ("Pine Ink", Color::from_rgba8(34, 68, 67, 1.0)),
];

pub fn font_family_label(family: Family) -> &'static str {
    for opt in FONT_FAMILIES {
        if opt.family == family {
            return opt.label;
        }
    }
    match family {
        Family::Name(name) => name,
        Family::SansSerif => "Sans Serif",
        Family::Serif => "Serif",
        Family::Cursive => "Cursive",
        Family::Fantasy => "Fantasy",
        Family::Monospace => "Monospace",
    }
}

pub fn font_weight_label(weight: Weight) -> &'static str {
    match weight {
        Weight::Thin => "Thin",
        Weight::ExtraLight => "ExtraLight",
        Weight::Light => "Light",
        Weight::Normal => "Normal",
        Weight::Medium => "Medium",
        Weight::Semibold => "Semibold",
        Weight::Bold => "Bold",
        Weight::ExtraBold => "ExtraBold",
        Weight::Black => "Black",
    }
}

pub fn font_style_label(style: FontStyle) -> &'static str {
    match style {
        FontStyle::Normal => "Normal",
        FontStyle::Italic => "Italic",
        FontStyle::Oblique => "Oblique",
    }
}

/// Renders the unified Design Tokens section: Font & Size playground, live
/// Token Overrides, Specimen preview, Captions, and all 15 live Palette
/// swatches.
pub fn render_tokens_section<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let tokens = skin.tokens;
    let modified = state.are_tokens_modified();

    let reset_tokens_btn = skin
        .button(
            ButtonContent::IconText(icons::reset(), "Reset Tokens".into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            modified,
            Message::ResetTokens,
        )
        .enabled(modified);

    let header_bar = row![
        section_header(
            "DESIGN TOKENS",
            "Audition fonts & sizes, override the active skin's tokens live, and inspect every swatch and metric.",
            &tokens,
        ),
        reset_tokens_btn,
    ]
    .spacing(8.0)
    .align_y(Vertical::Center)
    .width(Length::Fill);

    // 2. Font family, weight, style pickers
    let current_font = tokens.typography.font;

    let family_row_1 = row(FONT_FAMILIES[..5].iter().map(|opt| {
        skin.button(
            ButtonContent::Text(opt.label.into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            current_font.family == opt.family,
            Message::SetFontFamily(opt.family),
        )
        .into()
    }))
    .spacing(6.0)
    .align_y(Vertical::Center);

    let family_row_2 = row(FONT_FAMILIES[5..].iter().map(|opt| {
        skin.button(
            ButtonContent::Text(opt.label.into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            current_font.family == opt.family,
            Message::SetFontFamily(opt.family),
        )
        .into()
    }))
    .spacing(6.0)
    .align_y(Vertical::Center);

    let weight_buttons = row(FONT_WEIGHTS.iter().map(|&(label, w)| {
        skin.button(
            ButtonContent::Text(label.into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            current_font.weight == w,
            Message::SetFontWeight(w),
        )
        .into()
    }))
    .spacing(6.0)
    .align_y(Vertical::Center);

    let style_buttons = row(FONT_STYLES.iter().map(|&(label, s)| {
        skin.button(
            ButtonContent::Text(label.into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            current_font.style == s,
            Message::SetFontStyle(s),
        )
        .into()
    }))
    .spacing(6.0)
    .align_y(Vertical::Center);

    let font_controls = column![
        section_sublabel("Font Family · Weight · Style", &tokens),
        family_row_1,
        family_row_2,
        row![
            text("WEIGHT")
                .font(tokens.typography.font)
                .size(10.0)
                .color(tokens.palette.muted),
            weight_buttons,
            space::horizontal().width(14.0),
            text("STYLE")
                .font(tokens.typography.font)
                .size(10.0)
                .color(tokens.palette.muted),
            style_buttons,
        ]
        .spacing(8.0)
        .align_y(Vertical::Center),
    ]
    .spacing(6.0);

    // 3. Typography size steppers
    let type_size_steppers = column![
        section_sublabel("Typography Sizes (px)", &tokens),
        row![
            token_stepper(TokenField::HeadingSize, skin),
            token_stepper(TokenField::BodySize, skin),
            token_stepper(TokenField::CaptionSize, skin),
            token_stepper(TokenField::CaptionLine, skin),
        ]
        .spacing(8.0)
        .width(Length::Fill),
        row![
            token_stepper(TokenField::CaptionGap, skin),
            token_stepper(TokenField::ButtonRegTextSize, skin),
            token_stepper(TokenField::ButtonSmallTextSize, skin),
            space::horizontal().width(Length::FillPortion(1)),
        ]
        .spacing(8.0)
        .width(Length::Fill),
    ]
    .spacing(6.0);

    // 4. Live Type & Control Specimen
    let specimen = render_type_specimen(state, skin);

    // 5. Geometry & Spacing token steppers
    let geometry_steppers = column![
        section_sublabel("Geometry & Spacing Overrides", &tokens),
        row![
            token_stepper(TokenField::PanelRadius, skin),
            token_stepper(TokenField::PanelStroke, skin),
            token_stepper(TokenField::PanelStrokeFade, skin),
            token_stepper(TokenField::ButtonRegRadius, skin),
        ]
        .spacing(8.0)
        .width(Length::Fill),
        row![
            token_stepper(TokenField::SpacePanel, skin),
            token_stepper(TokenField::SpaceGap, skin),
            token_stepper(TokenField::SpaceControl, skin),
            space::horizontal().width(Length::FillPortion(1)),
        ]
        .spacing(8.0)
        .width(Length::Fill),
    ]
    .spacing(6.0);

    // 6. Palette quick overrides
    let palette_overrides = column![
        section_sublabel("Palette Quick Overrides (click any swatch to override live)", &tokens),
        palette_row(PaletteSlot::Accent, ACCENT_CHIPS, &tokens),
        palette_row(PaletteSlot::Surface, SURFACE_CHIPS, &tokens),
        palette_row(PaletteSlot::Well, WELL_CHIPS, &tokens),
        palette_row(PaletteSlot::Canvas, CANVAS_CHIPS, &tokens),
        palette_row(PaletteSlot::Text, TEXT_CHIPS, &tokens),
        palette_row(PaletteSlot::Muted, MUTED_CHIPS, &tokens),
    ]
    .spacing(5.0);

    let top_split = row![
        column![font_controls, type_size_steppers]
            .spacing(12.0)
            .width(Length::FillPortion(3)),
        column![specimen].spacing(8.0).width(Length::FillPortion(2)),
    ]
    .spacing(14.0)
    .align_y(Vertical::Top)
    .width(Length::Fill);

    let middle_split = row![
        column![geometry_steppers].width(Length::FillPortion(3)),
        column![palette_overrides].width(Length::FillPortion(2)),
    ]
    .spacing(14.0)
    .align_y(Vertical::Top)
    .width(Length::Fill);

    // 7. Live Captions + Complete 15-Swatch Palette Inspector + Summary
    let p = tokens.palette;
    let swatches: [(&str, Color); 15] = [
        ("canvas", p.canvas),
        ("surface", p.surface),
        ("well", p.well),
        ("panel_stroke", p.panel_stroke),
        ("text", p.text),
        ("muted", p.muted),
        ("accent", p.accent),
        ("knob_hole", p.knob_hole),
        ("knob_face", p.knob_face),
        ("knob_edge", p.knob_edge),
        ("knob_hole_light", p.knob_hole_light),
        ("knob_hole_lip", p.knob_hole_lip),
        ("knob_mark", p.knob_mark),
        ("knob_shadow", p.knob_shadow),
        ("tick", p.tick),
    ];

    let swatch_row_1 = row(swatches[..8]
        .iter()
        .map(|(name, color)| swatch_tile(name, *color, &tokens)))
    .spacing(8.0)
    .width(Length::Fill);
    let swatch_row_2 = row(swatches[8..]
        .iter()
        .map(|(name, color)| swatch_tile(name, *color, &tokens)))
    .spacing(8.0)
    .width(Length::Fill);

    let captions_demo = row![
        caption_box("caption::label", caption::label("CUTOFF", &tokens), &tokens),
        caption_box(
            "caption::label_disabled",
            caption::label_disabled("CUTOFF", &tokens),
            &tokens,
        ),
        caption_box("caption::value", caption::value("4.2 kHz", &tokens), &tokens),
        caption_box(
            "caption::value_disabled",
            caption::value_disabled("4.2 kHz", &tokens),
            &tokens,
        ),
    ]
    .spacing(12.0)
    .width(Length::Fill);

    let metrics_text = text(format!(
        "Font({} {} {})  ·  Typography(h={}, b={}, cap={}, line={}, gap={})  ·  Space(page={}, gap={}, panel={}, ctrl={})  ·  Radii(panel={})  ·  Stroke(w={}, fade={:.2})",
        font_family_label(tokens.typography.font.family),
        font_weight_label(tokens.typography.font.weight),
        font_style_label(tokens.typography.font.style),
        tokens.typography.heading_size,
        tokens.typography.body_size,
        tokens.typography.caption_size,
        tokens.typography.caption_line,
        tokens.typography.caption_gap,
        tokens.space.page,
        tokens.space.gap,
        tokens.space.panel,
        tokens.space.control,
        tokens.radii.panel,
        tokens.panel_stroke,
        tokens.panel_stroke_fade,
    ))
    .font(tokens.typography.mono_font)
    .size(10.5)
    .color(tokens.palette.muted);

    let inspector = column![
        section_sublabel("Live Palette Swatches & Captions", &tokens),
        cull(captions_demo),
        cull(swatch_row_1),
        cull(swatch_row_2),
        metrics_text,
    ]
    .spacing(8.0);

    let content = column![
        header_bar,
        top_split,
        middle_split,
        inspector,
    ]
    .spacing(12.0);

    skin.panel(content).into()
}

fn render_type_specimen<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let tokens = skin.tokens;
    let font = tokens.typography.font;
    let bg = tokens.palette.well;
    let border_color = tokens.palette.panel_stroke;

    let active_font_summary = format!(
        "{} · {} · {}",
        font_family_label(font.family),
        font_weight_label(font.weight),
        font_style_label(font.style),
    );

    let text_samples = column![
        text("LIVE SPECIMEN")
            .font(font)
            .size(10.0)
            .color(tokens.palette.accent),
        text(active_font_summary)
            .font(tokens.typography.mono_font)
            .size(10.5)
            .color(tokens.palette.muted),
        text("Heading · Analog Filter Bank")
            .font(font)
            .size(tokens.typography.heading_size)
            .color(tokens.palette.text),
        text("Body · Drag controls to preview legibility at any size.")
            .font(font)
            .size(tokens.typography.body_size)
            .color(tokens.palette.text),
        text("Muted · 48.0 kHz · 128 samples · -6.4 dBFS")
            .font(font)
            .size(tokens.typography.caption_size)
            .color(tokens.palette.muted),
        row![
            caption::label("CUTOFF", &tokens),
            caption::value("4.28 kHz", &tokens),
        ]
        .spacing(8.0)
        .width(Length::Fill),
    ]
    .spacing(4.0);

    let live_controls = row![
        skin.knob(
            state.knobs[1],
            format!("{:.0} Hz", 40.0 + state.knobs[1] * 12_000.0),
            "CUTOFF",
            KnobSize::Small,
            Track::Ticks,
            |g| Message::KnobGesture(1, "Specimen Cutoff", g),
        ),
        skin.fader(
            state.faders[2],
            format!("{:.0} ms", 5.0 + state.faders[2] * 495.0),
            "DECAY",
            64.0,
            |g| Message::FaderGesture(2, "Specimen Decay", g),
        ),
        column![
            skin.button(
                ButtonContent::Text("SYNC".into()),
                ButtonShape::Rect,
                ButtonSize::Regular,
                state.buttons[9],
                Message::ToggleButton(9, "Specimen Sync"),
            ),
            skin.button(
                ButtonContent::IconText(icons::play(), "PLAY".into()),
                ButtonShape::Rect,
                ButtonSize::Small,
                state.buttons[11],
                Message::ToggleButton(11, "Specimen Play"),
            ),
        ]
        .spacing(6.0),
    ]
    .spacing(12.0)
    .align_y(Vertical::Center);

    container(column![text_samples, live_controls].spacing(10.0))
        .padding(Padding::new(10.0))
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border_color,
                width: 1.0,
                radius: tokens.radii.panel.min(8.0).into(),
            },
            ..Default::default()
        })
        .into()
}

fn token_stepper<'a>(field: TokenField, skin: Skin) -> El<'a> {
    let tokens = skin.tokens;
    let value = field.get(&tokens);
    let step = field.step();
    let (min, max) = field.range();
    let bg = tokens.palette.well;
    let border_color = tokens.palette.panel_stroke;

    let dec = skin
        .button(
            ButtonContent::Text("-".into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            false,
            Message::NudgeToken(field, -step),
        )
        .enabled(value > min + 1e-4);

    let inc = skin
        .button(
            ButtonContent::Text("+".into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            false,
            Message::NudgeToken(field, step),
        )
        .enabled(value < max - 1e-4);

    let val_label = text(field.format_value(value))
        .font(tokens.typography.mono_font)
        .size(11.0)
        .color(tokens.palette.text)
        .align_x(Horizontal::Center)
        .width(Length::Fill);

    container(
        column![
            text(field.label())
                .font(tokens.typography.font)
                .size(10.0)
                .color(tokens.palette.muted),
            row![dec, val_label, inc]
                .spacing(4.0)
                .align_y(Vertical::Center)
                .width(Length::Fill),
        ]
        .spacing(4.0)
        .width(Length::Fill),
    )
    .padding(Padding::from([5.0, 6.0]))
    .width(Length::FillPortion(1))
    .style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 4.0.into(),
        },
        ..Default::default()
    })
    .into()
}

fn palette_row<'a>(
    slot: PaletteSlot,
    chips: &'static [(&'static str, Color)],
    tokens: &Tokens,
) -> El<'a> {
    let current = slot.get(tokens);
    let border_default = tokens.palette.panel_stroke;
    let accent = tokens.palette.accent;

    let swatch_buttons = row(chips.iter().map(|&(_name, color)| {
        let selected = colors_close(current, color);
        let stroke = if selected { accent } else { border_default };
        let stroke_w = if selected { 2.0 } else { 1.0 };
        iced_button(
            space::horizontal()
                .width(Length::Fixed(18.0))
                .height(Length::Fixed(16.0)),
        )
        .padding(0)
        .on_press(Message::SetPaletteColor(slot, color))
        .style(move |_iced_theme, _status| iced_button::Style {
            background: Some(Background::Color(color)),
            border: Border {
                color: stroke,
                width: stroke_w,
                radius: 3.0.into(),
            },
            ..Default::default()
        })
        .into()
    }))
    .spacing(4.0)
    .align_y(Vertical::Center);

    row![
        text(slot.label())
            .font(tokens.typography.mono_font)
            .size(10.5)
            .color(tokens.palette.muted)
            .width(Length::Fixed(54.0)),
        swatch_buttons,
        space::horizontal(),
        text(format_color(current))
            .font(tokens.typography.mono_font)
            .size(10.0)
            .color(tokens.palette.muted),
    ]
    .spacing(6.0)
    .align_y(Vertical::Center)
    .width(Length::Fill)
    .into()
}

fn caption_box<'a>(title: &'a str, content: El<'a>, tokens: &Tokens) -> El<'a> {
    let border_color = tokens.palette.panel_stroke;
    let bg = tokens.palette.well;
    container(
        column![
            text(title)
                .font(tokens.typography.mono_font)
                .size(10.0)
                .color(tokens.palette.muted),
            content,
        ]
        .spacing(4.0)
        .align_x(Horizontal::Center)
        .width(Length::Fill),
    )
    .padding(Padding::new(6.0))
    .width(Length::FillPortion(1))
    .style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 4.0.into(),
        },
        ..Default::default()
    })
    .into()
}

fn swatch_tile<'a>(name: &'a str, color: Color, tokens: &Tokens) -> El<'a> {
    let border_color = tokens.palette.panel_stroke;
    let chip = container(space::horizontal().width(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fixed(22.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                color: border_color,
                width: 1.0,
                radius: 3.0.into(),
            },
            ..Default::default()
        });

    let hex = format_color(color);
    column![
        chip,
        text(name)
            .font(tokens.typography.font)
            .size(10.0)
            .color(tokens.palette.text),
        text(hex)
            .font(tokens.typography.mono_font)
            .size(9.5)
            .color(tokens.palette.muted),
    ]
    .spacing(2.0)
    .width(Length::FillPortion(1))
    .into()
}

fn colors_close(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 0.01
        && (a.g - b.g).abs() < 0.01
        && (a.b - b.b).abs() < 0.01
        && (a.a - b.a).abs() < 0.01
}
