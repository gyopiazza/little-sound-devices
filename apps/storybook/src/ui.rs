//! Interactive Storybook UI built on `ui::core::shell` and `ui::kit`.

use std::cell::Cell;
use std::sync::Arc;

use nice_plug::prelude::ResizeHint;
use ui::core::shell::{
    self, EditorState, PluginEditor, Repaint, attach_wake, open_editor, shutdown_wake,
};
use ui::kit::skins::{
    ALL as SKINS, SkinPreset, flat_arc_knob_painter, line_dial_knob_painter, ring_dot_knob_painter,
};
use ui::kit::{
    ButtonContent, ButtonShape, ButtonSize, Gesture, KnobSize, KnobVariant, Palette, Radii, Skin,
    Tokens, Track, button, fader, flat_switch_painter, knob, panel, recessed_fader_painter,
    recessed_knob_painter, recessed_switch_painter, ring_fader_painter, switch,
};
use ui::nice_plug_iced::iced::advanced::layout::{self, Layout};
use ui::nice_plug_iced::iced::advanced::overlay;
use ui::nice_plug_iced::iced::advanced::renderer;
use ui::nice_plug_iced::iced::advanced::widget::{Operation, Tree, Widget};
use ui::nice_plug_iced::iced::advanced::{Clipboard, Shell};
use ui::nice_plug_iced::iced::alignment::{Horizontal, Vertical};
use ui::nice_plug_iced::iced::font::{Family, Style as FontStyle, Weight};
use ui::nice_plug_iced::iced::widget::{column, container, row, scrollable, space, text};
use ui::nice_plug_iced::iced::{
    self, Color, Element, Event, Length, Padding, Rectangle, Renderer, Size, Subscription, Task,
    Vector, mouse,
};
use ui::nice_plug_iced::{IcedNiceContext, PersistentState};

use crate::icons;
use crate::tokens_lab::{
    PaletteSlot, TokenField, font_family_label, font_style_label, font_weight_label,
    render_tokens_section,
};

pub(crate) type El<'a> = Element<'a, Message, iced::Theme, Renderer>;

/// Navigation tabs for filtering the Storybook canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    All,
    Tokens,
    Buttons,
    Switches,
    Knobs,
    Faders,
    Panels,
    Tiers,
}

impl Section {
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Tokens,
        Self::Buttons,
        Self::Switches,
        Self::Knobs,
        Self::Faders,
        Self::Panels,
        Self::Tiers,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Tokens => "Tokens",
            Self::Buttons => "Buttons",
            Self::Switches => "Switches",
            Self::Knobs => "Knobs",
            Self::Faders => "Faders",
            Self::Panels => "Panels",
            Self::Tiers => "3 Tiers",
        }
    }

    pub const fn shows(self, target: Self) -> bool {
        matches!(self, Self::All) || matches!((self, target), (a, b) if a as u8 == b as u8)
    }
}

/// Persistent interactive state for all demo buttons and knobs.
#[derive(Clone, Debug)]
pub struct DemoState {
    pub skin_index: usize,
    /// Live design tokens applied across the entire Storybook (initialized from
    /// the active skin's tokens and editable on the fly in the Tokens section).
    pub tokens: Tokens,
    pub section: Section,
    /// Interactive toggle states for the button showcase.
    pub buttons: [bool; 14],
    /// Interactive toggle states for the binary switch showcase.
    pub switches: [bool; 8],
    /// Interactive normalized values (0.0..=1.0) for the knob showcase.
    pub knobs: [f32; 13],
    /// Default normalized values for double-click / Cmd-click reset.
    pub knob_defaults: [f32; 13],
    /// Value captured on `Gesture::Started` so `Gesture::Cancelled` restores it.
    pub knob_drag_origin: [f32; 13],
    /// Interactive normalized values (0.0..=1.0) for the fader showcase.
    pub faders: [f32; 11],
    /// Default normalized values for fader double-click / Cmd-click reset.
    pub fader_defaults: [f32; 11],
    /// Value captured on `Gesture::Started` so `Gesture::Cancelled` restores it.
    pub fader_drag_origin: [f32; 11],
    /// Human-readable description of the most recent user interaction.
    pub last_event: String,
    pub interaction_count: u64,
}

impl Default for DemoState {
    fn default() -> Self {
        let knob_defaults = [
            0.0,  // 0: Small 0%
            0.25, // 1: Small 25%
            0.50, // 2: Small 50%
            0.75, // 3: Small 75%
            1.0,  // 4: Small 100%
            0.62, // 5: Medium Default
            0.40, // 6: Large Default
            0.68, // 7: Tier 3 Recessed comparison
            0.68, // 8: Tier 3 Flat Arc comparison
            0.68, // 9: Tier 3 Ring Dot comparison
            0.55, // 10: Tier 2 Styled knob
            0.72, // 11: Tier 1 Local Theme knob
            0.68, // 12: Tier 3 Line Dial comparison (Verdigris)
        ];
        let fader_defaults = [
            0.0,  // 0: Unipolar 0%
            0.35, // 1: Unipolar 35% (Attack)
            0.68, // 2: Unipolar 68% (Decay)
            1.0,  // 3: Unipolar 100% (Level)
            0.25, // 4: Bipolar -50% (Pan)
            0.50, // 5: Bipolar 0 st (Pitch)
            0.80, // 6: Bipolar +60% (Tune)
            0.72, // 7: Tier 1 Local Theme fader
            0.55, // 8: Tier 2 Styled fader
            0.65, // 9: Tier 3 Recessed painter fader
            0.65, // 10: Tier 3 Ring painter fader
        ];
        Self {
            skin_index: 0,
            tokens: SKINS[0].skin.tokens,
            section: Section::All,
            buttons: [
                false, true, false, true, false, true, false, true, false, true, false, true,
                false, true,
            ],
            switches: [false, true, false, true, true, true, true, true],
            knobs: knob_defaults,
            knob_defaults,
            knob_drag_origin: knob_defaults,
            faders: fader_defaults,
            fader_defaults,
            fader_drag_origin: fader_defaults,
            last_event: "Ready — interact with any control or switch skins above".into(),
            interaction_count: 0,
        }
    }
}

