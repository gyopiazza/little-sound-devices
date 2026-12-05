//! Custom button styled with the same hole, face, and diagonal bevel as the
//! rotary knob.
//!
//! A button can be [`ButtonShape::Round`] or [`ButtonShape::Rect`] with
//! rounded corners, and can carry an [`Icon`], text, or both via
//! [`ButtonContent`]. When `active` is set, the icon glows in the kit accent
//! color.
//!
//! Geometry is cached in a [`canvas::Cache`] keyed on visual state so idle
//! frames and playback do not re-tessellate the control.

use std::cell::Cell;

use nice_plug_iced::iced::advanced::graphics::text::Paragraph;
use nice_plug_iced::iced::advanced::text::{self, Paragraph as _};
use nice_plug_iced::iced::alignment::Vertical;
use nice_plug_iced::iced::border::Radius;
use nice_plug_iced::iced::widget::canvas::{self, Cache, LineCap, LineJoin, Path, Stroke};
use nice_plug_iced::iced::widget::text::{Alignment, LineHeight, Shaping};
use nice_plug_iced::iced::{
    self, Color, Element, Length, Pixels, Point, Rectangle, Renderer, Size, Theme, mouse,
};

use super::hole;
use super::icon::{self, Icon};
use super::tokens::{BUTTON_REGULAR, BUTTON_TINY, ButtonMetrics, FIGMA_HOLE, PALETTE};

/// Silhouette of the button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui::iced) enum ButtonShape {
    Round,
    Rect,
}

/// Footprint of the button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui::iced) enum ButtonSize {
    Regular,
    Tiny,
}

impl ButtonSize {
    const fn metrics(self) -> ButtonMetrics {
        match self {
            Self::Regular => BUTTON_REGULAR,
            Self::Tiny => BUTTON_TINY,
        }
    }
}

/// What sits on the button face: text, an icon, or both side by side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::iced) enum ButtonContent {
    Text(String),
    Icon(Icon),
    IconText(Icon, String),
}

