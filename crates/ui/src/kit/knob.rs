//! A rotary knob. Drag up to increase. Shift drags fine. A second click, or
//! command-click, restores the parameter default. Escape restores the value
//! from the press.
//!
//! Command and shift are remembered from modifier events. Switching away
//! while one is held never delivers the key-up, so focus changes forget them.
//! Otherwise every later click is a reset and the dial looks dead. A drag
//! keeps running if the pointer leaves the window and ends on button release,
//! Escape, or focus loss. A press outside the disc never claims a drag that
//! was left open.
//!
//! Supports all three theming tiers:
//! - Tier 1: [`Knob::tokens`] (app-wide design tokens)
//! - Tier 2: [`Knob::style`] (per-widget color overrides)
//! - Tier 3: [`Knob::painter`] (swappable zero-cost [`KnobPainterFn`])

use std::cell::Cell;
use std::marker::PhantomData;

use nice_plug_iced::iced::alignment::Horizontal;
use nice_plug_iced::iced::border::Radius;
use nice_plug_iced::iced::core::mouse::{Click, click::Kind};
use nice_plug_iced::iced::widget::canvas::{self, Cache, LineCap, LineJoin, Path, Stroke};
use nice_plug_iced::iced::widget::column;
use nice_plug_iced::iced::{
    self, Color, Element, Length, Point, Radians, Rectangle, Renderer, Size, Vector, mouse,
};

pub use crate::core::param::Gesture;

use super::caption;
use super::hole::{self, HoleColors};
use super::tokens::{KnobMetrics, Tokens, metrics_fit};

/// Which drawing of the control to use. The metrics live in [`Tokens`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnobSize {
    Small,
    Medium,
    Large,
}

impl KnobSize {
    pub const fn metrics(self, tokens: &Tokens) -> KnobMetrics {
        match self {
            Self::Small => tokens.knob_small,
            Self::Medium => tokens.knob_medium,
            Self::Large => tokens.knob_large,
        }
    }
}

/// The marks around the disc. New variants draw a different ring. The
/// gesture does not change with the ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Track {
    /// Short radial dashes. Dashes up to the value take the accent.
    Ticks,
}

/// Visual and interaction variant of a knob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnobVariant {
    Default,
    Disabled,
}

impl KnobVariant {
    pub const fn is_disabled(self) -> bool {
        matches!(self, Self::Disabled)
    }
}

/// Interaction status of a [`Knob`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Hovered,
    Dragging,
    Disabled,
}

/// Visual style of a [`Knob`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub hole: Color,
    pub face: Color,
    pub edge: Color,
    pub hole_light: Color,
    pub hole_lip: Color,
    pub shadow: Color,
    pub mark: Color,
    pub tick: Color,
    pub accent: Color,
}

/// Default knob style derived from [`Tokens`] and [`Status`].
pub fn default_style(tokens: &Tokens, status: Status) -> Style {
    match status {
        Status::Disabled => Style {
            hole: tokens.palette.knob_hole,
            face: Color {
                r: tokens.palette.knob_face.r * 0.86,
                g: tokens.palette.knob_face.g * 0.86,
                b: tokens.palette.knob_face.b * 0.86,
                a: tokens.palette.knob_face.a,
            },
            edge: Color {
                a: 0.35,
                ..tokens.palette.knob_edge
            },
            hole_light: tokens.palette.knob_hole_light,
            hole_lip: tokens.palette.knob_hole_lip,
            shadow: tokens.palette.knob_shadow,
            mark: Color {
                a: 0.4,
                ..tokens.palette.muted
            },
            tick: Color {
                a: 0.45,
                ..tokens.palette.tick
            },
            accent: Color {
                a: 0.5,
                ..tokens.palette.muted
            },
        },
        Status::Idle | Status::Hovered | Status::Dragging => Style {
            hole: tokens.palette.knob_hole,
            face: tokens.palette.knob_face,
            edge: tokens.palette.knob_edge,
            hole_light: tokens.palette.knob_hole_light,
            hole_lip: tokens.palette.knob_hole_lip,
            shadow: tokens.palette.knob_shadow,
            mark: tokens.palette.knob_mark,
            tick: tokens.palette.tick,
            accent: tokens.palette.accent,
        },
    }
}