impl DemoState {
    pub fn skin_preset(&self) -> &'static SkinPreset {
        &SKINS[self.skin_index % SKINS.len()]
    }

    pub fn are_tokens_modified(&self) -> bool {
        self.tokens != self.skin_preset().skin.tokens
    }

    /// Effective skin combining the active Skin's Tier 2/3 styles and painters
    /// with the live (possibly overridden) Tier 1 `tokens`.
    pub fn skin(&self) -> Skin {
        Skin {
            tokens: self.tokens,
            ..self.skin_preset().skin
        }
    }

    pub fn apply(&mut self, message: &Message) {
        match *message {
            Message::SelectSkin(index) => {
                if index < SKINS.len() {
                    self.skin_index = index;
                    self.tokens = SKINS[index].skin.tokens;
                    self.interaction_count += 1;
                    self.last_event = format!("Skin -> {}", SKINS[index].name);
                }
            }
            Message::SetFontFamily(family) => {
                self.tokens.typography.font.family = family;
                self.interaction_count += 1;
                self.last_event = format!("Font family -> {}", font_family_label(family));
            }
            Message::SetFontWeight(weight) => {
                self.tokens.typography.font.weight = weight;
                self.interaction_count += 1;
                self.last_event = format!("Font weight -> {}", font_weight_label(weight));
            }
            Message::SetFontStyle(style) => {
                self.tokens.typography.font.style = style;
                self.interaction_count += 1;
                self.last_event = format!("Font style -> {}", font_style_label(style));
            }
            Message::NudgeToken(field, delta) => {
                let next = field.nudge(&mut self.tokens, delta);
                self.interaction_count += 1;
                self.last_event =
                    format!("Token {} -> {}", field.label(), field.format_value(next));
            }
            Message::SetPaletteColor(slot, color) => {
                slot.set(&mut self.tokens, color);
                self.interaction_count += 1;
                self.last_event = format!("Palette.{} -> {}", slot.label(), format_color(color));
            }
            Message::ResetTokens => {
                self.tokens = self.skin_preset().skin.tokens;
                self.interaction_count += 1;
                self.last_event = format!("Reset tokens -> {}", self.skin_preset().name);
            }
            Message::SelectSection(section) => {
                self.section = section;
                self.interaction_count += 1;
                self.last_event = format!("Section -> {}", section.label());
            }
            Message::ToggleButton(index, label) => {
                if let Some(slot) = self.buttons.get_mut(index) {
                    *slot = !*slot;
                    self.interaction_count += 1;
                    self.last_event = format!(
                        "Button \"{label}\" -> {}",
                        if *slot { "active" } else { "idle" }
                    );
                }
            }
            Message::ToggleSwitch(index, label, next) => {
                if let Some(slot) = self.switches.get_mut(index) {
                    *slot = next;
                    self.interaction_count += 1;
                    self.last_event = format!(
                        "Switch \"{label}\" -> {}",
                        if next { "on" } else { "off" }
                    );
                }
            }
            Message::KnobGesture(index, label, gesture) => {
                if index >= self.knobs.len() {
                    return;
                }
                self.interaction_count += 1;
                match gesture {
                    Gesture::Started => {
                        self.knob_drag_origin[index] = self.knobs[index];
                        self.last_event =
                            format!("Knob \"{label}\" Started ({:.2})", self.knobs[index]);
                    }
                    Gesture::Changed(val) => {
                        let clamped = val.clamp(0.0, 1.0);
                        self.knobs[index] = clamped;
                        self.last_event = format!("Knob \"{label}\" Changed ({clamped:.3})");
                    }
                    Gesture::Ended => {
                        self.last_event =
                            format!("Knob \"{label}\" Ended ({:.3})", self.knobs[index]);
                    }
                    Gesture::Reset => {
                        let def = self.knob_defaults[index];
                        self.knobs[index] = def;
                        self.last_event = format!("Knob \"{label}\" Reset -> {def:.2}");
                    }
                    Gesture::Cancelled => {
                        let orig = self.knob_drag_origin[index];
                        self.knobs[index] = orig;
                        self.last_event = format!("Knob \"{label}\" Cancelled -> {orig:.2}");
                    }
                }
            }
            Message::FaderGesture(index, label, gesture) => {
                if index >= self.faders.len() {
                    return;
                }
                self.interaction_count += 1;
                match gesture {
                    Gesture::Started => {
                        self.fader_drag_origin[index] = self.faders[index];
                        self.last_event =
                            format!("Fader \"{label}\" Started ({:.2})", self.faders[index]);
                    }
                    Gesture::Changed(val) => {
                        let clamped = val.clamp(0.0, 1.0);
                        self.faders[index] = clamped;
                        self.last_event = format!("Fader \"{label}\" Changed ({clamped:.3})");
                    }
                    Gesture::Ended => {
                        self.last_event =
                            format!("Fader \"{label}\" Ended ({:.3})", self.faders[index]);
                    }
                    Gesture::Reset => {
                        let def = self.fader_defaults[index];
                        self.faders[index] = def;
                        self.last_event = format!("Fader \"{label}\" Reset -> {def:.2}");
                    }
                    Gesture::Cancelled => {
                        let orig = self.fader_drag_origin[index];
                        self.faders[index] = orig;
                        self.last_event = format!("Fader \"{label}\" Cancelled -> {orig:.2}");
                    }
                }
            }
            Message::ResetAll => {
                let skin_index = self.skin_index;
                let tokens = SKINS[skin_index % SKINS.len()].skin.tokens;
                let section = self.section;
                *self = Self {
                    skin_index,
                    tokens,
                    section,
                    last_event: "Reset all interactive controls and tokens to defaults".into(),
                    interaction_count: self.interaction_count + 1,
                    ..Self::default()
                };
            }
            Message::WindowAttached(_) | Message::Resized | Message::Poll => {}
        }
    }
}

