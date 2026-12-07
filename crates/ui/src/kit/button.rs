//! Custom button styled with the same hole, face, and diagonal bevel as the
//! rotary knob.
//!
//! A button can be [`ButtonShape::Round`] or [`ButtonShape::Rect`] with
//! rounded corners, and can carry an [`SvgIcon`], text, or both via
//! [`ButtonContent`]. When `active` is set, the content glows in the accent
//! color.
//!
//! Supports Tier 1 design tokens via [`Button::tokens`] and Tier 2 per-widget
//! style overrides via [`Button::style`]. Geometry is cached in a [`canvas::Cache`]
//! keyed on visual state so idle frames and playback do not re-tessellate the
//! control.

use std::cell::Cell;

use nice_plug_iced::iced::advanced::graphics::text::Paragraph;
use nice_plug_iced::iced::advanced::text::{self, Paragraph as _};
use nice_plug_iced::iced::alignment::Vertical;
use nice_plug_iced::iced::border::Radius;
use nice_plug_iced::iced::widget::canvas::{self, Cache, LineCap, LineJoin, Path, Stroke};
use nice_plug_iced::iced::widget::text::{Alignment, LineHeight, Shaping};
use nice_plug_iced::iced::{
    self, Color, Element, Length, Pixels, Point, Rectangle, Renderer, Size, mouse,
};

use crate::core::icon::SvgIcon;

use super::hole::{self, HoleColors};
use super::tokens::{ButtonMetrics, FIGMA_HOLE, Tokens};

/// Silhouette of the button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonShape {
    Round,
    Rect,
}

/// Footprint of the button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonSize {
    Regular,
    Small,
}

impl ButtonSize {
    pub const fn metrics(self, tokens: &Tokens) -> ButtonMetrics {
        match self {
            Self::Regular => tokens.button_regular,
            Self::Small => tokens.button_small,
        }
    }
}

/// What sits on the button face: text, an icon, or both side by side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ButtonContent {
    Text(String),
    Icon(SvgIcon),
    IconText(SvgIcon, String),
}

impl ButtonContent {
    fn icon(&self) -> Option<SvgIcon> {
        match self {
            Self::Text(_) => None,
            Self::Icon(icon) | Self::IconText(icon, _) => Some(*icon),
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Self::Icon(_) => None,
            Self::Text(text) | Self::IconText(_, text) => Some(text.as_str()),
        }
    }
}

/// Interaction status of a [`Button`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Hovered,
    Pressed,
    Active,
}

/// Visual style of a [`Button`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub hole: Color,
    pub face: Color,
    pub edge: Color,
    pub hole_light: Color,
    pub hole_lip: Color,
    pub shadow: Color,
    pub content: Color,
    pub active_content: Color,
}

/// Default button style derived from [`Tokens`] and [`Status`].
pub fn default_style(tokens: &Tokens, status: Status) -> Style {
    let (face, edge, content) = match status {
        Status::Pressed => (
            scale_rgb(tokens.palette.knob_face, 0.86),
            Color {
                a: 0.4,
                ..tokens.palette.knob_edge
            },
            tokens.palette.text,
        ),
        Status::Hovered => (
            lift_rgb(tokens.palette.knob_face, 0.045),
            lift_rgb(tokens.palette.knob_edge, 0.08),
            lift_rgb(tokens.palette.text, 0.12),
        ),
        Status::Active => (
            tokens.palette.knob_face,
            tokens.palette.knob_edge,
            tokens.palette.accent,
        ),
        Status::Idle => (
            tokens.palette.knob_face,
            tokens.palette.knob_edge,
            tokens.palette.text,
        ),
    };
    Style {
        hole: tokens.palette.knob_hole,
        face,
        edge,
        hole_light: tokens.palette.knob_hole_light,
        hole_lip: tokens.palette.knob_hole_lip,
        shadow: tokens.palette.knob_shadow,
        content,
        active_content: tokens.palette.accent,
    }
}