/// Snapshot passed to a Tier 3 [`KnobPainterFn`].
#[derive(Clone, Copy, Debug)]
pub struct KnobPaintState {
    pub value: f32,
    pub size: KnobSize,
    pub track: Track,
    pub variant: KnobVariant,
    pub status: Status,
    pub metrics: KnobMetrics,
}

/// Tier 3 swappable painter function pointer. Zero-cost, `Copy`, `PartialEq`,
/// and compatible with [`canvas::Cache`].
pub type KnobPainterFn = fn(&mut canvas::Frame, Size, KnobPaintState, &Tokens, Style);

/// Sweep of the ring. 270°, gap centered at the bottom, matching a pot.
pub const SWEEP_START: f32 = 135.0 * std::f32::consts::PI / 180.0;
pub const SWEEP: f32 = 270.0 * std::f32::consts::PI / 180.0;

/// Builds a rotary knob with [`KnobVariant::Default`].
pub fn knob<Message, F>(
    value: f32,
    readout: impl Into<String>,
    name: impl Into<String>,
    size: KnobSize,
    track: Track,
    on_gesture: F,
) -> Knob<Message, F>
where
    Message: 'static,
    F: Fn(Gesture) -> Message + 'static,
{
    knob_variant(
        value,
        readout,
        name,
        size,
        track,
        KnobVariant::Default,
        on_gesture,
    )
}

/// Builds a rotary knob with an explicit [`KnobVariant`].
pub fn knob_variant<Message, F>(
    value: f32,
    readout: impl Into<String>,
    name: impl Into<String>,
    size: KnobSize,
    track: Track,
    variant: KnobVariant,
    on_gesture: F,
) -> Knob<Message, F>
where
    Message: 'static,
    F: Fn(Gesture) -> Message + 'static,
{
    Knob {
        value: normalized(value),
        readout: readout.into(),
        name: name.into(),
        size,
        track,
        variant,
        on_gesture,
        tokens: Tokens::DEFAULT,
        style_fn: default_style,
        painter: recessed_knob_painter,
        _marker: PhantomData,
    }
}

/// A customizable rotary knob builder with captions above and below the dial.
pub struct Knob<Message, F> {
    value: f32,
    readout: String,
    name: String,
    size: KnobSize,
    track: Track,
    variant: KnobVariant,
    on_gesture: F,
    tokens: Tokens,
    style_fn: fn(&Tokens, Status) -> Style,
    painter: KnobPainterFn,
    _marker: PhantomData<Message>,
}

impl<Message, F> Knob<Message, F> {
    pub fn tokens(mut self, tokens: Tokens) -> Self {
        self.tokens = tokens;
        self
    }

    pub fn style(mut self, f: fn(&Tokens, Status) -> Style) -> Self {
        self.style_fn = f;
        self
    }

    pub fn painter(mut self, painter: KnobPainterFn) -> Self {
        self.painter = painter;
        self
    }
}

impl<Message, F> From<Knob<Message, F>> for Element<'static, Message, iced::Theme, Renderer>
where
    Message: 'static,
    F: Fn(Gesture) -> Message + 'static,
{
    fn from(k: Knob<Message, F>) -> Self {
        let metrics = k.size.metrics(&k.tokens);
        debug_assert!(metrics_fit(metrics));
        let dial = canvas::Canvas::new(Dial {
            value: k.value,
            size: k.size,
            track: k.track,
            variant: k.variant,
            on_gesture: k.on_gesture,
            tokens: k.tokens,
            style_fn: k.style_fn,
            painter: k.painter,
        })
        .width(Length::Fixed(metrics.diameter))
        .height(Length::Fixed(metrics.diameter));
        let (label_el, value_el) = match k.variant {
            KnobVariant::Default => (
                caption::label(k.name, &k.tokens),
                caption::value(k.readout, &k.tokens),
            ),
            KnobVariant::Disabled => (
                caption::label_disabled(k.name, &k.tokens),
                caption::value_disabled(k.readout, &k.tokens),
            ),
        };
        column([label_el, dial.into(), value_el])
            .spacing(k.tokens.typography.caption_gap)
            .width(Length::Fill)
            .align_x(Horizontal::Center)
            .into()
    }
}