#[derive(Clone, Debug)]
pub enum Message {
    SelectSkin(usize),
    SetFontFamily(Family),
    SetFontWeight(Weight),
    SetFontStyle(FontStyle),
    NudgeToken(TokenField, f32),
    SetPaletteColor(PaletteSlot, Color),
    ResetTokens,
    SelectSection(Section),
    ToggleButton(usize, &'static str),
    ToggleSwitch(usize, &'static str, bool),
    KnobGesture(usize, &'static str, Gesture),
    FaderGesture(usize, &'static str, Gesture),
    ResetAll,
    WindowAttached(usize),
    Resized,
    Poll,
}

pub struct Screen {
    state: DemoState,
    ctx: IcedNiceContext,
    wake_key: Cell<usize>,
}

impl Screen {
    fn boot(
        _persistent: PersistentState<()>,
        ctx: IcedNiceContext,
        _repaint: Repaint,
    ) -> (Self, Task<Message>) {
        ctx.sync_window_size();
        let screen = Self {
            state: DemoState::default(),
            ctx,
            wake_key: Cell::new(0),
        };
        let task = iced::window::run(iced::window::Id::unique(), attach_wake)
            .map(Message::WindowAttached);
        (screen, task)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::WindowAttached(key) => self.wake_key.set(key),
            Message::Resized => self.ctx.sync_window_size(),
            Message::Poll => {}
            other => self.state.apply(&other),
        }
        Task::none()
    }

    fn subscription(_state: &Self) -> Subscription<Message> {
        Subscription::batch([
            iced::poll_events().map(|()| Message::Poll),
            iced::window_resized().map(|()| Message::Resized),
        ])
    }

    fn window_style(state: &Self, _theme: &iced::Theme) -> iced::theme::Style {
        state.state.skin().window_style()
    }

    fn view(&self) -> El<'_> {
        render_storybook(&self.state)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        shutdown_wake(self.wake_key.get());
    }
}

pub fn open(
    state: Arc<EditorState>,
    repaint: Repaint,
    title: &str,
    resize: ResizeHint,
) -> Option<PluginEditor> {
    open_editor(
        state,
        (),
        repaint,
        title,
        resize,
        Screen::boot,
        Screen::update,
        Screen::view,
        Screen::subscription,
        Screen::window_style,
    )
}

/// Renders the complete Storybook view for `state`. Exposed as a pure function
/// so tests can construct and verify the element tree directly.
pub fn render_storybook(state: &DemoState) -> El<'_> {
    let preset = state.skin_preset();
    let skin = state.skin();
    let tokens = skin.tokens;

    let header = render_header(state, preset, skin);

    let mut sections: Vec<El<'_>> = Vec::new();
    if state.section.shows(Section::Tokens) {
        sections.push(render_tokens_section(state, skin));
    }
    if state.section.shows(Section::Buttons) {
        sections.push(render_buttons_section(state, skin));
    }
    if state.section.shows(Section::Switches) {
        sections.push(render_switches_section(state, skin));
    }
    if state.section.shows(Section::Knobs) {
        sections.push(render_knobs_section(state, skin));
        sections.push(render_large_knob_section(state, skin));
    }
    if state.section.shows(Section::Faders) {
        sections.push(render_faders_section(state, skin));
    }
    if state.section.shows(Section::Panels) {
        sections.push(render_panels_section(skin));
    }
    if state.section.shows(Section::Tiers) {
        sections.push(render_tiers_section(state, skin));
    }

    let body = scrollable(
        column(sections)
            .spacing(tokens.space.gap.max(6.0))
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill);

    container(
        column![header, body]
            .spacing(tokens.space.gap.max(6.0))
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .padding(Padding::new(tokens.space.page.max(8.0)))
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn render_header<'a>(state: &'a DemoState, preset: &'static SkinPreset, skin: Skin) -> El<'a> {
    let tokens = skin.tokens;
    let font = tokens.typography.font;
    let subtitle = if state.are_tokens_modified() {
        format!("{} — {} (tokens overridden)", preset.name, preset.subtitle)
    } else {
        format!("{} — {}", preset.name, preset.subtitle)
    };

    let title_block = column![
        text("UI KIT STORYBOOK")
            .font(font)
            .size(tokens.typography.heading_size)
            .color(tokens.palette.text),
        text(subtitle)
            .font(font)
            .size(11.5)
            .color(tokens.palette.muted),
    ]
    .spacing(2.0);

    let reset_btn = skin.button(
        ButtonContent::IconText(icons::reset(), "Reset".into()),
        ButtonShape::Rect,
        ButtonSize::Small,
        false,
        Message::ResetAll,
    );

    let top_row = row![
        title_block,
        space::horizontal(),
        text(format!(
            "ui::kit::skins · {} · {}",
            preset.id,
            font_family_label(font.family)
        ))
        .font(tokens.typography.mono_font)
        .size(11.0)
        .color(tokens.palette.muted),
        space::horizontal().width(10.0),
        reset_btn,
    ]
    .align_y(Vertical::Center)
    .width(Length::Fill);

    let skin_buttons = row(SKINS.iter().enumerate().map(|(i, s)| {
        skin.button(
            ButtonContent::Text(s.name.into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            state.skin_index == i,
            Message::SelectSkin(i),
        )
        .into()
    }))
    .spacing(6.0)
    .align_y(Vertical::Center);

    let section_buttons = row(Section::ALL.iter().copied().map(|sec| {
        skin.button(
            ButtonContent::Text(sec.label().into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            state.section == sec,
            Message::SelectSection(sec),
        )
        .into()
    }))
    .spacing(6.0)
    .align_y(Vertical::Center);

    let skin_row = row![
        text("SKIN").font(font).size(10.5).color(tokens.palette.muted),
        skin_buttons,
    ]
    .spacing(8.0)
    .align_y(Vertical::Center);

    let section_row = row![
        text("VIEW").font(font).size(10.5).color(tokens.palette.muted),
        section_buttons,
    ]
    .spacing(8.0)
    .align_y(Vertical::Center);

    let controls_row = row![skin_row, space::horizontal(), section_row]
        .spacing(12.0)
        .align_y(Vertical::Center)
        .width(Length::Fill);

    let status_row = row![
        text("LAST EVENT:")
            .font(font)
            .size(10.5)
            .color(tokens.palette.muted),
        text(state.last_event.as_str())
            .font(font)
            .size(11.5)
            .color(tokens.palette.accent),
        space::horizontal(),
        text(format!("Interactions: {}", state.interaction_count))
            .font(tokens.typography.mono_font)
            .size(11.0)
            .color(tokens.palette.muted),
    ]
    .spacing(6.0)
    .align_y(Vertical::Center)
    .width(Length::Fill);

    skin.panel(column![top_row, controls_row, status_row].spacing(8.0))
        .into()
}

fn render_buttons_section<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let theme = skin.tokens;

    let round_regular = column![
        section_sublabel("Round · Regular", &theme),
        row![
            labeled_item(
                skin.button(
                    ButtonContent::Icon(icons::play()),
                    ButtonShape::Round,
                    ButtonSize::Regular,
                    state.buttons[0],
                    Message::ToggleButton(0, "Round Reg Play"),
                ),
                "Icon (Play)",
                &theme,
            ),
            labeled_item(
                skin.button(
                    ButtonContent::Icon(icons::power()),
                    ButtonShape::Round,
                    ButtonSize::Regular,
                    state.buttons[1],
                    Message::ToggleButton(1, "Round Reg Power"),
                ),
                "Icon (Active)",
                &theme,
            ),
            labeled_item(
                skin.button(
                    ButtonContent::Text("M".into()),
                    ButtonShape::Round,
                    ButtonSize::Regular,
                    state.buttons[2],
                    Message::ToggleButton(2, "Round Reg M"),
                ),
                "Text (Idle)",
                &theme,
            ),
            labeled_item(
                skin.button(
                    ButtonContent::Text("S".into()),
                    ButtonShape::Round,
                    ButtonSize::Regular,
                    state.buttons[3],
                    Message::ToggleButton(3, "Round Reg S"),
                ),
                "Text (Active)",
                &theme,
            ),
        ]
        .spacing(14.0)
        .align_y(Vertical::Center),
    ]
    .spacing(8.0);

    let round_small = column![
        section_sublabel("Round · Small", &theme),
        row![
            labeled_item(
                skin.button(
                    ButtonContent::Icon(icons::lock()),
                    ButtonShape::Round,
                    ButtonSize::Small,
                    state.buttons[4],
                    Message::ToggleButton(4, "Round Small Lock"),
                ),
                "Icon (Idle)",
                &theme,
            ),
            labeled_item(
                skin.button(
                    ButtonContent::Icon(icons::plus()),
                    ButtonShape::Round,
                    ButtonSize::Small,
                    state.buttons[5],
                    Message::ToggleButton(5, "Round Small Plus"),
                ),
                "Icon (Active)",
                &theme,
            ),
            labeled_item(
                skin.button(
                    ButtonContent::Text("A".into()),
                    ButtonShape::Round,
                    ButtonSize::Small,
                    state.buttons[6],
                    Message::ToggleButton(6, "Round Small A"),
                ),
                "Text (Idle)",
                &theme,
            ),
            labeled_item(
                skin.button(
                    ButtonContent::Text("B".into()),
                    ButtonShape::Round,
                    ButtonSize::Small,
                    state.buttons[7],
                    Message::ToggleButton(7, "Round Small B"),
                ),
                "Text (Active)",
                &theme,
            ),
        ]
        .spacing(14.0)
        .align_y(Vertical::Center),
    ]
    .spacing(8.0);

    let rect_regular = column![
        section_sublabel("Rect · Regular", &theme),
        row![
            skin.button(
                ButtonContent::Text("BYPASS".into()),
                ButtonShape::Rect,
                ButtonSize::Regular,
                state.buttons[8],
                Message::ToggleButton(8, "Rect Reg Bypass"),
            ),
            skin.button(
                ButtonContent::Text("SYNC".into()),
                ButtonShape::Rect,
                ButtonSize::Regular,
                state.buttons[9],
                Message::ToggleButton(9, "Rect Reg Sync"),
            ),
            skin.button(
                ButtonContent::Icon(icons::stop()),
                ButtonShape::Rect,
                ButtonSize::Regular,
                state.buttons[10],
                Message::ToggleButton(10, "Rect Reg Stop"),
            ),
            skin.button(
                ButtonContent::IconText(icons::play(), "AUDITION".into()),
                ButtonShape::Rect,
                ButtonSize::Regular,
                state.buttons[11],
                Message::ToggleButton(11, "Rect Reg Audition"),
            ),
        ]
        .spacing(10.0)
        .align_y(Vertical::Center),
    ]
    .spacing(8.0);

    let rect_small = column![
        section_sublabel("Rect · Small", &theme),
        row![
            skin.button(
                ButtonContent::Text("MUTE".into()),
                ButtonShape::Rect,
                ButtonSize::Small,
                state.buttons[12],
                Message::ToggleButton(12, "Rect Small Mute"),
            ),
            skin.button(
                ButtonContent::IconText(icons::lock(), "LOCK".into()),
                ButtonShape::Rect,
                ButtonSize::Small,
                state.buttons[13],
                Message::ToggleButton(13, "Rect Small Lock"),
            ),
            skin.button(
                ButtonContent::Icon(icons::power()),
                ButtonShape::Rect,
                ButtonSize::Small,
                state.buttons[1],
                Message::ToggleButton(1, "Rect Small Power"),
            ),
        ]
        .spacing(10.0)
        .align_y(Vertical::Center),
    ]
    .spacing(8.0);

    let content = column![
        section_header(
            "BUTTONS",
            "All shapes (Round, Rect) × sizes (Regular, Small) × content (Text, Icon, IconText). Click any button to toggle Active.",
            &theme,
        ),
        cull(row![round_regular, space::horizontal().width(28.0), round_small].align_y(Vertical::Top)),
        cull(row![rect_regular, space::horizontal().width(28.0), rect_small].align_y(Vertical::Top)),
    ]
    .spacing(14.0);

    skin.panel(content).into()
}

fn render_knobs_section<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let theme = skin.tokens;

    let small_row = cull(
        column![
            section_sublabel("KnobSize::Small · Default & Disabled", &theme),
            row![
                skin.knob(
                    state.knobs[0],
                    format!("{:.0}%", state.knobs[0] * 100.0),
                    "ZERO",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(0, "Zero", g),
                ),
                skin.knob(
                    state.knobs[1],
                    format!("{:.0} Hz", 40.0 + state.knobs[1] * 12_000.0),
                    "CUTOFF",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(1, "Cutoff", g),
                ),
                skin.knob(
                    state.knobs[2],
                    format!("{:+.1} dB", (state.knobs[2] - 0.5) * 24.0),
                    "GAIN",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(2, "Gain", g),
                ),
                skin.knob(
                    state.knobs[3],
                    format!("{:+.0} st", (state.knobs[3] - 0.5) * 24.0),
                    "PITCH",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(3, "Pitch", g),
                ),
                skin.knob(
                    state.knobs[4],
                    format!("{:.0} ms", 5.0 + state.knobs[4] * 495.0),
                    "DECAY",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(4, "Decay", g),
                ),
                skin.knob_variant(
                    0.0,
                    "OFF",
                    "DIS 0%",
                    KnobSize::Small,
                    Track::Ticks,
                    KnobVariant::Disabled,
                    |g| Message::KnobGesture(0, "Disabled 0%", g),
                ),
                skin.knob_variant(
                    0.65,
                    "65%",
                    "DIS 65%",
                    KnobSize::Small,
                    Track::Ticks,
                    KnobVariant::Disabled,
                    |g| Message::KnobGesture(0, "Disabled 65%", g),
                ),
            ]
            .spacing(12.0)
            .align_y(Vertical::Bottom),
        ]
        .spacing(8.0),
    );

    let medium_row = cull(
        column![
            section_sublabel("KnobSize::Medium · Default & Disabled", &theme),
            row![
                skin.knob(
                    state.knobs[5],
                    format!("{:.0}%", state.knobs[5] * 100.0),
                    "MACRO",
                    KnobSize::Medium,
                    Track::Ticks,
                    |g| Message::KnobGesture(5, "Macro (Medium)", g),
                ),
                skin.knob_variant(
                    0.42,
                    "42%",
                    "LOCKED",
                    KnobSize::Medium,
                    Track::Ticks,
                    KnobVariant::Disabled,
                    |g| Message::KnobGesture(5, "Locked (Medium)", g),
                ),
            ]
            .spacing(24.0)
            .align_y(Vertical::Bottom),
        ]
        .spacing(8.0),
    );

    let content = column![
        section_header(
            "KNOBS — SMALL & MEDIUM",
            "Drag up/down · Shift = fine · Double-click / Cmd-click = reset · Esc = cancel drag",
            &theme,
        ),
        small_row,
        medium_row,
    ]
    .spacing(16.0);

    skin.panel(content).into()
}

fn render_large_knob_section<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let theme = skin.tokens;

    let content = column![
        section_header(
            "KNOB — LARGE",
            "150 px hole (half-scale Figma dial) — culled off-screen when scrolled away.",
            &theme,
        ),
        cull(skin.knob(
            state.knobs[6],
            format!("{:.1}%", state.knobs[6] * 100.0),
            "MASTER",
            KnobSize::Large,
            Track::Ticks,
            |g| Message::KnobGesture(6, "Master (Large)", g),
        )),
    ]
    .spacing(12.0);

    skin.panel(content).into()
}

fn render_switches_section<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let theme = skin.tokens;

    let basic_row = cull(
        column![
            section_sublabel("States · Bare, Flanking Labels, Caption & Disabled", &theme),
            row![
                skin.switch(state.switches[0], |v| {
                    Message::ToggleSwitch(0, "Bare Off", v)
                })
                .caption("BARE"),
                skin.switch(state.switches[1], |v| {
                    Message::ToggleSwitch(1, "Bare On", v)
                })
                .caption("ACTIVE"),
                skin.switch(state.switches[2], |v| {
                    Message::ToggleSwitch(2, "Voice Mode", v)
                })
                .labels("Mono", "Poly")
                .caption("VOICES"),
                skin.switch(state.switches[3], |v| {
                    Message::ToggleSwitch(3, "Clock Sync", v)
                })
                .labels("Int", "Host")
                .caption("CLOCK"),
                skin.switch(false, |v| Message::ToggleSwitch(0, "Disabled Off", v))
                    .labels("Off", "On")
                    .caption("DIS OFF")
                    .disabled(true),
                skin.switch(true, |v| Message::ToggleSwitch(1, "Disabled On", v))
                    .labels("Off", "On")
                    .caption("DIS ON")
                    .disabled(true),
            ]
            .spacing(20.0)
            .align_y(Vertical::Bottom),
        ]
        .spacing(8.0),
    );

    let custom_tokens = Tokens {
        palette: Palette {
            accent: Color::from_rgba8(168, 112, 255, 1.0),
            ..theme.palette
        },
        ..theme
    };

    let tiers_row = cull(
        column![
            section_sublabel("3-Tier Customization · Tokens, Style & Painters", &theme),
            row![
                custom_tokens
                    .switch(state.switches[4], |v| {
                        Message::ToggleSwitch(4, "Tier 1 Tokens", v)
                    })
                    .labels("A", "B")
                    .caption("TIER 1 TOKENS"),
                skin.switch(state.switches[5], |v| {
                    Message::ToggleSwitch(5, "Tier 2 Style", v)
                })
                .labels("Dry", "Wet")
                .caption("TIER 2 STYLE")
                .style(|tokens, status| {
                    let base = switch::default_style(tokens, status);
                    switch::Style {
                        track_on: Color::from_rgba8(42, 168, 130, 1.0),
                        indicator: Color::from_rgba8(94, 240, 196, 1.0),
                        border: Color::from_rgba8(68, 212, 168, 1.0),
                        ..base
                    }
                }),
                skin.switch(state.switches[6], |v| {
                    Message::ToggleSwitch(6, "Tier 3 Recessed", v)
                })
                .labels("Off", "On")
                .caption("RECESSED")
                .painter(recessed_switch_painter),
                skin.switch(state.switches[7], |v| {
                    Message::ToggleSwitch(7, "Tier 3 Flat", v)
                })
                .labels("Off", "On")
                .caption("FLAT")
                .painter(flat_switch_painter),
            ]
            .spacing(20.0)
            .align_y(Vertical::Bottom),
        ]
        .spacing(8.0),
    );

    let content = column![
        section_header(
            "SWITCHES (BINARY TOGGLES)",
            "Pill switches with optional flanking labels, captions, disabled state, and 3-tier painters · Click track to toggle or click a label to select",
            &theme,
        ),
        basic_row,
        tiers_row,
    ]
    .spacing(16.0);

    skin.panel(content).into()
}

fn render_faders_section<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let theme = skin.tokens;

