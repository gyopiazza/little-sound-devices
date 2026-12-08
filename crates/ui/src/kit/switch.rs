//! A binary toggle switch with optional flanking off/on state labels and
//! optional bottom caption.
//!
//! Supports all three theming tiers:
//! - Tier 1: [`Switch::tokens`] (app-wide design tokens & [`SwitchMetrics`])
//! - Tier 2: [`Switch::style`] (per-widget color overrides)
//! - Tier 3: [`Switch::painter`] (swappable zero-cost [`SwitchPainterFn`])
//!
//! Geometry is cached in a [`canvas::Cache`] keyed on visual state so idle
//! frames and steady playback do not re-tessellate the control.

use std::cell::Cell;
use std::marker::PhantomData;

use nice_plug_iced::iced::advanced::graphics::text::Paragraph;
use nice_plug_iced::iced::advanced::text::{self, Paragraph as _};
use nice_plug_iced::iced::alignment::{Horizontal, Vertical};
use nice_plug_iced::iced::border::Radius;
use nice_plug_iced::iced::widget::canvas::{self, Cache, Path, Stroke};
use nice_plug_iced::iced::widget::column;
use nice_plug_iced::iced::widget::text::{Alignment, LineHeight, Shaping};
use nice_plug_iced::iced::{
    self, Color, Element, Length, Pixels, Point, Rectangle, Renderer, Size, mouse,
};

use super::caption;
use super::hole::{self, HoleColors};
use super::tokens::{FIGMA_HOLE, SwitchMetrics, Tokens};

/// Interaction status of a [`Switch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Hovered,
    Pressed,
    Disabled,
}

/// Visual style of a [`Switch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub track_off: Color,
    pub track_on: Color,
    pub border: Color,
    pub thumb: Color,
    pub thumb_edge: Color,
    pub indicator: Color,
    pub hole_light: Color,
    pub hole_lip: Color,
    pub shadow: Color,
    pub label_active: Color,
    pub label_inactive: Color,
}

/// Default switch style derived from [`Tokens`] and [`Status`].
pub fn default_style(tokens: &Tokens, status: Status) -> Style {
    match status {
        Status::Disabled => Style {
            track_off: Color {
                a: 0.45,
                ..tokens.palette.knob_hole
            },
            track_on: Color {
                a: 0.35,
                ..tokens.palette.muted
            },
            border: Color {
                a: 0.30,
                ..tokens.palette.muted
            },
            thumb: Color {
                a: 0.55,
                ..tokens.palette.knob_face
            },
            thumb_edge: Color {
                a: 0.35,
                ..tokens.palette.knob_edge
            },
            indicator: Color {
                a: 0.40,
                ..tokens.palette.muted
            },
            hole_light: Color {
                a: 0.40,
                ..tokens.palette.knob_hole_light
            },
            hole_lip: Color {
                a: 0.40,
                ..tokens.palette.knob_hole_lip
            },
            shadow: Color {
                a: 0.40,
                ..tokens.palette.knob_shadow
            },
            label_active: Color {
                a: 0.45,
                ..tokens.palette.muted
            },
            label_inactive: Color {
                a: 0.30,
                ..tokens.palette.muted
            },
        },
        Status::Pressed => Style {
            track_off: tokens.palette.knob_hole,
            track_on: mix_rgb(tokens.palette.knob_hole, tokens.palette.accent, 0.28),
            border: tokens.palette.accent,
            thumb: scale_rgb(tokens.palette.knob_face, 0.88),
            thumb_edge: Color {
                a: 0.5,
                ..tokens.palette.knob_edge
            },
            indicator: tokens.palette.accent,
            hole_light: tokens.palette.knob_hole_light,
            hole_lip: tokens.palette.knob_hole_lip,
            shadow: tokens.palette.knob_shadow,
            label_active: tokens.palette.text,
            label_inactive: tokens.palette.muted,
        },
        Status::Hovered => Style {
            track_off: tokens.palette.knob_hole,
            track_on: mix_rgb(tokens.palette.knob_hole, tokens.palette.accent, 0.34),
            border: lift_rgb(tokens.palette.knob_edge, 0.14),
            thumb: lift_rgb(tokens.palette.knob_face, 0.08),
            thumb_edge: lift_rgb(tokens.palette.knob_edge, 0.14),
            indicator: tokens.palette.accent,
            hole_light: tokens.palette.knob_hole_light,
            hole_lip: tokens.palette.knob_hole_lip,
            shadow: tokens.palette.knob_shadow,
            label_active: lift_rgb(tokens.palette.text, 0.10),
            label_inactive: lift_rgb(tokens.palette.muted, 0.10),
        },
        Status::Idle => Style {
            track_off: tokens.palette.knob_hole,
            track_on: mix_rgb(tokens.palette.knob_hole, tokens.palette.accent, 0.28),
            border: tokens.palette.knob_edge,
            thumb: tokens.palette.knob_face,
            thumb_edge: tokens.palette.knob_edge,
            indicator: tokens.palette.accent,
            hole_light: tokens.palette.knob_hole_light,
            hole_lip: tokens.palette.knob_hole_lip,
            shadow: tokens.palette.knob_shadow,
            label_active: tokens.palette.text,
            label_inactive: tokens.palette.muted,
        },
    }
}