impl ButtonContent {
    fn icon(&self) -> Option<Icon> {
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

/// Builds a custom button element.
pub(in crate::ui::iced) fn button<Message, F>(
    content: ButtonContent,
    shape: ButtonShape,
    size: ButtonSize,
    enabled: bool,
    active: bool,
    on_press: F,
) -> Element<'static, Message, Theme, Renderer>
where
    Message: 'static,
    F: Fn() -> Message + 'static,
{
    let dims = widget_size(&content, shape, size);
    canvas::Canvas::new(Button {
        content,
        shape,
        size,
        enabled,
        active,
        on_press,
    })
    .width(Length::Fixed(dims.width))
    .height(Length::Fixed(dims.height))
    .into()
}

pub(super) fn widget_size(content: &ButtonContent, shape: ButtonShape, size: ButtonSize) -> Size {
    let metrics = size.metrics();
    let inner = content_width(content, metrics);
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

fn content_width(content: &ButtonContent, metrics: ButtonMetrics) -> f32 {
    match content {
        ButtonContent::Icon(_) => metrics.icon_size,
        ButtonContent::Text(label) => measure_text_width(label, metrics.text_size),
        ButtonContent::IconText(_, label) => {
            metrics.icon_size + metrics.icon_gap + measure_text_width(label, metrics.text_size)
        }
    }
}

fn measure_text_width(label: &str, text_size: f32) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let paragraph = Paragraph::with_text(text::Text {
        content: label,
        bounds: Size::INFINITE,
        size: Pixels(text_size),
        line_height: LineHeight::Relative(1.2),
        font: iced::Font::default(),
        align_x: Alignment::Left,
        align_y: Vertical::Center,
        shaping: Shaping::Basic,
        wrapping: text::Wrapping::None,
    });
    paragraph.min_width()
}

struct Button<F> {
    content: ButtonContent,
    shape: ButtonShape,
    size: ButtonSize,
    enabled: bool,
    active: bool,
    on_press: F,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintKey {
    shape: u8,
    size: u8,
    icon: u8,
    text_hash: u64,
    enabled: bool,
    active: bool,
    hovered: bool,
    pressed: bool,
}

struct State {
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

impl<Message, F> canvas::Program<Message, Theme, Renderer> for Button<F>
where
    F: Fn() -> Message,
{
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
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
                let hovered = hit_test(self.shape, self.size.metrics(), bounds, cursor);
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
                if !hit_test(self.shape, self.size.metrics(), bounds, cursor) {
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
                let inside = hit_test(self.shape, self.size.metrics(), bounds, cursor);
                state.hovered = inside;
                if inside {
                    Some(canvas::Action::publish((self.on_press)()).and_capture())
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
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let hovered = self.enabled && state.hovered;
        let pressed = self.enabled && state.pressed;
        let key = PaintKey {
            shape: self.shape as u8,
            size: self.size as u8,
            icon: self.content.icon().map_or(0, |icon| icon as u8),
            text_hash: hash_opt_str(self.content.text()),
            enabled: self.enabled,
            active: self.active,
            hovered,
            pressed,
        };
        if state.painted.get() != Some(key) {
            state.cache.clear();
            state.painted.set(Some(key));
        }
        let metrics = self.size.metrics();
        let geometry = state.cache.draw(renderer, bounds.size(), |frame| {
            paint(
                frame,
                &self.content,
                self.shape,
                metrics,
                self.enabled,
                self.active,
                hovered,
                pressed,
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
        if self.enabled && (state.pressed || hit_test(self.shape, self.size.metrics(), bounds, cursor))
        {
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
            let hole_r = (bounds.width.min(bounds.height) - metrics.shadow_pad * 2.0).max(0.0) * 0.5;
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

#[allow(clippy::too_many_arguments)]
fn paint(
    frame: &mut canvas::Frame,
    content: &ButtonContent,
    shape: ButtonShape,
    metrics: ButtonMetrics,
    enabled: bool,
    active: bool,
    hovered: bool,
    pressed: bool,
) {
    let size = frame.size();
    let local = Rectangle::new(Point::ORIGIN, size);
    let (face_fill, edge_color) = face_colors(enabled, hovered, pressed);

    match shape {
        ButtonShape::Round => {
            let center = frame.center();
            let hole_d = (size.width.min(size.height) - metrics.shadow_pad * 2.0).max(0.0);
            let face_r = (hole_d * 0.5 - metrics.ring).max(0.0);
            hole::paint(frame, center, hole_d);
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
            hole::paint_rounded_rect(frame, hole_rect, hole_r, scale);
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

    let press_nudge = if pressed && enabled { 0.5 } else { 0.0 };
    let center = Point::new(size.width * 0.5, size.height * 0.5 + press_nudge);
    let max_text_w = (size.width - (metrics.shadow_pad + metrics.ring) * 2.0).max(1.0);
    let glow = enabled && active;

    match content {
        ButtonContent::Icon(icon) => {
            let color = icon_color(enabled, active, hovered);
            paint_icon(frame, *icon, center, metrics.icon_size, color, glow);
        }
        ButtonContent::Text(label) => {
            let color = text_color(enabled, active, hovered);
            paint_text(
                frame,
                label,
                center,
                max_text_w,
                metrics.text_size,
                Alignment::Center,
                color,
            );
        }
        ButtonContent::IconText(icon, label) => {
            let text_w = measure_text_width(label, metrics.text_size);
            let total_w = metrics.icon_size + metrics.icon_gap + text_w;
            let start_x = center.x - total_w * 0.5;
            let icon_center = Point::new(start_x + metrics.icon_size * 0.5, center.y);
            let text_pos = Point::new(start_x + metrics.icon_size + metrics.icon_gap, center.y);
            let i_color = icon_color(enabled, active, hovered);
            let t_color = text_color(enabled, active, hovered);
            paint_icon(frame, *icon, icon_center, metrics.icon_size, i_color, glow);
            paint_text(
                frame,
                label,
                text_pos,
                max_text_w,
                metrics.text_size,
                Alignment::Left,
                t_color,
            );
        }
    }
}

fn face_colors(enabled: bool, hovered: bool, pressed: bool) -> (Color, Color) {
    if !enabled {
        (
            scale_rgb(PALETTE.knob_face, 0.92),
            Color {
                a: 0.45,
                ..PALETTE.knob_edge
            },
        )
    } else if pressed {
        (
            scale_rgb(PALETTE.knob_face, 0.86),
            Color {
                a: 0.4,
                ..PALETTE.knob_edge
            },
        )
    } else if hovered {
        (
            lift_rgb(PALETTE.knob_face, 0.045),
            lift_rgb(PALETTE.knob_edge, 0.08),
        )
    } else {
        (PALETTE.knob_face, PALETTE.knob_edge)
    }
}

fn icon_color(enabled: bool, active: bool, hovered: bool) -> Color {
    if !enabled {
        Color {
            a: 0.45,
            ..PALETTE.muted
        }
    } else if active {
        PALETTE.accent
    } else if hovered {
        lift_rgb(PALETTE.muted, 0.32)
    } else {
        PALETTE.muted
    }
}

fn text_color(enabled: bool, active: bool, hovered: bool) -> Color {
    if !enabled {
        Color {
            a: 0.45,
            ..PALETTE.muted
        }
    } else if active {
        PALETTE.accent
    } else if hovered {
        lift_rgb(PALETTE.text, 0.12)
    } else {
        PALETTE.text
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
    icon: Icon,
    center: Point,
    size: f32,
    color: Color,
    glow: bool,
) {
    // Phosphor icons sit inside a 256×256 box with ~12% optical margin.
    let path = icon::path(icon, center, size * 1.18);
    if glow {
        frame.fill(
            &Path::circle(center, size * 0.85),
            Color { a: 0.08, ..color },
        );
        for (halo_width, alpha) in [(4.6, 0.14), (2.4, 0.28)] {
            frame.stroke(
                &path,
                Stroke {
                    style: canvas::Style::Solid(Color { a: alpha, ..color }),
                    width: halo_width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    line_dash: canvas::LineDash::default(),
                },
            );
        }
    }
    frame.fill(&path, color);
}

fn paint_text(
    frame: &mut canvas::Frame,
    label: &str,
    position: Point,
    max_width: f32,
    text_size: f32,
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
        font: iced::Font::default(),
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
    use std::cell::Cell;

    use nice_plug_iced::iced::widget::canvas::Program;
    use nice_plug_iced::iced::{self, Point, Rectangle, mouse};

    use super::{
        Button, ButtonContent, ButtonShape, ButtonSize, Icon, State, hit_test, widget_size,
    };
    use crate::ui::iced::kit::tokens::{
        BUTTON_RECT_HEIGHT, BUTTON_ROUND_SIZE, BUTTON_TINY_RECT_HEIGHT,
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
    fn round_and_rect_buttons_size_for_icons_text_and_both() {
        let round_icon = widget_size(
            &ButtonContent::Icon(Icon::Play),
            ButtonShape::Round,
            ButtonSize::Regular,
        );
        assert_eq!(round_icon.width, BUTTON_ROUND_SIZE);
        assert_eq!(round_icon.height, BUTTON_ROUND_SIZE);

        let rect_text = widget_size(
            &ButtonContent::Text("Import".into()),
            ButtonShape::Rect,
            ButtonSize::Regular,
        );
        assert_eq!(rect_text.height, BUTTON_RECT_HEIGHT);
        assert!(rect_text.width > rect_text.height);

        let rect_both = widget_size(
            &ButtonContent::IconText(Icon::Play, "Import".into()),
            ButtonShape::Rect,
            ButtonSize::Regular,
        );
        assert_eq!(rect_both.height, BUTTON_RECT_HEIGHT);
        assert!(rect_both.width > rect_text.width);

        let round_both = widget_size(
            &ButtonContent::IconText(Icon::Play, "Play".into()),
            ButtonShape::Round,
            ButtonSize::Regular,
        );
        assert_eq!(round_both.width, round_both.height);
        assert!(round_both.width > round_icon.width);

        let tiny_m = widget_size(
            &ButtonContent::Text("M".into()),
            ButtonShape::Rect,
            ButtonSize::Tiny,
        );
        let tiny_s = widget_size(
            &ButtonContent::Text("S".into()),
            ButtonShape::Rect,
            ButtonSize::Tiny,
        );
        assert_eq!(tiny_m.height, BUTTON_TINY_RECT_HEIGHT);
        assert_eq!(tiny_m.width, BUTTON_TINY_RECT_HEIGHT);
        assert_eq!(tiny_s, tiny_m);
        assert!(tiny_m.height < rect_text.height);
    }

    #[test]
    fn round_button_hit_tests_the_disc_not_the_corners() {
        let bounds = Rectangle {
            x: 10.0,
            y: 20.0,
            width: BUTTON_ROUND_SIZE,
            height: BUTTON_ROUND_SIZE,
        };
        let center = bounds.center();
        assert!(hit_test(
            ButtonShape::Round,
            ButtonSize::Regular.metrics(),
            bounds,
            at(center.x, center.y)
        ));
        // The bounding box corner sits outside the circle.
        assert!(!hit_test(
            ButtonShape::Round,
            ButtonSize::Regular.metrics(),
            bounds,
            at(10.5, 20.5)
        ));
    }

    #[test]
    fn press_and_release_inside_fires_once() {
        let fired = Cell::new(0_u32);
        let button = Button {
            content: ButtonContent::Icon(Icon::Play),
            shape: ButtonShape::Round,
            size: ButtonSize::Regular,
            enabled: true,
            active: false,
            on_press: || {
                fired.set(fired.get() + 1);
            },
        };
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: BUTTON_ROUND_SIZE,
            height: BUTTON_ROUND_SIZE,
        };
        let center = bounds.center();
        let mut state = State::default();

        assert!(
            button
                .update(&mut state, &press(), bounds, at(center.x, center.y))
                .is_some()
        );
        assert!(state.pressed);
        assert_eq!(fired.get(), 0);

        assert!(
            button
                .update(&mut state, &release(), bounds, at(center.x, center.y))
                .is_some()
        );
        assert!(!state.pressed);
        assert_eq!(fired.get(), 1);
    }

    #[test]
    fn releasing_outside_cancels_the_click() {
        let fired = Cell::new(0_u32);
        let button = Button {
            content: ButtonContent::Text("Import".into()),
            shape: ButtonShape::Rect,
            size: ButtonSize::Regular,
            enabled: true,
            active: false,
            on_press: || {
                fired.set(fired.get() + 1);
            },
        };
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 80.0,
            height: BUTTON_RECT_HEIGHT,
        };
        let mut state = State::default();

        button.update(&mut state, &press(), bounds, at(40.0, 17.0));
        assert!(state.pressed);
        button.update(&mut state, &moved(200.0, 200.0), bounds, at(200.0, 200.0));
        button.update(&mut state, &release(), bounds, at(200.0, 200.0));
        assert!(!state.pressed);
        assert_eq!(fired.get(), 0);
    }

    #[test]
    fn disabled_button_ignores_pointer_events() {
        let fired = Cell::new(0_u32);
        let button = Button {
            content: ButtonContent::Text("Undo".into()),
            shape: ButtonShape::Rect,
            size: ButtonSize::Regular,
            enabled: false,
            active: false,
            on_press: || {
                fired.set(fired.get() + 1);
            },
        };
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 64.0,
            height: BUTTON_RECT_HEIGHT,
        };
        let mut state = State::default();

        assert!(
            button
                .update(&mut state, &press(), bounds, at(32.0, 17.0))
                .is_none()
        );
        assert!(
            button
                .update(&mut state, &release(), bounds, at(32.0, 17.0))
                .is_none()
        );
        assert_eq!(fired.get(), 0);
        assert_eq!(
            button.mouse_interaction(&state, bounds, at(32.0, 17.0)),
            mouse::Interaction::None
        );
    }
}