    let unipolar_row = cull(
        column![
            section_sublabel("Unipolar · Default & Disabled", &theme),
            row![
                skin.fader(
                    state.faders[0],
                    format!("{:.0}%", state.faders[0] * 100.0),
                    "ZERO",
                    96.0,
                    |g| Message::FaderGesture(0, "Zero", g),
                ),
                skin.fader(
                    state.faders[1],
                    format!("{:.0} ms", 1.0 + state.faders[1] * 249.0),
                    "ATTACK",
                    96.0,
                    |g| Message::FaderGesture(1, "Attack", g),
                ),
                skin.fader(
                    state.faders[2],
                    format!("{:.0} ms", 5.0 + state.faders[2] * 495.0),
                    "DECAY",
                    96.0,
                    |g| Message::FaderGesture(2, "Decay", g),
                ),
                skin.fader(
                    state.faders[3],
                    format!("{:.1} dB", -24.0 + state.faders[3] * 24.0),
                    "LEVEL",
                    96.0,
                    |g| Message::FaderGesture(3, "Level", g),
                ),
                skin.fader(0.30, "30%", "DIS 30%", 96.0, |g| {
                    Message::FaderGesture(0, "Disabled Unipolar", g)
                })
                .disabled(true),
            ]
            .spacing(12.0)
            .align_y(Vertical::Bottom),
        ]
        .spacing(8.0),
    );