enum StyleFn {
    Default,
    Custom(Box<dyn Fn(&Tokens, Status) -> Style + 'static>),
}

/// Snapshot passed to a Tier 3 [`ButtonPainterFn`].
#[derive(Clone, Copy, Debug)]
pub struct ButtonPaintState {
    pub shape: ButtonShape,
    pub size: ButtonSize,
    pub enabled: bool,
    pub active: bool,
    pub pressed: bool,
    pub metrics: ButtonMetrics,
}

/// Tier 3 swappable button background painter function pointer. Zero-cost,
/// `Copy`, `PartialEq`, and compatible with [`canvas::Cache`].
pub type ButtonPainterFn = fn(&mut canvas::Frame, Size, ButtonPaintState, &Tokens, Style);

/// Builds a custom button builder.
pub fn button<Message: Clone + 'static>(
    content: ButtonContent,
    shape: ButtonShape,
    size: ButtonSize,
    active: bool,
    on_press: Message,
) -> Button<Message> {
    Button {
        content,
        shape,
        size,
        enabled: true,
        active,
        on_press,
        tokens: Tokens::DEFAULT,
        style: StyleFn::Default,
        painter: recessed_button_painter,
    }
}

/// A customizable button builder.
pub struct Button<Message> {
    content: ButtonContent,
    shape: ButtonShape,
    size: ButtonSize,
    enabled: bool,
    active: bool,
    on_press: Message,
    tokens: Tokens,
    style: StyleFn,
    painter: ButtonPainterFn,
}

impl<Message> Button<Message> {
    pub fn tokens(mut self, tokens: Tokens) -> Self {
        self.tokens = tokens;
        self
    }

    pub fn style(mut self, f: impl Fn(&Tokens, Status) -> Style + 'static) -> Self {
        self.style = StyleFn::Custom(Box::new(f));
        self
    }

    pub fn painter(mut self, painter: ButtonPainterFn) -> Self {
        self.painter = painter;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn resolved_style(&self, status: Status) -> Style {
        match &self.style {
            StyleFn::Default => default_style(&self.tokens, status),
            StyleFn::Custom(f) => f(&self.tokens, status),
        }
    }
}

impl<Message: Clone + 'static> From<Button<Message>>
    for Element<'static, Message, iced::Theme, Renderer>
{
    fn from(btn: Button<Message>) -> Self {
        let dims = widget_size(&btn.content, btn.shape, btn.size, &btn.tokens);
        canvas::Canvas::new(btn)
            .width(Length::Fixed(dims.width))
            .height(Length::Fixed(dims.height))
            .into()
    }
}

/// Computes the fixed widget footprint for a button configuration.
fn button_font(tokens: &Tokens) -> iced::Font {
    iced::Font {
        weight: iced::font::Weight::Medium,
        ..tokens.typography.font
    }
}

pub fn widget_size(
    content: &ButtonContent,
    shape: ButtonShape,
    size: ButtonSize,
    tokens: &Tokens,
) -> Size {
    let metrics = size.metrics(tokens);
    let inner = content_width(content, metrics, button_font(tokens));
    match shape {
        ButtonShape::Round => {
            let hole = (inner + metrics.pad_x * 1.4 + metrics.ring * 2.0)
                .max(metrics.round_hole)
                .ceil();
            let side = hole + metrics.shadow_pad * 2.0;
            Size::new(side, side)
        }
        ButtonShape::Rect => {
            let hole_h = metrics.rect_hole_height;
            let hole_w = (inner + metrics.pad_x * 2.0 + metrics.ring * 2.0)
                .max(hole_h)
                .ceil();
            Size::new(
                hole_w + metrics.shadow_pad * 2.0,
                hole_h + metrics.shadow_pad * 2.0,
            )
        }
    }
}

fn content_width(content: &ButtonContent, metrics: ButtonMetrics, font: iced::Font) -> f32 {
    match content {
        ButtonContent::Icon(_) => metrics.icon_size,
        ButtonContent::Text(label) => measure_text_width(label, metrics.text_size, font),
        ButtonContent::IconText(_, label) => {
            metrics.icon_size
                + metrics.icon_gap
                + measure_text_width(label, metrics.text_size, font)
        }
    }
}

fn measure_text_width(label: &str, text_size: f32, font: iced::Font) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let paragraph = Paragraph::with_text(text::Text {
        content: label,
        bounds: Size::INFINITE,
        size: Pixels(text_size),
        line_height: LineHeight::Relative(1.2),
        font,
        align_x: Alignment::Left,
        align_y: Vertical::Center,
        shaping: Shaping::Basic,
        wrapping: text::Wrapping::None,
    });
    paragraph.min_width()
}