fn normalized(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Angle of `value` on the ring, clockwise from the positive x axis, in the
/// renderer's y-down space.
pub fn sweep_angle(value: f32) -> f32 {
    SWEEP_START + SWEEP * normalized(value)
}

/// Computes the next normalized value from a vertical drag gesture.
pub fn drag_value(
    origin: f32,
    origin_y: f32,
    y: f32,
    travel: f32,
    fine: bool,
    fine_per_px: f32,
) -> f32 {
    let delta = origin_y - y;
    let next = if fine {
        origin + delta * fine_per_px
    } else if travel > 0.0 {
        origin + delta / travel
    } else {
        origin
    };
    normalized(next)
}

/// A dash at `index` is lit when it lies on the value or just under it, so
/// the dash nearest the pointer is included.
pub fn tick_lit(index: u16, count: u16, value: f32) -> bool {
    if count <= 1 {
        return true;
    }
    let steps = f32::from(count - 1);
    let t = f32::from(index) / steps;
    t <= normalized(value) + 0.5 / steps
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
    mark: ColorKey,
    tick: ColorKey,
    accent: ColorKey,
}

fn style_key(s: Style) -> StyleKey {
    StyleKey {
        hole: color_key(s.hole),
        face: color_key(s.face),
        edge: color_key(s.edge),
        hole_light: color_key(s.hole_light),
        hole_lip: color_key(s.hole_lip),
        shadow: color_key(s.shadow),
        mark: color_key(s.mark),
        tick: color_key(s.tick),
        accent: color_key(s.accent),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintKey {
    value_bits: u32,
    size: u8,
    track: u8,
    variant: u8,
    status: u8,
    painter: usize,
    style: StyleKey,
}

struct Dial<F> {
    value: f32,
    size: KnobSize,
    track: Track,
    variant: KnobVariant,
    on_gesture: F,
    tokens: Tokens,
    style_fn: fn(&Tokens, Status) -> Style,
    painter: KnobPainterFn,
}

impl<F> Dial<F> {
    fn status(&self, hovered: bool, dragging: bool) -> Status {
        if self.variant.is_disabled() {
            Status::Disabled
        } else if dragging {
            Status::Dragging
        } else if hovered {
            Status::Hovered
        } else {
            Status::Idle
        }
    }

    fn needs_hover_redraw(&self, was_hovered: bool, now_hovered: bool) -> bool {
        let custom_painter =
            !std::ptr::fn_addr_eq(self.painter, recessed_knob_painter as KnobPainterFn);
        if custom_painter {
            return true;
        }
        let prev = (self.style_fn)(&self.tokens, self.status(was_hovered, false));
        let next = (self.style_fn)(&self.tokens, self.status(now_hovered, false));
        prev != next
    }
}

struct State {
    hovered: bool,
    dragging: bool,
    origin: f32,
    origin_y: f32,
    last_y: f32,
    fine: bool,
    command: bool,
    previous: Option<Click>,
    cache: Cache,
    painted: Cell<Option<PaintKey>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            hovered: false,
            dragging: false,
            origin: 0.0,
            origin_y: 0.0,
            last_y: 0.0,
            fine: false,
            command: false,
            previous: None,
            cache: Cache::new(),
            painted: Cell::new(None),
        }
    }
}

impl<Message, F> canvas::Program<Message, iced::Theme, Renderer> for Dial<F>
where
    F: Fn(Gesture) -> Message,
{
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if self.variant.is_disabled() {
            return None;
        }
        match event {
            iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(mods)) => {
                let fine = mods.shift();
                if state.dragging && fine != state.fine {
                    // A relative drag would jump if the rate changed under an
                    // old anchor. Start the new rate from the value we have.
                    state.origin = self.value;
                    state.origin_y = state.last_y;
                }
                state.fine = fine;
                state.command = mods.command();
                None
            }
            iced::Event::Window(iced::window::Event::Focused) => {
                // The shell clears its modifiers on focus changes without a
                // matching ModifiersChanged. Keep an open drag alive in case a
                // DAW delivers Focused right after the press that started it.
                forget_modifiers(state);
                None
            }
            iced::Event::Window(iced::window::Event::Unfocused) => {
                // The shell clears its modifiers on these and does not send
                // a matching ModifiersChanged. A command held across the
                // switch would otherwise stay latched.
                forget_modifiers(state);
                state.hovered = false;
                finish_drag(state, &self.on_gesture)
            }
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let position = cursor.position()?;
                // A drag that missed its mouse-up still has `dragging` set.
                // An outside press must not claim it: that dial is later in
                // the tree and would take the gesture from the one under the pointer.
                if !bounds.contains(position) {
                    return None;
                }
                let click = Click::new(position, mouse::Button::Left, state.previous);
                state.previous = Some(click);
                if click.kind() == Kind::Double || state.command {
                    state.dragging = false;
                    return Some(publish(&self.on_gesture, Gesture::Reset));
                }
                state.dragging = true;
                state.origin = self.value;
                state.origin_y = position.y;
                state.last_y = position.y;
                Some(publish(&self.on_gesture, Gesture::Started))
            }
            iced::Event::Mouse(mouse::Event::CursorMoved { position }) if state.dragging => {
                // Leaving the window sets `cursor` to Unavailable in the shell,
                // while the OS still delivers drag coordinates on the event.
                let position = cursor.position().unwrap_or(*position);
                state.last_y = position.y;
                let value = drag_value(
                    state.origin,
                    state.origin_y,
                    position.y,
                    self.size.metrics(&self.tokens).travel,
                    state.fine,
                    self.tokens.fine_per_px,
                );
                Some(publish(&self.on_gesture, Gesture::Changed(value)))
            }
            iced::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = cursor.is_over(bounds);
                if hovered == state.hovered {
                    return None;
                }
                let was_hovered = state.hovered;
                state.hovered = hovered;
                if self.needs_hover_redraw(was_hovered, hovered) {
                    Some(canvas::Action::request_redraw())
                } else {
                    None
                }
            }
            iced::Event::Mouse(mouse::Event::CursorLeft) => {
                if !state.hovered || state.dragging {
                    state.hovered = false;
                    return None;
                }
                state.hovered = false;
                if self.needs_hover_redraw(true, false) {
                    Some(canvas::Action::request_redraw())
                } else {
                    None
                }
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging =>
            {
                state.dragging = false;
                state.hovered = cursor.is_over(bounds);
                Some(publish(&self.on_gesture, Gesture::Ended))
            }
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                ..
            }) if state.dragging => {
                state.dragging = false;
                Some(publish(&self.on_gesture, Gesture::Cancelled))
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
        let status = self.status(state.hovered, state.dragging);
        let style = (self.style_fn)(&self.tokens, status);
        let key = PaintKey {
            value_bits: self.value.to_bits(),
            size: self.size as u8,
            track: self.track as u8,
            variant: self.variant as u8,
            status: status as u8,
            painter: self.painter as usize,
            style: style_key(style),
        };
        if state.painted.get() != Some(key) {
            state.cache.clear();
            state.painted.set(Some(key));
        }
        let metrics = self.size.metrics(&self.tokens);
        let paint_state = KnobPaintState {
            value: self.value,
            size: self.size,
            track: self.track,
            variant: self.variant,
            status,
            metrics,
        };
        let painter = self.painter;
        let tokens = self.tokens;
        let geometry = state.cache.draw(renderer, bounds.size(), |frame| {
            painter(frame, bounds.size(), paint_state, &tokens, style);
        });
        vec![geometry]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.variant.is_disabled() {
            mouse::Interaction::None
        } else if state.dragging {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::None
        }
    }
}