    let bipolar_row = cull(
        column![
            section_sublabel("Bipolar · Disabled · Compact Height", &theme),
            row![
                skin.fader(
                    state.faders[4],
                    format!("{:+.0}%", (state.faders[4] - 0.5) * 200.0),
                    "PAN",
                    96.0,
                    |g| Message::FaderGesture(4, "Pan", g),
                )
                .bipolar(true),
                skin.fader(
                    state.faders[5],
                    format!("{:+.0} st", (state.faders[5] - 0.5) * 24.0),
                    "PITCH",
                    96.0,
                    |g| Message::FaderGesture(5, "Pitch", g),
                )
                .bipolar(true),
                skin.fader(
                    state.faders[6],
                    format!("{:+.0} ct", (state.faders[6] - 0.5) * 100.0),
                    "TUNE",
                    96.0,
                    |g| Message::FaderGesture(6, "Tune", g),
                )
                .bipolar(true),
                skin.fader(0.50, "0%", "DIS BIP", 96.0, |g| {
                    Message::FaderGesture(5, "Disabled Bipolar", g)
                })
                .bipolar(true)
                .disabled(true),
                skin.fader(
                    state.faders[2],
                    format!("{:.0}%", state.faders[2] * 100.0),
                    "COMPACT",
                    64.0,
                    |g| Message::FaderGesture(2, "Compact", g),
                ),
            ]
            .spacing(12.0)
            .align_y(Vertical::Bottom),
        ]
        .spacing(8.0),
    );