type ColorKey = [u32; 4];

fn color_key(c: Color) -> ColorKey {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StyleKey {
    hole: ColorKey,
    face: ColorKey,
    edge: ColorKey,
    hole_light: ColorKey,
    hole_lip: ColorKey,
    shadow: ColorKey,
    content: ColorKey,
    active_content: ColorKey,
}

fn style_key(s: Style) -> StyleKey {
    StyleKey {
        hole: color_key(s.hole),
        face: color_key(s.face),
        edge: color_key(s.edge),
        hole_light: color_key(s.hole_light),
        hole_lip: color_key(s.hole_lip),
        shadow: color_key(s.shadow),
        content: color_key(s.content),
        active_content: color_key(s.active_content),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintKey {
    shape: u8,
    size: u8,
    icon: Option<SvgIcon>,
    text_hash: u64,
    font: iced::Font,
    text_size_bits: u32,
    rect_radius_bits: u32,
    enabled: bool,
    active: bool,
    hovered: bool,
    pressed: bool,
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

impl<Message: Clone> canvas::Program<Message, iced::Theme, Renderer> for Button<Message> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let metrics = self.size.metrics(&self.tokens);
        if !self.enabled {
            if state.hovered || state.pressed {
                state.hovered = false;
                state.pressed = false;
                return Some(canvas::Action::request_redraw());
            }
            return None;
        }
        match event {
            iced::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = hit_test(self.shape, metrics, bounds, cursor);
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
                if !hit_test(self.shape, metrics, bounds, cursor) {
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
                let inside = hit_test(self.shape, metrics, bounds, cursor);
                state.hovered = inside;
                if inside {
                    Some(canvas::Action::publish(self.on_press.clone()).and_capture())
                } else {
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
        let hovered = self.enabled && state.hovered;
        let pressed = self.enabled && state.pressed;
        let status = if pressed {
            Status::Pressed
        } else if hovered {
            Status::Hovered
        } else if self.active {
            Status::Active
        } else {
            Status::Idle
        };
        let style = self.resolved_style(status);
        let metrics = self.size.metrics(&self.tokens);
        let font = button_font(&self.tokens);
        let key = PaintKey {
            shape: self.shape as u8,
            size: self.size as u8,
            icon: self.content.icon(),
            text_hash: hash_opt_str(self.content.text()),
            font,
            text_size_bits: metrics.text_size.to_bits(),
            rect_radius_bits: metrics.rect_radius.to_bits(),
            enabled: self.enabled,
            active: self.active,
            hovered,
            pressed,
            painter: self.painter as usize,
            style: style_key(style),
        };
        if state.painted.get() != Some(key) {
            state.cache.clear();
            state.painted.set(Some(key));
        }
        let paint_state = ButtonPaintState {
            shape: self.shape,
            size: self.size,
            enabled: self.enabled,
            active: self.active,
            pressed,
            metrics,
        };
        let geometry = state.cache.draw(renderer, bounds.size(), |frame| {
            (self.painter)(frame, bounds.size(), paint_state, &self.tokens, style);
            paint_content(
                frame,
                &self.content,
                metrics,
                font,
                self.enabled,
                self.active,
                pressed,
                style,
            );
        });
        vec![geometry]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let metrics = self.size.metrics(&self.tokens);
        if self.enabled && (state.pressed || hit_test(self.shape, metrics, bounds, cursor)) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }
}

fn hit_test(
    shape: ButtonShape,
    metrics: ButtonMetrics,
    bounds: Rectangle,
    cursor: mouse::Cursor,
) -> bool {
    let Some(pos) = cursor.position() else {
        return false;
    };
    match shape {
        ButtonShape::Round => {
            let center = bounds.center();
            let hole_r =
                (bounds.width.min(bounds.height) - metrics.shadow_pad * 2.0).max(0.0) * 0.5;
            let dx = pos.x - center.x;
            let dy = pos.y - center.y;
            dx * dx + dy * dy <= hole_r * hole_r
        }
        ButtonShape::Rect => {
            let hole = inset_rect(bounds, metrics.shadow_pad);
            hole.contains(pos)
        }
    }
}

fn inset_rect(rect: Rectangle, inset: f32) -> Rectangle {
    Rectangle {
        x: rect.x + inset,
        y: rect.y + inset,
        width: (rect.width - inset * 2.0).max(0.0),
        height: (rect.height - inset * 2.0).max(0.0),
    }
}

/// Default Tier 3 recessed hardware button background painter.
pub fn recessed_button_painter(
    frame: &mut canvas::Frame,
    size: Size,
    state: ButtonPaintState,
    _tokens: &Tokens,
    style: Style,
) {
    let metrics = state.metrics;
    let local = Rectangle::new(Point::ORIGIN, size);
    let hole_colors = HoleColors {
        hole: style.hole,
        hole_light: style.hole_light,
        hole_lip: style.hole_lip,
        shadow: style.shadow,
    };
    let (face_fill, edge_color) = if state.enabled {
        (style.face, style.edge)
    } else {
        (
            scale_rgb(style.face, 0.92),
            Color {
                a: style.edge.a * 0.45,
                ..style.edge
            },
        )
    };

    match state.shape {
        ButtonShape::Round => {
            let center = frame.center();
            let hole_d = (size.width.min(size.height) - metrics.shadow_pad * 2.0).max(0.0);
            let face_r = (hole_d * 0.5 - metrics.ring).max(0.0);
            hole::paint(frame, center, hole_d, hole_colors);
            if face_r > 0.0 {
                frame.fill(&Path::circle(center, face_r), face_fill);
                let stroke_r = face_r - metrics.face_stroke * 0.5;
                if stroke_r > 0.0 {
                    frame.stroke(
                        &Path::circle(center, stroke_r),
                        round_face_edge(center, face_r, metrics.face_stroke, edge_color),
                    );
                }
            }
        }
        ButtonShape::Rect => {
            let hole_rect = inset_rect(local, metrics.shadow_pad);
            let hole_r = metrics
                .rect_radius
                .min(hole_rect.width.min(hole_rect.height) * 0.5);
            let scale = hole_rect.height / FIGMA_HOLE;
            hole::paint_rounded_rect(frame, hole_rect, hole_r, scale, hole_colors);
            let face_rect = inset_rect(hole_rect, metrics.ring);
            let face_r = (hole_r - metrics.ring)
                .max(2.0)
                .min(face_rect.width.min(face_rect.height) * 0.5);
            if face_rect.width > 0.0 && face_rect.height > 0.0 {
                frame.fill(
                    &Path::rounded_rectangle(
                        face_rect.position(),
                        face_rect.size(),
                        Radius::new(face_r),
                    ),
                    face_fill,
                );
                let stroke_rect = inset_rect(face_rect, metrics.face_stroke * 0.5);
                if stroke_rect.width > 0.0 && stroke_rect.height > 0.0 {
                    let stroke_r = (face_r - metrics.face_stroke * 0.5).max(0.0);
                    frame.stroke(
                        &Path::rounded_rectangle(
                            stroke_rect.position(),
                            stroke_rect.size(),
                            Radius::new(stroke_r),
                        ),
                        rect_face_edge(face_rect, metrics.face_stroke, edge_color),
                    );
                }
            }
        }
    }
}

/// Flat tactile Tier 3 button background painter (no recessed black bezel or
/// drop shadow; crisp fill and hairline border).
pub fn flat_button_painter(
    frame: &mut canvas::Frame,
    size: Size,
    state: ButtonPaintState,
    _tokens: &Tokens,
    style: Style,
) {
    let metrics = state.metrics;
    let local = Rectangle::new(Point::ORIGIN, size);
    let fill = if state.enabled {
        style.face
    } else {
        Color {
            a: style.face.a * 0.55,
            ..style.face
        }
    };
    let border = if state.enabled {
        style.edge
    } else {
        Color {
            a: style.edge.a * 0.35,
            ..style.edge
        }
    };
    let stroke_w = metrics.face_stroke.min(1.25);

    match state.shape {
        ButtonShape::Round => {
            let center = frame.center();
            let radius = (size.width.min(size.height) - metrics.shadow_pad * 2.0).max(0.0) * 0.5;
            if radius > 0.0 {
                frame.fill(&Path::circle(center, radius), fill);
                if border.a > 0.01 {
                    frame.stroke(
                        &Path::circle(center, (radius - stroke_w * 0.5).max(0.5)),
                        Stroke::default().with_color(border).with_width(stroke_w),
                    );
                }
            }
        }
        ButtonShape::Rect => {
            let rect = inset_rect(local, metrics.shadow_pad);
            let radius = metrics
                .rect_radius
                .min(rect.width.min(rect.height) * 0.5);
            if rect.width > 0.0 && rect.height > 0.0 {
                frame.fill(
                    &Path::rounded_rectangle(rect.position(), rect.size(), Radius::new(radius)),
                    fill,
                );
                if border.a > 0.01 {
                    let stroke_rect = inset_rect(rect, stroke_w * 0.5);
                    if stroke_rect.width > 0.0 && stroke_rect.height > 0.0 {
                        let sr = (radius - stroke_w * 0.5).max(0.0);
                        frame.stroke(
                            &Path::rounded_rectangle(
                                stroke_rect.position(),
                                stroke_rect.size(),
                                Radius::new(sr),
                            ),
                            Stroke::default().with_color(border).with_width(stroke_w),
                        );
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_content(
    frame: &mut canvas::Frame,
    content: &ButtonContent,
    metrics: ButtonMetrics,
    font: iced::Font,
    enabled: bool,
    active: bool,
    pressed: bool,
    style: Style,
) {
    let size = frame.size();
    let press_nudge = if pressed && enabled { 0.5 } else { 0.0 };
    let center = Point::new(size.width * 0.5, size.height * 0.5 + press_nudge);
    let max_text_w = (size.width - (metrics.shadow_pad + metrics.ring) * 2.0).max(1.0);
    let glow = enabled && active;
    let content_color = if !enabled {
        Color {
            a: style.content.a * 0.45,
            ..style.content
        }
    } else if active {
        style.active_content
    } else {
        style.content
    };

    match content {
        ButtonContent::Icon(icon) => {
            paint_icon(frame, *icon, center, metrics.icon_size, content_color, glow);
        }
        ButtonContent::Text(label) => {
            paint_text(
                frame,
                label,
                center,
                max_text_w,
                metrics.text_size,
                font,
                Alignment::Center,
                content_color,
            );
        }
        ButtonContent::IconText(icon, label) => {
            let text_w = measure_text_width(label, metrics.text_size, font);
            let total_w = metrics.icon_size + metrics.icon_gap + text_w;
            let start_x = center.x - total_w * 0.5;
            let icon_center = Point::new(start_x + metrics.icon_size * 0.5, center.y);
            let text_pos = Point::new(start_x + metrics.icon_size + metrics.icon_gap, center.y);
            paint_icon(
                frame,
                *icon,
                icon_center,
                metrics.icon_size,
                content_color,
                glow,
            );
            paint_text(
                frame,
                label,
                text_pos,
                max_text_w,
                metrics.text_size,
                font,
                Alignment::Left,
                content_color,
            );
        }
    }
}

/// Diagonal specular inside stroke for a circular face, matching the knob.
fn round_face_edge(center: Point, radius: f32, width: f32, color: Color) -> Stroke<'static> {
    let diag = radius * std::f32::consts::FRAC_1_SQRT_2;
    let clear = Color { a: 0.0, ..color };
    let gradient = canvas::gradient::Linear::new(
        Point::new(center.x + diag, center.y + diag),
        Point::new(center.x - diag, center.y - diag),
    )
    .add_stop(0.0, color)
    .add_stop(0.1, clear)
    .add_stop(0.9, clear)
    .add_stop(1.0, color);
    Stroke {
        style: canvas::Style::Gradient(canvas::Gradient::Linear(gradient)),
        width,
        line_cap: LineCap::Butt,
        line_join: LineJoin::Miter,
        line_dash: canvas::LineDash::default(),
    }
}

/// 45° specular inside stroke for a rectangular face. Only the top-left and
/// bottom-right poles catch the highlight, keeping the opposite corners clear.
fn rect_face_edge(rect: Rectangle, width: f32, color: Color) -> Stroke<'static> {
    let center = rect.center();
    let delta = (rect.width + rect.height) * 0.25;
    let fade = (rect.height / (rect.width + rect.height) * 0.6).clamp(0.06, 0.14);
    let clear = Color { a: 0.0, ..color };
    let gradient = canvas::gradient::Linear::new(
        Point::new(center.x + delta, center.y + delta),
        Point::new(center.x - delta, center.y - delta),
    )
    .add_stop(0.0, color)
    .add_stop(fade, clear)
    .add_stop(1.0 - fade, clear)
    .add_stop(1.0, color);
    Stroke {
        style: canvas::Style::Gradient(canvas::Gradient::Linear(gradient)),
        width,
        line_cap: LineCap::Butt,
        line_join: LineJoin::Miter,
        line_dash: canvas::LineDash::default(),
    }
}

fn paint_icon(
    frame: &mut canvas::Frame,
    icon: SvgIcon,
    center: Point,
    size: f32,
    color: Color,
    glow: bool,
) {
    // Phosphor icons sit inside a 256×256 box with ~12% optical margin.
    let path = icon.path(center, size * 1.18);
    if glow {
        // Soft radial ambient spill behind the icon only — never stroke the
        // icon path itself, which would bleed into interior cutouts (keyholes,
        // shackle gaps) and blur small glyphs.
        for (radius_scale, alpha) in [(0.92, 0.025), (0.72, 0.035), (0.52, 0.045)] {
            frame.fill(
                &Path::circle(center, size * radius_scale),
                Color { a: alpha, ..color },
            );
        }
    }
    frame.fill(&path, color);
}

#[allow(clippy::too_many_arguments)]
fn paint_text(
    frame: &mut canvas::Frame,
    label: &str,
    position: Point,
    max_width: f32,
    text_size: f32,
    font: iced::Font,
    align_x: Alignment,
    color: Color,
) {
    frame.fill_text(canvas::Text {
        content: label.to_owned(),
        position,
        max_width,
        color,
        size: Pixels(text_size),
        line_height: LineHeight::Relative(1.2),
        font,
        align_x,
        align_y: Vertical::Center,
        shaping: Shaping::Basic,
    });
}

fn lift_rgb(color: Color, amount: f32) -> Color {
    let t = amount.clamp(0.0, 1.0);
    Color {
        r: color.r + (1.0 - color.r) * t,
        g: color.g + (1.0 - color.g) * t,
        b: color.b + (1.0 - color.b) * t,
        a: color.a,
    }
}

fn scale_rgb(color: Color, factor: f32) -> Color {
    Color {
        r: (color.r * factor).clamp(0.0, 1.0),
        g: (color.g * factor).clamp(0.0, 1.0),
        b: (color.b * factor).clamp(0.0, 1.0),
        a: color.a,
    }
}

fn hash_opt_str(text: Option<&str>) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    if let Some(text) = text {
        hash = (hash ^ 1).wrapping_mul(0x100000001b3);
        for byte in text.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use nice_plug_iced::iced::widget::canvas::Program;
    use nice_plug_iced::iced::{self, Point, Rectangle, mouse};

    use super::{ButtonContent, ButtonShape, ButtonSize, State, button, hit_test, widget_size};
    use crate::kit::tokens::{
        BUTTON_RECT_HEIGHT, BUTTON_ROUND_SIZE, BUTTON_SMALL_RECT_HEIGHT, Tokens,
    };

    fn at(x: f32, y: f32) -> mouse::Cursor {
        mouse::Cursor::Available(Point::new(x, y))
    }

    fn press() -> iced::Event {
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
    }

    fn release() -> iced::Event {
        iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
    }

    fn moved(x: f32, y: f32) -> iced::Event {
        iced::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(x, y),
        })
    }

    #[test]
    fn round_and_rect_buttons_size_for_text() {
        let tokens = Tokens::DEFAULT;
        let rect_text = widget_size(
            &ButtonContent::Text("Import".into()),
            ButtonShape::Rect,
            ButtonSize::Regular,
            &tokens,
        );
        assert_eq!(rect_text.height, BUTTON_RECT_HEIGHT);
        assert!(rect_text.width > rect_text.height);

        let small_m = widget_size(
            &ButtonContent::Text("M".into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            &tokens,
        );
        let small_s = widget_size(
            &ButtonContent::Text("S".into()),
            ButtonShape::Rect,
            ButtonSize::Small,
            &tokens,
        );
        assert_eq!(small_m.height, BUTTON_SMALL_RECT_HEIGHT);
        assert_eq!(small_m.width, BUTTON_SMALL_RECT_HEIGHT);
        assert_eq!(small_s, small_m);
        assert!(small_m.height < rect_text.height);
    }

    #[test]
    fn round_button_hit_tests_the_disc_not_the_corners() {
        let tokens = Tokens::DEFAULT;
        let bounds = Rectangle {
            x: 10.0,
            y: 20.0,
            width: BUTTON_ROUND_SIZE,
            height: BUTTON_ROUND_SIZE,
        };
        let center = bounds.center();
        assert!(hit_test(
            ButtonShape::Round,
            ButtonSize::Regular.metrics(&tokens),
            bounds,
            at(center.x, center.y)
        ));
        // The bounding box corner sits outside the circle.
        assert!(!hit_test(
            ButtonShape::Round,
            ButtonSize::Regular.metrics(&tokens),
            bounds,
            at(10.5, 20.5)
        ));
    }

    #[test]
    fn press_and_release_inside_fires_once() {
        let btn = button(
            ButtonContent::Text("OK".into()),
            ButtonShape::Round,
            ButtonSize::Regular,
            false,
            42_u32,
        );
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: BUTTON_ROUND_SIZE,
            height: BUTTON_ROUND_SIZE,
        };
        let center = bounds.center();
        let mut state = State::default();

        assert!(
            btn.update(&mut state, &press(), bounds, at(center.x, center.y))
                .is_some()
        );
        assert!(state.pressed);

        assert!(
            btn.update(&mut state, &release(), bounds, at(center.x, center.y))
                .is_some()
        );
        assert!(!state.pressed);
    }

    #[test]
    fn releasing_outside_cancels_the_click() {
        let btn = button(
            ButtonContent::Text("Import".into()),
            ButtonShape::Rect,
            ButtonSize::Regular,
            false,
            42_u32,
        );
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 80.0,
            height: BUTTON_RECT_HEIGHT,
        };
        let mut state = State::default();

        btn.update(&mut state, &press(), bounds, at(40.0, 17.0));
        assert!(state.pressed);
        btn.update(&mut state, &moved(200.0, 200.0), bounds, at(200.0, 200.0));
        btn.update(&mut state, &release(), bounds, at(200.0, 200.0));
        assert!(!state.pressed);
    }

    #[test]
    fn disabled_button_ignores_pointer_events() {
        let btn = button(
            ButtonContent::Text("Undo".into()),
            ButtonShape::Rect,
            ButtonSize::Regular,
            false,
            42_u32,
        )
        .enabled(false);
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 64.0,
            height: BUTTON_RECT_HEIGHT,
        };
        let mut state = State::default();

        assert!(
            btn.update(&mut state, &press(), bounds, at(32.0, 17.0))
                .is_none()
        );
        assert!(
            btn.update(&mut state, &release(), bounds, at(32.0, 17.0))
                .is_none()
        );
        assert_eq!(
            btn.mouse_interaction(&state, bounds, at(32.0, 17.0)),
            mouse::Interaction::None
        );
    }

    #[test]
    fn button_width_tracks_tokens_text_size() {
        let small_text = Tokens {
            button_regular: crate::kit::tokens::ButtonMetrics {
                text_size: 9.0,
                ..Tokens::DEFAULT.button_regular
            },
            ..Tokens::DEFAULT
        };
        let large_text = Tokens {
            button_regular: crate::kit::tokens::ButtonMetrics {
                text_size: 18.0,
                ..Tokens::DEFAULT.button_regular
            },
            ..Tokens::DEFAULT
        };
        let w_small = widget_size(
            &ButtonContent::Text("AUDITION".into()),
            ButtonShape::Rect,
            ButtonSize::Regular,
            &small_text,
        )
        .width;
        let w_large = widget_size(
            &ButtonContent::Text("AUDITION".into()),
            ButtonShape::Rect,
            ButtonSize::Regular,
            &large_text,
        )
        .width;
        assert!(w_large > w_small);
    }
}