fn publish<Message>(
    on_gesture: &impl Fn(Gesture) -> Message,
    gesture: Gesture,
) -> canvas::Action<Message> {
    canvas::Action::publish(on_gesture(gesture)).and_capture()
}

fn forget_modifiers(state: &mut State) {
    state.fine = false;
    state.command = false;
}

/// Close a drag that the button release will not. Focus loss drops the
/// mouse-up.
fn finish_drag<Message>(
    state: &mut State,
    on_gesture: &impl Fn(Gesture) -> Message,
) -> Option<canvas::Action<Message>> {
    if !state.dragging {
        return None;
    }
    state.dragging = false;
    Some(publish(on_gesture, Gesture::Ended))
}

/// Default Tier 3 knob painter matching the Sonomori recessed Figma knob.
pub fn recessed_knob_painter(
    frame: &mut canvas::Frame,
    _bounds: Size,
    state: KnobPaintState,
    _tokens: &Tokens,
    style: Style,
) {
    let metrics = state.metrics;
    let center = frame.center();
    let face_r = metrics.face * 0.5;
    hole::paint(
        frame,
        center,
        metrics.hole,
        HoleColors {
            hole: style.hole,
            hole_light: style.hole_light,
            hole_lip: style.hole_lip,
            shadow: style.shadow,
        },
    );
    frame.fill(&Path::circle(center, face_r), style.face);
    if metrics.face_stroke > 0.0 {
        let stroke_r = face_r - metrics.face_stroke * 0.5;
        if stroke_r > 0.0 {
            frame.stroke(
                &Path::circle(center, stroke_r),
                face_edge(center, face_r, metrics.face_stroke, style.edge),
            );
        }
    }
    paint_indicator(frame, center, metrics, sweep_angle(state.value), style.mark);
    match state.track {
        Track::Ticks => paint_ticks(frame, center, metrics, state.value, style.tick, style.accent),
    }
}