    let content = column![
        section_header(
            "FADERS (VERTICAL SLIDERS)",
            "Unipolar, bipolar, disabled, and custom heights · Drag up/down · Shift = fine · Double-click / Cmd-click = reset · Esc = cancel",
            &theme,
        ),
        unipolar_row,
        bipolar_row,
    ]
    .spacing(16.0);

    skin.panel(content).into()
}

fn render_panels_section<'a>(skin: Skin) -> El<'a> {
    let theme = skin.tokens;
    let font = theme.typography.font;
    let body = theme.typography.body_size;

    let bento_row = row![
        skin.panel_sized(
            column![
                text("Default Skin Panel")
                    .font(font)
                    .size(body)
                    .color(theme.palette.text),
                text(format!(
                    "radius {:.1} · stroke {:.1} · fade {:.2}",
                    (skin.panel_style)(&theme).radius,
                    (skin.panel_style)(&theme).stroke_width,
                    (skin.panel_style)(&theme).stroke_fade,
                ))
                .font(theme.typography.mono_font)
                .size(11.0)
                .color(theme.palette.muted),
            ]
            .spacing(4.0),
            Length::FillPortion(2),
            Length::Fixed(78.0),
        ),
        skin.panel_sized(
            column![
                text("Borderless (Tier 2)")
                    .font(font)
                    .size(body)
                    .color(theme.palette.text),
                text("stroke_width = 0.0")
                    .font(theme.typography.mono_font)
                    .size(11.0)
                    .color(theme.palette.muted),
            ]
            .spacing(4.0),
            Length::FillPortion(1),
            Length::Fixed(78.0),
        )
        .style(|t| panel::Style {
            stroke_width: 0.0,
            ..panel::default_style(t)
        }),
        skin.panel_sized(
            column![
                text("Accent Stroke (Tier 2)")
                    .font(font)
                    .size(body)
                    .color(theme.palette.text),
                text("stroke_width = 2.0 · accent")
                    .font(theme.typography.mono_font)
                    .size(11.0)
                    .color(theme.palette.muted),
            ]
            .spacing(4.0),
            Length::FillPortion(1),
            Length::Fixed(78.0),
        )
        .style(|t| panel::Style {
            stroke_color: t.palette.accent,
            stroke_width: 2.0,
            stroke_fade: 0.55,
            ..panel::default_style(t)
        }),
    ]
    .spacing(theme.space.gap.max(6.0))
    .width(Length::Fill);

    let shape_row = row![
        skin.panel_sized(
            column![
                text("Sharp Corners")
                    .font(font)
                    .size(body)
                    .color(theme.palette.text),
                text("radius = 0.0")
                    .font(theme.typography.mono_font)
                    .size(11.0)
                    .color(theme.palette.muted),
            ]
            .spacing(4.0),
            Length::FillPortion(1),
            Length::Fixed(68.0),
        )
        .style(|t| panel::Style {
            radius: 0.0,
            ..panel::default_style(t)
        }),
        skin.panel_sized(
            column![
                text("Rounded Card")
                    .font(font)
                    .size(body)
                    .color(theme.palette.text),
                text("radius = 14.0")
                    .font(theme.typography.mono_font)
                    .size(11.0)
                    .color(theme.palette.muted),
            ]
            .spacing(4.0),
            Length::FillPortion(1),
            Length::Fixed(68.0),
        )
        .style(|t| panel::Style {
            radius: 14.0,
            ..panel::default_style(t)
        }),
        skin.panel_sized(
            column![
                text("Full-Height Stroke")
                    .font(font)
                    .size(body)
                    .color(theme.palette.text),
                text("stroke_fade = 1.0")
                    .font(theme.typography.mono_font)
                    .size(11.0)
                    .color(theme.palette.muted),
            ]
            .spacing(4.0),
            Length::FillPortion(1),
            Length::Fixed(68.0),
        )
        .style(|t| panel::Style {
            stroke_fade: 1.0,
            ..panel::default_style(t)
        }),
    ]
    .spacing(theme.space.gap.max(6.0))
    .width(Length::Fill);

    let header = container(section_header(
        "PANELS",
        "Rendered directly on the window canvas so borders, radii, and borderless cards stand out cleanly.",
        &theme,
    ))
    .padding(Padding::from([4.0, theme.space.panel]));

    column![header, bento_row, shape_row]
        .spacing(theme.space.gap.max(6.0))
        .width(Length::Fill)
        .into()
}