/// Snapshot passed to a Tier 3 [`SwitchPainterFn`].
#[derive(Clone, Copy, Debug)]
pub struct SwitchPaintState {
    pub checked: bool,
    pub status: Status,
    pub metrics: SwitchMetrics,
}

/// Tier 3 swappable switch track & thumb painter function pointer.
/// Zero-cost, `Copy`, `PartialEq`, and compatible with [`canvas::Cache`].
///
/// `track_rect` is the pill track rectangle inside the canvas (already inset
/// by `metrics.shadow_pad` and centered between any flanking labels).
pub type SwitchPainterFn =
    fn(&mut canvas::Frame, Rectangle, SwitchPaintState, &Tokens, Style);

enum StyleFn {
    Default,
    FnPtr(fn(&Tokens, Status) -> Style),
    Custom(Box<dyn Fn(&Tokens, Status) -> Style + 'static>),
}

/// Builds a binary toggle [`Switch`].
pub fn switch<Message, F>(checked: bool, on_toggle: F) -> Switch<Message, F>
where
    Message: 'static,
    F: Fn(bool) -> Message + 'static,
{
    Switch {
        checked,
        off_label: None,
        on_label: None,
        caption: None,
        disabled: false,
        width: Length::Shrink,
        on_toggle,
        tokens: Tokens::DEFAULT,
        style: StyleFn::Default,
        painter: recessed_switch_painter,
        _message: PhantomData,
    }
}

/// Customizable binary toggle switch builder.
pub struct Switch<Message, F> {
    checked: bool,
    off_label: Option<String>,
    on_label: Option<String>,
    caption: Option<String>,
    disabled: bool,
    width: Length,
    on_toggle: F,
    tokens: Tokens,
    style: StyleFn,
    painter: SwitchPainterFn,
    _message: PhantomData<Message>,
}

impl<Message, F> Switch<Message, F>
where
    Message: 'static,
    F: Fn(bool) -> Message + 'static,
{
    pub fn tokens(mut self, tokens: Tokens) -> Self {
        self.tokens = tokens;
        self
    }

    pub fn style(mut self, f: impl Fn(&Tokens, Status) -> Style + 'static) -> Self {
        self.style = StyleFn::Custom(Box::new(f));
        self
    }

    pub(crate) fn style_fn(mut self, f: fn(&Tokens, Status) -> Style) -> Self {
        self.style = StyleFn::FnPtr(f);
        self
    }

    pub fn painter(mut self, painter: SwitchPainterFn) -> Self {
        self.painter = painter;
        self
    }

    /// Sets flanking labels rendered to the left (`off`) and right (`on`) of
    /// the switch track.
    pub fn labels(mut self, off: impl Into<String>, on: impl Into<String>) -> Self {
        self.off_label = Some(off.into());
        self.on_label = Some(on.into());
        self
    }

    /// Sets an optional bottom caption rendered with the kit caption style.
    pub fn caption(mut self, name: impl Into<String>) -> Self {
        self.caption = Some(name.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }
}

impl<Message, F> From<Switch<Message, F>> for Element<'static, Message, iced::Theme, Renderer>
where
    Message: 'static,
    F: Fn(bool) -> Message + 'static,
{
    fn from(sw: Switch<Message, F>) -> Self {
        let tokens = sw.tokens;
        let metrics = tokens.switch;
        let layout = compute_layout(
            sw.off_label.as_deref(),
            sw.on_label.as_deref(),
            metrics,
            &tokens,
        );
        let caption_text = sw.caption;
        let disabled = sw.disabled;
        let width = sw.width;

        let program = SwitchProgram {
            checked: sw.checked,
            off_label: sw.off_label,
            on_label: sw.on_label,
            disabled,
            on_toggle: sw.on_toggle,
            tokens,
            style: sw.style,
            painter: sw.painter,
            layout,
            _message: PhantomData,
        };

        let control = canvas::Canvas::new(program)
            .width(Length::Fixed(layout.total_width))
            .height(Length::Fixed(layout.total_height));

        if let Some(name) = caption_text {
            let label = if disabled {
                caption::label_disabled(name, &tokens)
            } else {
                caption::label(name, &tokens)
            };
            column([control.into(), label])
                .spacing(tokens.typography.caption_gap)
                .align_x(Horizontal::Center)
                .width(width)
                .into()
        } else {
            control.into()
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SwitchLayout {
    off_width: f32,
    on_width: f32,
    track_x: f32,
    track_y: f32,
    track_width: f32,
    track_height: f32,
    total_width: f32,
    total_height: f32,
}

impl SwitchLayout {
    fn track_rect(self) -> Rectangle {
        Rectangle::new(
            Point::new(self.track_x, self.track_y),
            Size::new(self.track_width, self.track_height),
        )
    }
}

fn switch_label_font(tokens: &Tokens, active: bool) -> iced::Font {
    iced::Font {
        weight: if active {
            iced::font::Weight::Semibold
        } else {
            iced::font::Weight::Medium
        },
        ..tokens.typography.font
    }
}

fn measure_label(label: &str, size: f32, font: iced::Font) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let paragraph = Paragraph::with_text(text::Text {
        content: label,
        bounds: Size::INFINITE,
        size: Pixels(size),
        line_height: LineHeight::Relative(1.2),
        font,
        align_x: Alignment::Left,
        align_y: Vertical::Center,
        shaping: Shaping::Basic,
        wrapping: text::Wrapping::None,
    });
    paragraph.min_width().ceil()
}

fn compute_layout(
    off_label: Option<&str>,
    on_label: Option<&str>,
    metrics: SwitchMetrics,
    tokens: &Tokens,
) -> SwitchLayout {
    let bold_font = switch_label_font(tokens, true);
    let off_width = off_label
        .map(|s| measure_label(s, metrics.label_size, bold_font))
        .unwrap_or(0.0);
    let on_width = on_label
        .map(|s| measure_label(s, metrics.label_size, bold_font))
        .unwrap_or(0.0);
    let left_pad = if off_width > 0.0 {
        off_width + metrics.label_gap
    } else {
        0.0
    };
    let right_pad = if on_width > 0.0 {
        metrics.label_gap + on_width
    } else {
        0.0
    };
    let track_box_w = metrics.track_width + metrics.shadow_pad * 2.0;
    let track_box_h = metrics.track_height + metrics.shadow_pad * 2.0;
    let text_h = (metrics.label_size * 1.35).ceil();
    let total_height = track_box_h.max(text_h);
    let track_x = left_pad + metrics.shadow_pad;
    let track_y = (total_height - metrics.track_height) * 0.5;
    let total_width = (left_pad + track_box_w + right_pad).ceil();
    SwitchLayout {
        off_width,
        on_width,
        track_x,
        track_y,
        track_width: metrics.track_width,
        track_height: metrics.track_height,
        total_width,
        total_height,
    }
}

/// Computes the target boolean state when clicking at local x-coordinate `x`.
/// Clicking the off-label selects `false`, clicking the on-label selects `true`,
/// and clicking the track toggles `!checked`.
fn target_for_click(layout: SwitchLayout, checked: bool, local_x: f32) -> Option<bool> {
    if layout.off_width > 0.0 && local_x < layout.track_x {
        return checked.then_some(false);
    }
    if layout.on_width > 0.0 && local_x > layout.track_x + layout.track_width {
        return (!checked).then_some(true);
    }
    Some(!checked)
}

type ColorKey = [u32; 4];

fn color_key(c: Color) -> ColorKey {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StyleKey {
    track_off: ColorKey,
    track_on: ColorKey,
    border: ColorKey,
    thumb: ColorKey,
    thumb_edge: ColorKey,
    indicator: ColorKey,
    hole_light: ColorKey,
    hole_lip: ColorKey,
    shadow: ColorKey,
    label_active: ColorKey,
    label_inactive: ColorKey,
}

fn style_key(s: Style) -> StyleKey {
    StyleKey {
        track_off: color_key(s.track_off),
        track_on: color_key(s.track_on),
        border: color_key(s.border),
        thumb: color_key(s.thumb),
        thumb_edge: color_key(s.thumb_edge),
        indicator: color_key(s.indicator),
        hole_light: color_key(s.hole_light),
        hole_lip: color_key(s.hole_lip),
        shadow: color_key(s.shadow),
        label_active: color_key(s.label_active),
        label_inactive: color_key(s.label_inactive),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintKey {
    checked: bool,
    status: Status,
    width_bits: u32,
    height_bits: u32,
    off_hash: u64,
    on_hash: u64,
    font: iced::Font,
    label_size_bits: u32,
    painter: usize,
    style: StyleKey,
}

#[doc(hidden)]
pub struct State {
    hovered: bool,
    pressed: bool,
    cache: Cache,
    painted: Cell<Option<PaintKey>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            hovered: false,
            pressed: false,
            cache: Cache::new(),
            painted: Cell::new(None),
        }
    }
}

struct SwitchProgram<Message, F> {
    checked: bool,
    off_label: Option<String>,
    on_label: Option<String>,
    disabled: bool,
    on_toggle: F,
    tokens: Tokens,
    style: StyleFn,
    painter: SwitchPainterFn,
    layout: SwitchLayout,
    _message: PhantomData<Message>,
}

impl<Message, F> SwitchProgram<Message, F> {
    fn resolved_style(&self, status: Status) -> Style {
        match &self.style {
            StyleFn::Default => default_style(&self.tokens, status),
            StyleFn::FnPtr(f) => f(&self.tokens, status),
            StyleFn::Custom(f) => f(&self.tokens, status),
        }
    }
}

impl<Message, F> canvas::Program<Message, iced::Theme, Renderer> for SwitchProgram<Message, F>
where
    Message: 'static,
    F: Fn(bool) -> Message + 'static,
{
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if self.disabled {
            if state.hovered || state.pressed {
                state.hovered = false;
                state.pressed = false;
                return Some(canvas::Action::request_redraw());
            }
            return None;
        }
        match event {
            iced::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = cursor.is_over(bounds);
                if state.hovered == hovered {
                    return None;
                }
                state.hovered = hovered;
                Some(canvas::Action::request_redraw())
            }
            iced::Event::Mouse(mouse::Event::CursorLeft) => {
                if !state.hovered && !state.pressed {
                    return None;
                }
                state.hovered = false;
                state.pressed = false;
                Some(canvas::Action::request_redraw())
            }
            iced::Event::Window(iced::window::Event::Focused | iced::window::Event::Unfocused) => {
                if !state.pressed {
                    return None;
                }
                state.pressed = false;
                Some(canvas::Action::request_redraw())
            }
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if !cursor.is_over(bounds) {
                    return None;
                }
                state.hovered = true;
                state.pressed = true;
                Some(canvas::Action::request_redraw().and_capture())
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.pressed =>
            {
                state.pressed = false;
                if let Some(pos) = cursor.position_in(bounds) {
                    state.hovered = true;
                    if let Some(next) = target_for_click(self.layout, self.checked, pos.x) {
                        return Some(
                            canvas::Action::publish((self.on_toggle)(next)).and_capture(),
                        );
                    }
                    Some(canvas::Action::request_redraw().and_capture())
                } else {
                    state.hovered = false;
                    Some(canvas::Action::request_redraw().and_capture())
                }
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &State,
        renderer: &Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let status = if self.disabled {
            Status::Disabled
        } else if state.pressed {
            Status::Pressed
        } else if state.hovered {
            Status::Hovered
        } else {
            Status::Idle
        };
        let style = self.resolved_style(status);
        let metrics = self.tokens.switch;
        let key = PaintKey {
            checked: self.checked,
            status,
            width_bits: bounds.width.to_bits(),
            height_bits: bounds.height.to_bits(),
            off_hash: hash_opt(self.off_label.as_deref()),
            on_hash: hash_opt(self.on_label.as_deref()),
            font: self.tokens.typography.font,
            label_size_bits: metrics.label_size.to_bits(),
            painter: self.painter as usize,
            style: style_key(style),
        };
        if state.painted.get() != Some(key) {
            state.cache.clear();
            state.painted.set(Some(key));
        }

        let geometry = state.cache.draw(renderer, bounds.size(), |frame| {
            let paint_state = SwitchPaintState {
                checked: self.checked,
                status,
                metrics,
            };
            let track_rect = self.layout.track_rect();
            (self.painter)(frame, track_rect, paint_state, &self.tokens, style);

            let mid_y = bounds.height * 0.5;
            if let Some(off) = self.off_label.as_deref() {
                let active = !self.checked;
                frame.fill_text(canvas::Text {
                    content: off.to_owned(),
                    position: Point::new(self.layout.off_width, mid_y),
                    color: if active {
                        style.label_active
                    } else {
                        style.label_inactive
                    },
                    size: Pixels(metrics.label_size),
                    font: switch_label_font(&self.tokens, active),
                    align_x: Alignment::Right,
                    align_y: Vertical::Center,
                    ..canvas::Text::default()
                });
            }
            if let Some(on) = self.on_label.as_deref() {
                let active = self.checked;
                let x = self.layout.track_x + self.layout.track_width + metrics.shadow_pad + metrics.label_gap;
                frame.fill_text(canvas::Text {
                    content: on.to_owned(),
                    position: Point::new(x, mid_y),
                    color: if active {
                        style.label_active
                    } else {
                        style.label_inactive
                    },
                    size: Pixels(metrics.label_size),
                    font: switch_label_font(&self.tokens, active),
                    align_x: Alignment::Left,
                    align_y: Vertical::Center,
                    ..canvas::Text::default()
                });
            }
        });
        vec![geometry]
    }

    fn mouse_interaction(
        &self,
        _state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if !self.disabled && cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

/// Default Tier 3 recessed hardware switch painter: recessed pill well with
/// shadow/lip/catch-light, raised circular thumb, and accent indicator dot when
/// checked.
pub fn recessed_switch_painter(
    frame: &mut canvas::Frame,
    track_rect: Rectangle,
    state: SwitchPaintState,
    _tokens: &Tokens,
    style: Style,
) {
    let radius = track_rect.height * 0.5;
    let scale = track_rect.height / FIGMA_HOLE;
    let track_fill = if state.checked {
        style.track_on
    } else {
        style.track_off
    };

    hole::paint_rounded_rect(
        frame,
        track_rect,
        radius,
        scale,
        HoleColors {
            hole: track_fill,
            hole_light: style.hole_light,
            hole_lip: style.hole_lip,
            shadow: style.shadow,
        },
    );

    let thumb_r = (radius - state.metrics.thumb_pad).max(3.0);
    let thumb_x = if state.checked {
        track_rect.x + track_rect.width - radius
    } else {
        track_rect.x + radius
    };
    let thumb_center = Point::new(thumb_x, track_rect.y + radius);

    frame.fill(&Path::circle(thumb_center, thumb_r), style.thumb);
    frame.stroke(
        &Path::circle(thumb_center, thumb_r - 0.5),
        Stroke::default()
            .with_color(style.thumb_edge)
            .with_width(1.0),
    );

    if state.checked {
        let dot_r = (thumb_r * 0.34).clamp(1.6, 3.0);
        frame.fill(&Path::circle(thumb_center, dot_r), style.indicator);
    }
}

/// Tier 3 crisp flat pill switch painter for flat/architectural skins such as
/// Verdigris and Teal Synth.
pub fn flat_switch_painter(
    frame: &mut canvas::Frame,
    track_rect: Rectangle,
    state: SwitchPaintState,
    _tokens: &Tokens,
    style: Style,
) {
    let radius = track_rect.height * 0.5;
    let track_path = Path::rounded_rectangle(
        track_rect.position(),
        track_rect.size(),
        Radius::new(radius),
    );
    let fill = if state.checked {
        style.track_on
    } else {
        style.track_off
    };
    if fill.a > 0.004 {
        frame.fill(&track_path, fill);
    }
    if state.metrics.border_width > 0.0 && style.border.a > 0.004 {
        frame.stroke(
            &track_path,
            Stroke::default()
                .with_color(style.border)
                .with_width(state.metrics.border_width),
        );
    }

    let thumb_r = (radius - state.metrics.thumb_pad).max(3.0);
    let thumb_x = if state.checked {
        track_rect.x + track_rect.width - radius
    } else {
        track_rect.x + radius
    };
    let thumb_center = Point::new(thumb_x, track_rect.y + radius);

    frame.fill(&Path::circle(thumb_center, thumb_r), style.thumb);
    if style.thumb_edge.a > 0.004 {
        frame.stroke(
            &Path::circle(thumb_center, thumb_r),
            Stroke::default()
                .with_color(style.thumb_edge)
                .with_width(1.0),
        );
    }
}

fn hash_opt(text: Option<&str>) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    if let Some(s) = text {
        hash ^= 1;
        hash = hash.wrapping_mul(0x100000001b3);
        for &byte in s.as_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    hash
}

fn scale_rgb(color: Color, factor: f32) -> Color {
    Color {
        r: (color.r * factor).clamp(0.0, 1.0),
        g: (color.g * factor).clamp(0.0, 1.0),
        b: (color.b * factor).clamp(0.0, 1.0),
        a: color.a,
    }
}

fn lift_rgb(color: Color, amount: f32) -> Color {
    Color {
        r: (color.r + (1.0 - color.r) * amount).clamp(0.0, 1.0),
        g: (color.g + (1.0 - color.g) * amount).clamp(0.0, 1.0),
        b: (color.b + (1.0 - color.b) * amount).clamp(0.0, 1.0),
        a: color.a,
    }
}

fn mix_rgb(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_style_distinguishes_disabled_and_hovered() {
        let tokens = Tokens::DEFAULT;
        let idle = default_style(&tokens, Status::Idle);
        let hovered = default_style(&tokens, Status::Hovered);
        let disabled = default_style(&tokens, Status::Disabled);
        assert_ne!(idle.thumb, hovered.thumb);
        assert!(disabled.label_active.a < idle.label_active.a);
    }

    #[test]
    fn target_for_click_selects_labels_and_toggles_track() {
        let layout = SwitchLayout {
            off_width: 32.0,
            on_width: 28.0,
            track_x: 39.5,
            track_y: 1.5,
            track_width: 34.0,
            track_height: 18.0,
            total_width: 109.0,
            total_height: 21.0,
        };
        // Clicking track always toggles.
        assert_eq!(target_for_click(layout, false, 55.0), Some(true));
        assert_eq!(target_for_click(layout, true, 55.0), Some(false));
        // Clicking off-label selects false only if currently true.
        assert_eq!(target_for_click(layout, true, 10.0), Some(false));
        assert_eq!(target_for_click(layout, false, 10.0), None);
        // Clicking on-label selects true only if currently false.
        assert_eq!(target_for_click(layout, false, 95.0), Some(true));
        assert_eq!(target_for_click(layout, true, 95.0), None);
    }

    #[test]
    fn switch_builder_produces_element_for_all_variants() {
        let _bare: Element<'static, bool, iced::Theme, Renderer> = switch(false, |v| v).into();
        let _labeled: Element<'static, bool, iced::Theme, Renderer> = switch(true, |v| v)
            .labels("Mono", "Poly")
            .caption("Voices")
            .painter(flat_switch_painter)
            .into();
        let _disabled: Element<'static, bool, iced::Theme, Renderer> = switch(false, |v| v)
            .disabled(true)
            .style(|tokens, status| default_style(tokens, status))
            .into();
    }

    #[test]
    fn switch_metrics_clear_recessed_shadow_and_fit_thumb() {
        let m = Tokens::DEFAULT.switch;
        let scale = m.track_height / FIGMA_HOLE;
        let overhang = 9.0 * scale;
        assert!(m.shadow_pad > overhang);
        assert!(m.track_width > m.track_height);
        assert!(m.track_height * 0.5 > m.thumb_pad);
    }
}