fn paint_indicator(
    frame: &mut canvas::Frame,
    center: Point,
    metrics: KnobMetrics,
    angle: f32,
    mark: Color,
) {
    let length = metrics.indicator_length;
    let thick = metrics.indicator_thickness;
    if length <= 0.0 || thick <= 0.0 {
        return;
    }
    frame.with_save(|frame| {
        frame.translate(Vector::new(center.x, center.y));
        frame.rotate(Radians(angle));
        let radius = thick * 0.5;
        frame.fill(
            &Path::rounded_rectangle(
                Point::new(metrics.indicator_distance - length * 0.5, -radius),
                Size::new(length, thick),
                Radius::new(radius),
            ),
            mark,
        );
    });
}

/// Inside stroke of the face. Opaque at the down-right and up-left poles,
/// clear across the rest, matching the Figma gradient on layer `Face`.
fn face_edge(center: Point, radius: f32, width: f32, edge: Color) -> Stroke<'static> {
    let diag = radius * std::f32::consts::FRAC_1_SQRT_2;
    let clear = Color { a: 0.0, ..edge };
    let gradient = canvas::gradient::Linear::new(
        Point::new(center.x + diag, center.y + diag),
        Point::new(center.x - diag, center.y - diag),
    )
    .add_stop(0.0, edge)
    .add_stop(0.1, clear)
    .add_stop(0.9, clear)
    .add_stop(1.0, edge);
    Stroke {
        style: canvas::Style::Gradient(canvas::Gradient::Linear(gradient)),
        width,
        line_cap: LineCap::Butt,
        line_join: LineJoin::Miter,
        line_dash: canvas::LineDash::default(),
    }
}

fn paint_ticks(
    frame: &mut canvas::Frame,
    center: Point,
    metrics: KnobMetrics,
    value: f32,
    dim_color: Color,
    lit_color: Color,
) {
    let inner = metrics.hole * 0.5 + metrics.tick_gap;
    let outer = inner + metrics.tick_length;
    let count = metrics.tick_count;
    let lit = Path::new(|path| {
        for index in 0..count {
            if tick_lit(index, count, value) {
                dash(path, center, inner, outer, index, count);
            }
        }
    });
    let dim = Path::new(|path| {
        for index in 0..count {
            if !tick_lit(index, count, value) {
                dash(path, center, inner, outer, index, count);
            }
        }
    });
    frame.stroke(&dim, tick_stroke(dim_color, metrics.tick_width));
    frame.stroke(&lit, tick_stroke(lit_color, metrics.tick_width));
}