fn render_tiers_section<'a>(state: &'a DemoState, skin: Skin) -> El<'a> {
    let theme = skin.tokens;

    // Tier 1 local Tokens override (independent of active skin).
    const VIOLET_TOKENS: Tokens = Tokens {
        palette: Palette {
            accent: Color::from_rgba8(168, 112, 255, 1.0),
            ..Tokens::DEFAULT.palette
        },
        radii: Radii { panel: 10.0 },
        ..Tokens::DEFAULT
    };

    let tier1_card = VIOLET_TOKENS.panel_sized(
        column![
            text("Tier 1 · Local Tokens")
                .font(VIOLET_TOKENS.typography.font)
                .size(VIOLET_TOKENS.typography.body_size)
                .color(VIOLET_TOKENS.palette.text),
            text("Struct-update Palette + Radii")
                .font(VIOLET_TOKENS.typography.font)
                .size(11.0)
                .color(VIOLET_TOKENS.palette.muted),
            row![
                VIOLET_TOKENS.knob(
                    state.knobs[11],
                    format!("{:.0}%", state.knobs[11] * 100.0),
                    "VIOLET",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(11, "Tier 1 Violet", g),
                ),
                VIOLET_TOKENS.fader(
                    state.faders[7],
                    format!("{:.0}%", state.faders[7] * 100.0),
                    "FADER",
                    72.0,
                    |g| Message::FaderGesture(7, "Tier 1 Violet Fader", g),
                ),
                VIOLET_TOKENS.button(
                    ButtonContent::Text("ACTIVE".into()),
                    ButtonShape::Rect,
                    ButtonSize::Regular,
                    true,
                    Message::ToggleButton(9, "Tier 1 Button"),
                ),
            ]
            .spacing(12.0)
            .align_y(Vertical::Center),
        ]
        .spacing(8.0),
        Length::FillPortion(1),
        Length::Shrink,
    );

    let tier2_card = skin.panel_sized(
        column![
            text("Tier 2 · Per-Widget .style()")
                .size(12.5)
                .color(theme.palette.text),
            text("Override single widget colors")
                .size(11.0)
                .color(theme.palette.muted),
            row![
                skin.knob(
                    state.knobs[10],
                    format!("{:.0}%", state.knobs[10] * 100.0),
                    "CUSTOM",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(10, "Tier 2 Styled", g),
                )
                .style(|t, status| knob::Style {
                    accent: Color::from_rgba8(92, 184, 255, 1.0),
                    mark: Color::from_rgba8(92, 184, 255, 1.0),
                    ..knob::default_style(t, status)
                }),
                skin.fader(
                    state.faders[8],
                    format!("{:.0}%", state.faders[8] * 100.0),
                    "TINTED",
                    72.0,
                    |g| Message::FaderGesture(8, "Tier 2 Styled Fader", g),
                )
                .style(|t, status| fader::Style {
                    active: Color::from_rgba8(92, 184, 255, 1.0),
                    thumb_ring: Color::from_rgba8(92, 184, 255, 1.0),
                    ..fader::default_style(t, status)
                }),
                skin.button(
                    ButtonContent::Text("TINTED".into()),
                    ButtonShape::Rect,
                    ButtonSize::Regular,
                    true,
                    Message::ToggleButton(8, "Tier 2 Button"),
                )
                .style(|t, status| button::Style {
                    active_content: Color::from_rgba8(92, 184, 255, 1.0),
                    edge: Color::from_rgba8(92, 184, 255, 1.0),
                    ..button::default_style(t, status)
                }),
            ]
            .spacing(12.0)
            .align_y(Vertical::Center),
        ]
        .spacing(8.0),
        Length::FillPortion(1),
        Length::Shrink,
    );

    let tier3_card = skin.panel_sized(
        column![
            text("Tier 3 · Swappable .painter()")
                .size(12.5)
                .color(theme.palette.text),
            text("Same drag/reset logic across knob & fader painters")
                .size(11.0)
                .color(theme.palette.muted),
            row![
                skin.knob(
                    state.knobs[7],
                    format!("{:.0}%", state.knobs[7] * 100.0),
                    "RECESSED",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(7, "Painter Recessed", g),
                )
                .painter(recessed_knob_painter),
                skin.knob(
                    state.knobs[8],
                    format!("{:.0}%", state.knobs[8] * 100.0),
                    "FLAT ARC",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(8, "Painter Flat Arc", g),
                )
                .painter(flat_arc_knob_painter),
                skin.knob(
                    state.knobs[9],
                    format!("{:.0}%", state.knobs[9] * 100.0),
                    "RING DOT",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(9, "Painter Ring Dot", g),
                )
                .painter(ring_dot_knob_painter),
                skin.knob(
                    state.knobs[12],
                    format!("{:.0}%", state.knobs[12] * 100.0),
                    "LINE DIAL",
                    KnobSize::Small,
                    Track::Ticks,
                    |g| Message::KnobGesture(12, "Painter Line Dial", g),
                )
                .painter(line_dial_knob_painter),
                skin.fader(
                    state.faders[9],
                    format!("{:.0}%", state.faders[9] * 100.0),
                    "RECESSED",
                    72.0,
                    |g| Message::FaderGesture(9, "Painter Recessed Fader", g),
                )
                .painter(recessed_fader_painter),
                skin.fader(
                    state.faders[10],
                    format!("{:.0}%", state.faders[10] * 100.0),
                    "RING",
                    72.0,
                    |g| Message::FaderGesture(10, "Painter Ring Fader", g),
                )
                .painter(ring_fader_painter),
            ]
            .spacing(12.0)
            .align_y(Vertical::Center),
        ]
        .spacing(8.0),
        Length::FillPortion(2),
        Length::Shrink,
    );

    let header = container(section_header(
        "3-TIER CUSTOMIZATION",
        "Side-by-side comparison of Tier 1 Tokens, Tier 2 per-widget .style(), and Tier 3 KnobPainterFn / FaderPainterFn.",
        &theme,
    ))
    .padding(Padding::from([4.0, theme.space.panel]));

    column![
        header,
        cull(
            row![tier1_card, tier2_card, tier3_card]
                .spacing(theme.space.gap.max(8.0))
                .width(Length::Fill),
        ),
    ]
    .spacing(theme.space.gap.max(6.0))
    .width(Length::Fill)
    .into()
}

pub(crate) fn section_header<'a>(title: &'a str, subtitle: &'a str, tokens: &Tokens) -> El<'a> {
    row![
        text(title)
            .font(tokens.typography.font)
            .size(tokens.typography.body_size)
            .color(tokens.palette.text),
        space::horizontal().width(8.0),
        text(subtitle)
            .font(tokens.typography.font)
            .size(11.0)
            .color(tokens.palette.muted),
    ]
    .align_y(Vertical::Center)
    .width(Length::Fill)
    .into()
}

pub(crate) fn section_sublabel<'a>(label: &'a str, tokens: &Tokens) -> El<'a> {
    text(label)
        .font(tokens.typography.font)
        .size(11.0)
        .color(tokens.palette.muted)
        .into()
}

fn labeled_item<'a>(
    widget: impl Into<El<'a>>,
    label: &'a str,
    tokens: &Tokens,
) -> El<'a> {
    column![
        widget.into(),
        text(label)
            .font(tokens.typography.font)
            .size(10.5)
            .color(tokens.palette.muted),
    ]
    .spacing(4.0)
    .align_x(Horizontal::Center)
    .into()
}

pub fn format_color(color: Color) -> String {
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    if (color.a - 1.0).abs() < 0.005 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X} · {:.0}%", color.a * 100.0)
    }
}

/// Zero-cost viewport culling wrapper: skips `draw()` for any child whose
/// bounds lie completely outside the visible scroll viewport.
pub(crate) fn cull<'a>(content: impl Into<El<'a>>) -> El<'a> {
    Element::new(ViewportCull {
        content: content.into(),
    })
}

struct ViewportCull<'a> {
    content: El<'a>,
}