fn tick_stroke(color: Color, width: f32) -> Stroke<'static> {
    Stroke::default()
        .with_width(width)
        .with_line_cap(LineCap::Butt)
        .with_color(color)
}

fn dash(
    path: &mut canvas::path::Builder,
    center: Point,
    inner: f32,
    outer: f32,
    index: u16,
    count: u16,
) {
    let t = if count <= 1 {
        0.0
    } else {
        f32::from(index) / f32::from(count - 1)
    };
    let angle = sweep_angle(t);
    path.move_to(polar(center, inner, angle));
    path.line_to(polar(center, outer, angle));
}

fn polar(center: Point, radius: f32, angle: f32) -> Point {
    Point::new(
        center.x + radius * angle.cos(),
        center.y + radius * angle.sin(),
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use nice_plug_iced::iced::widget::canvas::Program;
    use nice_plug_iced::iced::{self, Point, Rectangle, Size, mouse};

    use super::{
        Dial, Gesture, KnobSize, KnobVariant, SWEEP, SWEEP_START, State, Track, default_style,
        drag_value, recessed_knob_painter, sweep_angle, tick_lit,
    };
    use crate::kit::tokens::{CAPTION_GAP, CAPTION_LINE, FINE_PER_PX, KNOB_SMALL, Tokens, metrics_fit};

    fn bounds() -> Rectangle {
        Rectangle {
            x: 10.0,
            y: 20.0,
            width: KNOB_SMALL.diameter,
            height: KNOB_SMALL.diameter,
        }
    }

    fn at(x: f32, y: f32) -> mouse::Cursor {
        mouse::Cursor::Available(Point::new(x, y))
    }

    fn dial(value: f32, seen: &RefCell<Vec<Gesture>>) -> Dial<impl Fn(Gesture) -> () + '_> {
        Dial {
            value,
            size: KnobSize::Small,
            track: Track::Ticks,
            variant: KnobVariant::Default,
            on_gesture: |gesture| {
                seen.borrow_mut().push(gesture);
            },
            tokens: Tokens::DEFAULT,
            style_fn: default_style,
            painter: recessed_knob_painter,
        }
    }

    fn press() -> iced::Event {
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
    }

    #[test]
    fn a_disabled_knob_ignores_presses_and_drags() {
        let seen = RefCell::new(Vec::new());
        let mut d = dial(0.5, &seen);
        d.variant = KnobVariant::Disabled;
        let mut state = State::default();
        let rect = Rectangle::new(Point::ORIGIN, Size::new(50.0, 50.0));
        let center = rect.center();
        assert!(
            d.update(&mut state, &press(), rect, at(center.x, center.y))
                .is_none()
        );
        assert!(seen.borrow().is_empty());
        assert_eq!(
            d.mouse_interaction(&state, rect, at(center.x, center.y)),
            mouse::Interaction::None
        );
    }

    #[test]
    fn the_readout_sits_under_the_disc_and_the_name_sits_above_it() {
        let disc = KnobSize::Small.metrics(&Tokens::DEFAULT).diameter;
        let stack = CAPTION_LINE + CAPTION_GAP + disc + CAPTION_GAP + CAPTION_LINE;
        assert!(stack > disc);
        assert!(stack < disc * 2.0, "a knob card should stay one row tall");
    }

    #[test]
    fn every_size_holds_its_ring() {
        let tokens = Tokens::DEFAULT;
        for size in [KnobSize::Small, KnobSize::Medium, KnobSize::Large] {
            let metrics = size.metrics(&tokens);
            assert!(metrics_fit(metrics), "{size:?} clips its ticks");
        }
        assert!(KnobSize::Small.metrics(&tokens).diameter < KnobSize::Medium.metrics(&tokens).diameter);
        assert!(KnobSize::Medium.metrics(&tokens).diameter < KnobSize::Large.metrics(&tokens).diameter);
    }

    #[test]
    fn the_middle_of_the_sweep_points_up() {
        let angle = sweep_angle(0.5);
        assert!(angle.cos().abs() < 1.0e-4);
        assert!(angle.sin() < -0.99);
        assert!((sweep_angle(0.0) - SWEEP_START).abs() < 1.0e-5);
        assert!((sweep_angle(1.0) - (SWEEP_START + SWEEP)).abs() < 1.0e-4);
    }

    #[test]
    fn drag_up_increases_and_fine_drag_stays_close() {
        let travel = KNOB_SMALL.travel;
        let up = drag_value(0.4, 100.0, 100.0 - travel * 0.25, travel, false, FINE_PER_PX);
        assert!((up - 0.65).abs() < 1.0e-4);
        let down = drag_value(0.4, 100.0, 100.0 + travel, travel, false, FINE_PER_PX);
        assert_eq!(down, 0.0);
        let fine = drag_value(0.4, 100.0, 90.0, travel, true, FINE_PER_PX);
        assert!((fine - (0.4 + 10.0 * FINE_PER_PX)).abs() < 1.0e-5);
        assert!(fine - 0.4 < 0.05);
    }

    #[test]
    fn the_dash_under_the_value_is_lit_and_the_next_one_is_not() {
        let count = KNOB_SMALL.tick_count;
        assert!(tick_lit(0, count, 0.0));
        assert!(!tick_lit(1, count, 0.0));
        assert!(tick_lit(count - 1, count, 1.0));
        let mid = count / 2;
        assert!(tick_lit(mid, count, 0.5));
        assert!(!tick_lit(count - 1, count, 0.5));
    }

    #[test]
    fn a_press_starts_a_drag_and_moving_up_raises_the_value() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let bounds = bounds();
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        assert_eq!(seen.borrow().as_slice(), &[Gesture::Started]);
        assert!(state.dragging);
        seen.borrow_mut().clear();
        let event = iced::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(30.0, 40.0 - 24.0),
        });
        dial.update(&mut state, &event, bounds, at(30.0, 16.0));
        match seen.borrow().as_slice() {
            [Gesture::Changed(value)] => {
                let expect = drag_value(0.4, 40.0, 16.0, KNOB_SMALL.travel, false, FINE_PER_PX);
                assert!((value - expect).abs() < 1.0e-4);
            }
            other => panic!("expected a change, got {other:?}"),
        }
    }

    #[test]
    fn a_press_outside_the_disc_does_nothing() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let action = dial.update(&mut state, &press(), bounds(), at(0.0, 0.0));
        assert!(action.is_none());
        assert!(seen.borrow().is_empty());
        assert!(!state.dragging);
    }

    #[test]
    fn shift_drag_uses_the_fine_rate_from_the_moment_shift_is_held() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let bounds = bounds();
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        let mods = iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(
            iced::keyboard::Modifiers::SHIFT,
        ));
        dial.update(&mut state, &mods, bounds, at(30.0, 40.0));
        seen.borrow_mut().clear();
        let event = iced::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(30.0, 30.0),
        });
        dial.update(&mut state, &event, bounds, at(30.0, 30.0));
        match seen.borrow().as_slice() {
            [Gesture::Changed(value)] => {
                let expect = drag_value(0.4, 40.0, 30.0, KNOB_SMALL.travel, true, FINE_PER_PX);
                assert!((value - expect).abs() < 1.0e-4);
            }
            other => panic!("expected a fine change, got {other:?}"),
        }
    }

    #[test]
    fn escape_cancels_and_command_click_resets() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let bounds = bounds();
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        let escape = iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            modified_key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            physical_key: iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::Escape),
            location: iced::keyboard::Location::Standard,
            modifiers: iced::keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        });
        dial.update(&mut state, &escape, bounds, at(30.0, 40.0));
        assert_eq!(seen.borrow().last().copied(), Some(Gesture::Cancelled));
        assert!(!state.dragging);

        seen.borrow_mut().clear();
        let mods = iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(
            iced::keyboard::Modifiers::COMMAND,
        ));
        dial.update(&mut state, &mods, bounds, at(30.0, 40.0));
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        assert_eq!(seen.borrow().as_slice(), &[Gesture::Reset]);
        assert!(!state.dragging);
    }

    #[test]
    fn focus_loss_forgets_command_so_the_next_press_drags() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let bounds = bounds();
        let mods = iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(
            iced::keyboard::Modifiers::COMMAND,
        ));
        dial.update(&mut state, &mods, bounds, at(30.0, 40.0));
        assert!(state.command);
        let blurred = iced::Event::Window(iced::window::Event::Unfocused);
        dial.update(&mut state, &blurred, bounds, at(30.0, 40.0));
        assert!(!state.command);
        assert!(!state.fine);
        seen.borrow_mut().clear();
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        assert_eq!(seen.borrow().as_slice(), &[Gesture::Started]);
        assert!(state.dragging);
    }

    #[test]
    fn dragging_outside_the_window_keeps_modifying_until_release() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let bounds = bounds();
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        seen.borrow_mut().clear();

        let left = iced::Event::Mouse(mouse::Event::CursorLeft);
        let action = dial.update(&mut state, &left, bounds, mouse::Cursor::Unavailable);
        assert!(action.is_none());
        assert!(state.dragging);
        assert!(seen.borrow().is_empty());

        let outside_unavailable = iced::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(30.0, -20.0),
        });
        dial.update(
            &mut state,
            &outside_unavailable,
            bounds,
            mouse::Cursor::Unavailable,
        );
        match seen.borrow().as_slice() {
            [Gesture::Changed(value)] => {
                let expect = drag_value(0.4, 40.0, -20.0, KNOB_SMALL.travel, false, FINE_PER_PX);
                assert!((value - expect).abs() < 1.0e-4);
            }
            other => panic!("expected a change outside the window, got {other:?}"),
        }

        seen.borrow_mut().clear();
        let outside_further = iced::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(30.0, -50.0),
        });
        dial.update(&mut state, &outside_further, bounds, at(30.0, -50.0));
        match seen.borrow().as_slice() {
            [Gesture::Changed(value)] => {
                let expect = drag_value(0.4, 40.0, -50.0, KNOB_SMALL.travel, false, FINE_PER_PX);
                assert!((value - expect).abs() < 1.0e-4);
            }
            other => panic!("expected continued change outside the window, got {other:?}"),
        }

        seen.borrow_mut().clear();
        let release = iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        dial.update(&mut state, &release, bounds, mouse::Cursor::Unavailable);
        assert_eq!(seen.borrow().as_slice(), &[Gesture::Ended]);
        assert!(!state.dragging);
    }

    #[test]
    fn focus_gain_keeps_an_open_drag_and_focus_loss_ends_it() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let bounds = bounds();
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        seen.borrow_mut().clear();

        let focused = iced::Event::Window(iced::window::Event::Focused);
        let action = dial.update(&mut state, &focused, bounds, at(30.0, 40.0));
        assert!(action.is_none());
        assert!(state.dragging);
        assert!(seen.borrow().is_empty());

        let unfocused = iced::Event::Window(iced::window::Event::Unfocused);
        dial.update(&mut state, &unfocused, bounds, at(30.0, 40.0));
        assert_eq!(seen.borrow().as_slice(), &[Gesture::Ended]);
        assert!(!state.dragging);
    }

    #[test]
    fn a_press_outside_an_open_drag_does_not_claim_it() {
        let seen = RefCell::new(Vec::new());
        let dial = dial(0.4, &seen);
        let mut state = State::default();
        let bounds = bounds();
        dial.update(&mut state, &press(), bounds, at(30.0, 40.0));
        seen.borrow_mut().clear();
        let action = dial.update(&mut state, &press(), bounds, at(0.0, 0.0));
        assert!(action.is_none());
        assert!(seen.borrow().is_empty());
        assert!(state.dragging);
    }
}