impl<'a> Widget<Message, iced::Theme, Renderer> for ViewportCull<'a> {
    fn tag(&self) -> ui::nice_plug_iced::iced::advanced::widget::tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> ui::nice_plug_iced::iced::advanced::widget::tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if layout.bounds().intersection(viewport).is_none() {
            return mouse::Interaction::None;
        }
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if layout.bounds().intersection(viewport).is_none() {
            return;
        }
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

pub fn new_state(size: nice_plug::editor::dpi::LogicalSize<f32>) -> Arc<EditorState> {
    shell::new_state(size)
}

pub fn new_repaint() -> Repaint {
    shell::new_repaint()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_storybook_builds_for_every_skin_and_section() {
        for skin_index in 0..SKINS.len() {
            for &section in Section::ALL {
                let state = DemoState {
                    skin_index,
                    section,
                    ..DemoState::default()
                };
                let _el = render_storybook(&state);
            }
        }
    }

    #[test]
    fn interactive_state_transitions_work() {
        let mut state = DemoState::default();

        // Switch skin
        state.apply(&Message::SelectSkin(2));
        assert_eq!(state.skin_index, 2);
        assert_eq!(state.skin_preset().id, "teal-synth");

        // Switch section
        state.apply(&Message::SelectSection(Section::Knobs));
        assert_eq!(state.section, Section::Knobs);
        assert!(state.section.shows(Section::Knobs));
        assert!(!state.section.shows(Section::Buttons));

        // Toggle button
        let before = state.buttons[0];
        state.apply(&Message::ToggleButton(0, "Play"));
        assert_eq!(state.buttons[0], !before);

        // Toggle switch
        assert!(!state.switches[2]);
        state.apply(&Message::ToggleSwitch(2, "Voice Mode", true));
        assert!(state.switches[2]);
        state.apply(&Message::ToggleSwitch(2, "Voice Mode", false));
        assert!(!state.switches[2]);

        // Knob drag + cancel restores origin
        let origin = state.knobs[1];
        state.apply(&Message::KnobGesture(1, "Cutoff", Gesture::Started));
        state.apply(&Message::KnobGesture(1, "Cutoff", Gesture::Changed(0.91)));
        assert!((state.knobs[1] - 0.91).abs() < 1e-6);
        state.apply(&Message::KnobGesture(1, "Cutoff", Gesture::Cancelled));
        assert!((state.knobs[1] - origin).abs() < 1e-6);

        // Knob drag + end + reset restores default
        state.apply(&Message::KnobGesture(1, "Cutoff", Gesture::Started));
        state.apply(&Message::KnobGesture(1, "Cutoff", Gesture::Changed(0.85)));
        state.apply(&Message::KnobGesture(1, "Cutoff", Gesture::Ended));
        assert!((state.knobs[1] - 0.85).abs() < 1e-6);
        state.apply(&Message::KnobGesture(1, "Cutoff", Gesture::Reset));
        assert!((state.knobs[1] - state.knob_defaults[1]).abs() < 1e-6);

        // Fader drag + cancel restores origin
        let fader_origin = state.faders[1];
        state.apply(&Message::FaderGesture(1, "Attack", Gesture::Started));
        state.apply(&Message::FaderGesture(1, "Attack", Gesture::Changed(0.88)));
        assert!((state.faders[1] - 0.88).abs() < 1e-6);
        state.apply(&Message::FaderGesture(1, "Attack", Gesture::Cancelled));
        assert!((state.faders[1] - fader_origin).abs() < 1e-6);

        // Fader drag + end + reset restores default
        state.apply(&Message::FaderGesture(1, "Attack", Gesture::Started));
        state.apply(&Message::FaderGesture(1, "Attack", Gesture::Changed(0.77)));
        state.apply(&Message::FaderGesture(1, "Attack", Gesture::Ended));
        assert!((state.faders[1] - 0.77).abs() < 1e-6);
        state.apply(&Message::FaderGesture(1, "Attack", Gesture::Reset));
        assert!((state.faders[1] - state.fader_defaults[1]).abs() < 1e-6);

        // Verdigris skin preset is selectable
        assert!(SKINS.iter().any(|s| s.id == "verdigris"));

        // ResetAll preserves active skin and section while resetting controls
        state.apply(&Message::KnobGesture(2, "Gain", Gesture::Changed(0.99)));
        state.apply(&Message::FaderGesture(2, "Decay", Gesture::Changed(0.11)));
        state.apply(&Message::ResetAll);
        assert_eq!(state.skin_index, 2);
        assert_eq!(state.section, Section::Knobs);
        assert!((state.knobs[2] - state.knob_defaults[2]).abs() < 1e-6);
        assert!((state.faders[2] - state.fader_defaults[2]).abs() < 1e-6);
    }

    #[test]
    fn format_color_handles_opaque_and_translucent() {
        assert_eq!(format_color(Color::from_rgba8(255, 90, 36, 1.0)), "#FF5A24");
        assert_eq!(
            format_color(Color::from_rgba(0.0, 0.0, 0.0, 0.35)),
            "#000000 · 35%"
        );
    }

    #[test]
    fn token_overrides_font_and_reset_work() {
        let mut state = DemoState::default();
        assert!(!state.are_tokens_modified());

        state.apply(&Message::SelectSkin(1));
        assert_eq!(state.skin_index, 1);
        assert_eq!(state.skin_preset().id, "hardware-light");
        assert_eq!(state.skin().tokens, SKINS[1].skin.tokens);
        assert!(!state.are_tokens_modified());

        // Font family, weight, and style overrides propagate into skin().tokens.
        state.apply(&Message::SetFontFamily(Family::Monospace));
        state.apply(&Message::SetFontWeight(Weight::Bold));
        state.apply(&Message::SetFontStyle(FontStyle::Italic));
        assert!(state.are_tokens_modified());
        assert_eq!(
            state.skin().tokens.typography.font.family,
            Family::Monospace
        );
        assert_eq!(state.skin().tokens.typography.font.weight, Weight::Bold);
        assert_eq!(state.skin().tokens.typography.font.style, FontStyle::Italic);

        // Numeric token nudges clamp cleanly and update live tokens.
        let before_cap = state.tokens.typography.caption_size;
        state.apply(&Message::NudgeToken(TokenField::CaptionSize, 2.0));
        assert!((state.tokens.typography.caption_size - (before_cap + 2.0)).abs() < 1e-4);
        assert!(
            state.tokens.typography.caption_line >= state.tokens.typography.caption_size + 3.0
        );

        state.apply(&Message::NudgeToken(TokenField::PanelRadius, 50.0));
        assert_eq!(state.tokens.radii.panel, TokenField::PanelRadius.range().1);

        // Palette overrides (including `well`) update active colors immediately.
        let custom_accent = Color::from_rgba8(168, 112, 255, 1.0);
        let custom_well = Color::from_rgba8(214, 110, 67, 1.0);
        state.apply(&Message::SetPaletteColor(PaletteSlot::Accent, custom_accent));
        state.apply(&Message::SetPaletteColor(PaletteSlot::Well, custom_well));
        assert_eq!(state.skin().tokens.palette.accent, custom_accent);
        assert_eq!(state.skin().tokens.palette.well, custom_well);

        // Rendering with overridden tokens succeeds across all sections.
        for &section in Section::ALL {
            state.section = section;
            let _el = render_storybook(&state);
        }

        // ResetTokens restores the active Skin's default tokens.
        state.apply(&Message::ResetTokens);
        assert!(!state.are_tokens_modified());
        assert_eq!(state.skin_index, 1);
        assert_eq!(state.tokens, SKINS[1].skin.tokens);
    }
}
