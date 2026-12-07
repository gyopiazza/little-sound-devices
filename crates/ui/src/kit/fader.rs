//! A vertical tactile fader (slider). Drag up to increase. Shift drags fine.
//! A second click, or command-click, restores the parameter default. Escape
//! restores the value from the press.
//!
//! Supports all three theming tiers:
//! - Tier 1: [`Fader::tokens`] (app-wide design tokens & [`FaderMetrics`])
//! - Tier 2: [`Fader::style`] (per-widget color overrides)
//! - Tier 3: [`Fader::painter`] (swappable zero-cost [`FaderPainterFn`])
//!
//! Geometry is cached in a [`canvas::Cache`] keyed on visual state so idle
//! frames and steady playback do not re-tessellate the control.

use std::cell::Cell;
use std::marker::PhantomData;

use nice_plug_iced::iced::alignment::Horizontal;
use nice_plug_iced::iced::border::Radius;
use nice_plug_iced::iced::core::mouse::{Click, click::Kind};
use nice_plug_iced::iced::widget::canvas::{self, Cache, LineCap, Path, Stroke};
use nice_plug_iced::iced::widget::column;
use nice_plug_iced::iced::{
    self, Color, Element, Length, Point, Rectangle, Renderer, Size, mouse,
};

pub use crate::core::param::Gesture;

use super::caption;
use super::tokens::{FaderMetrics, Tokens};

/// Interaction status of a [`Fader`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Hovered,
    Dragging,
    Disabled,
}

/// Visual style of a [`Fader`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub track: Color,
    pub active: Color,
    pub thumb_fill: Color,
    pub thumb_ring: Color,
    pub center_mark: Color,
}

/// Default fader style derived from [`Tokens`] and [`Status`].
pub fn default_style(tokens: &Tokens, status: Status) -> Style {
    match status {
        Status::Disabled => Style {
            track: Color {
                a: 0.35,
                ..tokens.palette.tick
            },
            active: Color {
                a: 0.4,
                ..tokens.palette.muted
            },
            thumb_fill: tokens.palette.surface,
            thumb_ring: Color {
                a: 0.45,
                ..tokens.palette.muted
            },
            center_mark: Color {
                a: 0.3,
                ..tokens.palette.muted
            },
        },
        Status::Idle => Style {
            track: tokens.palette.tick,
            active: tokens.palette.accent,
            thumb_fill: tokens.palette.knob_face,
            thumb_ring: tokens.palette.accent,
            center_mark: tokens.palette.tick,
        },
        Status::Hovered | Status::Dragging => Style {
            track: tokens.palette.tick,
            active: tokens.palette.accent,
            thumb_fill: tokens.palette.knob_face,
            thumb_ring: tokens.palette.text,
            center_mark: tokens.palette.tick,
        },
    }
}

/// Snapshot passed to a Tier 3 [`FaderPainterFn`].
#[derive(Clone, Copy, Debug)]
pub struct FaderPaintState {
    pub value: f32,
    pub bipolar: bool,
    pub status: Status,
    pub metrics: FaderMetrics,
}

/// Tier 3 swappable fader painter function pointer. Zero-cost, `Copy`,
/// `PartialEq`, and compatible with [`canvas::Cache`].
pub type FaderPainterFn = fn(&mut canvas::Frame, Size, FaderPaintState, &Tokens, Style);

/// Builds a vertical fader with unipolar fill.
pub fn fader<Message, F>(
    value: f32,
    readout: impl Into<String>,
    name: impl Into<String>,
    height: f32,
    on_gesture: F,
) -> Fader<Message, F>
where
    Message: 'static,
    F: Fn(Gesture) -> Message + 'static,
{
    Fader {
        value: normalized(value),
        readout: readout.into(),
        name: name.into(),
        track_height: height.max(36.0),
        width: Length::Fill,
        bipolar: false,
        disabled: false,
        on_gesture,
        tokens: Tokens::DEFAULT,
        style: StyleFn::Default,
        painter: recessed_fader_painter,
        _message: PhantomData,
    }
}

enum StyleFn {
    Default,
    FnPtr(fn(&Tokens, Status) -> Style),
    Custom(Box<dyn Fn(&Tokens, Status) -> Style + 'static>),
}

/// Vertical fader widget builder.
pub struct Fader<Message, F> {
    value: f32,
    readout: String,
    name: String,
    track_height: f32,
    width: Length,
    bipolar: bool,
    disabled: bool,
    on_gesture: F,
    tokens: Tokens,
    style: StyleFn,
    painter: FaderPainterFn,
    _message: PhantomData<Message>,
}

impl<Message, F> Fader<Message, F>
where
    Message: 'static,
    F: Fn(Gesture) -> Message + 'static,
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

    pub fn painter(mut self, painter: FaderPainterFn) -> Self {
        self.painter = painter;
        self
    }

    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    pub fn bipolar(mut self, bipolar: bool) -> Self {
        self.bipolar = bipolar;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl<Message, F> From<Fader<Message, F>> for Element<'static, Message, iced::Theme, Renderer>
where
    Message: 'static,
    F: Fn(Gesture) -> Message + 'static,
{
    fn from(fader: Fader<Message, F>) -> Self {
        let tokens = fader.tokens;
        let readout = if fader.disabled {
            caption::value_disabled(fader.readout, &tokens)
        } else {
            caption::value(fader.readout, &tokens)
        };
        let label = if fader.disabled {
            caption::label_disabled(fader.name, &tokens)
        } else {
            caption::label(fader.name, &tokens)
        };
        let track_h = fader.track_height;
        let track_w = tokens.fader.width.max(16.0);
        let program = FaderTrack {
            value: fader.value,
            bipolar: fader.bipolar,
            disabled: fader.disabled,
            on_gesture: fader.on_gesture,
            tokens,
            style: fader.style,
            painter: fader.painter,
            _message: PhantomData,
        };
        let track = canvas::Canvas::new(program)
            .width(Length::Fixed(track_w))
            .height(Length::Fixed(track_h));

        column([readout, track.into(), label])
            .spacing(tokens.typography.caption_gap)
            .align_x(Horizontal::Center)
            .width(fader.width)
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

struct FaderTrack<Message, F> {
    value: f32,
    bipolar: bool,
    disabled: bool,
    on_gesture: F,
    tokens: Tokens,
    style: StyleFn,
    painter: FaderPainterFn,
    _message: PhantomData<Message>,
}

impl<Message, F> FaderTrack<Message, F> {
    fn resolved_style(&self, status: Status) -> Style {
        match &self.style {
            StyleFn::Default => default_style(&self.tokens, status),
            StyleFn::FnPtr(f) => f(&self.tokens, status),
            StyleFn::Custom(f) => f(&self.tokens, status),
        }
    }

    fn status(&self, hovered: bool, dragging: bool) -> Status {
        if self.disabled {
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
        let builtin = std::ptr::fn_addr_eq(self.painter, recessed_fader_painter as FaderPainterFn)
            || std::ptr::fn_addr_eq(self.painter, ring_fader_painter as FaderPainterFn);
        if !builtin {
            return true;
        }
        let prev = self.resolved_style(self.status(was_hovered, false));
        let next = self.resolved_style(self.status(now_hovered, false));
        prev != next
    }
}

#[derive(Clone, Copy)]
struct Drag {
    start_y: f32,
    last_y: f32,
    start_val: f32,
    fine: bool,
}

type ColorKey = [u32; 4];

fn color_key(c: Color) -> ColorKey {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintKey {
    val_q: u16,
    bipolar: bool,
    status: u8,
    painter: usize,
    track: ColorKey,
    active: ColorKey,
    thumb_fill: ColorKey,
    thumb_ring: ColorKey,
    center_mark: ColorKey,
}

#[doc(hidden)]
pub struct State {
    hovered: bool,
    drag: Option<Drag>,
    shift: bool,
    command: bool,
    last_click: Option<Click>,
    cache: Cache,
    painted: Cell<Option<PaintKey>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            hovered: false,
            drag: None,
            shift: false,
            command: false,
            last_click: None,
            cache: Cache::new(),
            painted: Cell::new(None),
        }
    }
}

impl<Message, F> canvas::Program<Message, iced::Theme, Renderer> for FaderTrack<Message, F>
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
        if self.disabled {
            if state.hovered || state.drag.is_some() {
                state.hovered = false;
                state.drag = None;
                return Some(canvas::Action::request_redraw());
            }
            return None;
        }
        let pad = self.tokens.fader.track_pad;
        match event {
            iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(mods)) => {
                let shift = mods.shift();
                state.command = mods.command();
                if let Some(drag) = state.drag.as_mut()
                    && drag.fine != shift
                {
                    let pos_y = cursor.position().map_or(drag.last_y, |p| p.y);
                    let travel = (bounds.height - pad * 2.0).max(20.0);
                    let rate = if drag.fine {
                        self.tokens.fine_per_px
                    } else {
                        1.0 / travel
                    };
                    let current =
                        (drag.start_val + (drag.start_y - pos_y) * rate).clamp(0.0, 1.0);
                    drag.start_val = current;
                    drag.start_y = pos_y;
                    drag.last_y = pos_y;
                    drag.fine = shift;
                }
                state.shift = shift;
                None
            }
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                ..
            }) if state.drag.is_some() => {
                state.drag = None;
                Some(canvas::Action::publish((self.on_gesture)(Gesture::Cancelled)).and_capture())
            }
            iced::Event::Window(iced::window::Event::Unfocused) => {
                state.shift = false;
                state.command = false;
                state.hovered = false;
                if state.drag.take().is_some() {
                    return Some(canvas::Action::publish((self.on_gesture)(Gesture::Ended)));
                }
                None
            }
            iced::Event::Window(iced::window::Event::Focused) => {
                state.shift = false;
                state.command = false;
                None
            }
            iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let pos = cursor.position().unwrap_or(*position);
                let hovered = bounds.contains(pos);
                if let Some(drag) = state.drag.as_mut() {
                    drag.last_y = pos.y;
                    let travel = (bounds.height - pad * 2.0).max(20.0);
                    let rate = if drag.fine {
                        self.tokens.fine_per_px
                    } else {
                        1.0 / travel
                    };
                    let next = (drag.start_val + (drag.start_y - pos.y) * rate).clamp(0.0, 1.0);
                    state.hovered = hovered;
                    return Some(
                        canvas::Action::publish((self.on_gesture)(Gesture::Changed(next)))
                            .and_capture(),
                    );
                }
                if state.hovered != hovered {
                    let was_hovered = state.hovered;
                    state.hovered = hovered;
                    if self.needs_hover_redraw(was_hovered, hovered) {
                        return Some(canvas::Action::request_redraw());
                    }
                }
                None
            }
            iced::Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hovered && state.drag.is_none() {
                    state.hovered = false;
                    if self.needs_hover_redraw(true, false) {
                        return Some(canvas::Action::request_redraw());
                    }
                }
                None
            }
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let pos = cursor.position_in(bounds)?;
                let global = cursor.position()?;
                let click = Click::new(pos, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                if state.command || click.kind() == Kind::Double {
                    state.drag = None;
                    return Some(
                        canvas::Action::publish((self.on_gesture)(Gesture::Reset)).and_capture(),
                    );
                }
                state.hovered = true;
                state.drag = Some(Drag {
                    start_y: global.y,
                    last_y: global.y,
                    start_val: self.value,
                    fine: state.shift,
                });
                Some(canvas::Action::publish((self.on_gesture)(Gesture::Started)).and_capture())
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.drag.is_some() =>
            {
                state.drag = None;
                state.hovered = cursor.position().is_some_and(|p| bounds.contains(p));
                Some(canvas::Action::publish((self.on_gesture)(Gesture::Ended)).and_capture())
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
        let status = self.status(state.hovered, state.drag.is_some());
        let style = self.resolved_style(status);
        let val = normalized(self.value);
        let val_q = (val * 1000.0).round() as u16;
        let key = PaintKey {
            val_q,
            bipolar: self.bipolar,
            status: status as u8,
            painter: self.painter as usize,
            track: color_key(style.track),
            active: color_key(style.active),
            thumb_fill: color_key(style.thumb_fill),
            thumb_ring: color_key(style.thumb_ring),
            center_mark: color_key(style.center_mark),
        };
        if state.painted.get() != Some(key) {
            state.cache.clear();
            state.painted.set(Some(key));
        }
        let paint_state = FaderPaintState {
            value: val,
            bipolar: self.bipolar,
            status,
            metrics: self.tokens.fader,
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
        if self.disabled {
            mouse::Interaction::None
        } else if state.drag.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::ResizingVertically
        } else {
            mouse::Interaction::None
        }
    }
}

/// Default Tier 3 recessed hardware fader painter: dark slotted groove, active
/// LED-style value bar, and a rounded rectangular hardware fader cap with a
/// center index line.
pub fn recessed_fader_painter(
    frame: &mut canvas::Frame,
    size: Size,
    state: FaderPaintState,
    tokens: &Tokens,
    style: Style,
) {
    let m = state.metrics;
    let cx = size.width * 0.5;
    let top = m.track_pad;
    let bottom = (size.height - m.track_pad).max(top + 1.0);
    let y_val = bottom - state.value * (bottom - top);

    // Recessed vertical groove.
    let slot_w = (m.track_width * 3.0).max(4.0);
    let slot_rect_pos = Point::new(cx - slot_w * 0.5, top - 1.5);
    let slot_rect_size = Size::new(slot_w, (bottom - top) + 3.0);
    let slot_r = slot_w * 0.5;
    frame.fill(
        &Path::rounded_rectangle(slot_rect_pos, slot_rect_size, Radius::new(slot_r)),
        tokens.palette.knob_hole,
    );
    frame.stroke(
        &Path::rounded_rectangle(slot_rect_pos, slot_rect_size, Radius::new(slot_r)),
        Stroke::default()
            .with_color(Color {
                a: style.track.a * 0.45,
                ..style.track
            })
            .with_width(0.8),
    );

    // Optional bipolar center tick marks outside the groove.
    if state.bipolar {
        let mid = (top + bottom) * 0.5;
        let tick_inner = slot_w * 0.5 + 2.0;
        let tick_outer = tick_inner + 3.5;
        for dir in [-1.0_f32, 1.0] {
            frame.stroke(
                &Path::line(
                    Point::new(cx + dir * tick_inner, mid),
                    Point::new(cx + dir * tick_outer, mid),
                ),
                Stroke::default()
                    .with_color(style.center_mark)
                    .with_width(1.0)
                    .with_line_cap(LineCap::Round),
            );
        }
    }

    // Active filled track segment inside the groove.
    let anchor_y = if state.bipolar {
        (top + bottom) * 0.5
    } else {
        bottom
    };
    if (y_val - anchor_y).abs() > 0.5 {
        frame.stroke(
            &Path::line(Point::new(cx, anchor_y), Point::new(cx, y_val)),
            Stroke::default()
                .with_color(style.active)
                .with_width(m.active_width.max(2.0))
                .with_line_cap(LineCap::Round),
        );
    }

    // Rounded rectangular hardware fader cap.
    let cap_w = (m.thumb_radius * 2.8).min(size.width - 4.0).max(12.0);
    let cap_h = (m.thumb_radius * 1.65).max(8.0);
    let cap_pos = Point::new(cx - cap_w * 0.5, y_val - cap_h * 0.5);
    let cap_size = Size::new(cap_w, cap_h);
    let cap_r = 2.5;

    // Subtle drop shadow under the cap.
    if tokens.palette.knob_shadow.a > 0.004 {
        frame.fill(
            &Path::rounded_rectangle(
                Point::new(cap_pos.x, cap_pos.y + 1.5),
                cap_size,
                Radius::new(cap_r),
            ),
            tokens.palette.knob_shadow,
        );
    }
    frame.fill(
        &Path::rounded_rectangle(cap_pos, cap_size, Radius::new(cap_r)),
        style.thumb_fill,
    );
    frame.stroke(
        &Path::rounded_rectangle(cap_pos, cap_size, Radius::new(cap_r)),
        Stroke::default()
            .with_color(style.thumb_ring)
            .with_width(m.thumb_stroke.min(1.4)),
    );

    // Center index line on the cap.
    let index_half = (cap_w * 0.30).max(2.5);
    frame.stroke(
        &Path::line(
            Point::new(cx - index_half, y_val),
            Point::new(cx + index_half, y_val),
        ),
        Stroke::default()
            .with_color(style.active)
            .with_width(1.3)
            .with_line_cap(LineCap::Round),
    );
}

/// Sleek minimal Tier 3 fader painter: crisp thin vertical track, accent fill
/// segment (unipolar or bipolar), and a circular ring thumb.
pub fn ring_fader_painter(
    frame: &mut canvas::Frame,
    size: Size,
    state: FaderPaintState,
    _tokens: &Tokens,
    style: Style,
) {
    let m = state.metrics;
    let cx = size.width * 0.5;
    let top = m.track_pad;
    let bottom = (size.height - m.track_pad).max(top + 1.0);
    let y_val = bottom - state.value * (bottom - top);

    // Background full track line.
    frame.stroke(
        &Path::line(Point::new(cx, top), Point::new(cx, bottom)),
        Stroke::default()
            .with_color(style.track)
            .with_width(m.track_width)
            .with_line_cap(LineCap::Round),
    );

    // Optional bipolar center tick.
    if state.bipolar {
        let mid = (top + bottom) * 0.5;
        frame.stroke(
            &Path::line(Point::new(cx - 4.0, mid), Point::new(cx + 4.0, mid)),
            Stroke::default()
                .with_color(style.center_mark)
                .with_width(1.0)
                .with_line_cap(LineCap::Round),
        );
    }

    // Active filled track segment.
    let anchor_y = if state.bipolar {
        (top + bottom) * 0.5
    } else {
        bottom
    };
    if (y_val - anchor_y).abs() > 0.5 {
        frame.stroke(
            &Path::line(Point::new(cx, anchor_y), Point::new(cx, y_val)),
            Stroke::default()
                .with_color(style.active)
                .with_width(m.active_width)
                .with_line_cap(LineCap::Round),
        );
    }

    // Circular ring thumb.
    let thumb = Point::new(cx, y_val);
    frame.fill(&Path::circle(thumb, m.thumb_radius), style.thumb_fill);
    frame.stroke(
        &Path::circle(thumb, (m.thumb_radius - 0.75).max(1.0)),
        Stroke::default()
            .with_color(style.thumb_ring)
            .with_width(m.thumb_stroke),
    );
}

#[cfg(test)]
mod tests {
    use nice_plug_iced::iced::keyboard::{self, Key, Modifiers, key::Named};
    use nice_plug_iced::iced::widget::canvas::Program;
    use nice_plug_iced::iced::{Event, Point, Rectangle, mouse, window};

    use super::*;

    fn track(value: f32, disabled: bool) -> FaderTrack<Gesture, fn(Gesture) -> Gesture> {
        FaderTrack {
            value,
            bipolar: false,
            disabled,
            on_gesture: |g| g,
            tokens: Tokens::DEFAULT,
            style: StyleFn::Default,
            painter: recessed_fader_painter,
            _message: PhantomData,
        }
    }

    fn bounds() -> Rectangle {
        Rectangle::new(Point::new(0.0, 0.0), Size::new(28.0, 100.0))
    }

    #[test]
    fn fader_builds_element_and_resolves_styles() {
        let _el: Element<'static, (), iced::Theme, Renderer> = fader(0.5, "50%", "Decay", 88.0, |_| ())
            .bipolar(true)
            .width(Length::Fixed(44.0))
            .painter(ring_fader_painter)
            .into();
        let idle = default_style(&Tokens::DEFAULT, Status::Idle);
        let dis = default_style(&Tokens::DEFAULT, Status::Disabled);
        assert_ne!(idle.active, dis.active);
    }

    #[test]
    fn drag_up_increases_value_and_release_ends_gesture() {
        let t = track(0.5, false);
        let b = bounds();
        let mut state = State::default();

        let press_pos = Point::new(14.0, 50.0);
        let act = t.update(
            &mut state,
            &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            b,
            mouse::Cursor::Available(press_pos),
        );
        assert!(act.is_some());
        assert!(state.drag.is_some());

        let move_pos = Point::new(14.0, 30.0);
        let act = t.update(
            &mut state,
            &Event::Mouse(mouse::Event::CursorMoved { position: move_pos }),
            b,
            mouse::Cursor::Available(move_pos),
        );
        assert!(act.is_some());

        let act = t.update(
            &mut state,
            &Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            b,
            mouse::Cursor::Available(move_pos),
        );
        assert!(act.is_some());
        assert!(state.drag.is_none());
    }

    #[test]
    fn escape_cancels_and_command_click_resets() {
        let t = track(0.4, false);
        let b = bounds();
        let mut state = State::default();

        // Start drag then press Escape.
        let p = Point::new(14.0, 50.0);
        t.update(
            &mut state,
            &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            b,
            mouse::Cursor::Available(p),
        );
        assert!(state.drag.is_some());
        let act = t.update(
            &mut state,
            &Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(Named::Escape),
                modified_key: Key::Named(Named::Escape),
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
                location: keyboard::Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat: false,
            }),
            b,
            mouse::Cursor::Available(p),
        );
        assert!(act.is_some());
        assert!(state.drag.is_none());

        // Command-click triggers reset without starting a drag.
        t.update(
            &mut state,
            &Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::COMMAND)),
            b,
            mouse::Cursor::Available(p),
        );
        let act = t.update(
            &mut state,
            &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            b,
            mouse::Cursor::Available(p),
        );
        assert!(act.is_some());
        assert!(state.drag.is_none());
    }

    #[test]
    fn disabled_fader_ignores_pointer_events() {
        let t = track(0.5, true);
        let b = bounds();
        let mut state = State::default();
        let p = Point::new(14.0, 50.0);
        assert!(
            t.update(
                &mut state,
                &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                b,
                mouse::Cursor::Available(p),
            )
            .is_none()
        );
        assert!(state.drag.is_none());
    }

    #[test]
    fn focus_loss_clears_modifiers_and_ends_drag() {
        let t = track(0.5, false);
        let b = bounds();
        let mut state = State::default();
        let p = Point::new(14.0, 50.0);

        t.update(
            &mut state,
            &Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::SHIFT)),
            b,
            mouse::Cursor::Available(p),
        );
        t.update(
            &mut state,
            &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            b,
            mouse::Cursor::Available(p),
        );
        assert!(state.drag.is_some());
        assert!(state.shift);

        let act = t.update(
            &mut state,
            &Event::Window(window::Event::Unfocused),
            b,
            mouse::Cursor::Unavailable,
        );
        assert!(act.is_some());
        assert!(state.drag.is_none());
        assert!(!state.shift);
        assert!(!state.command);
    }

    #[test]
    fn non_finite_value_sanitizes_to_zero() {
        assert_eq!(normalized(f32::NAN), 0.0);
        assert_eq!(normalized(f32::INFINITY), 0.0);
        assert_eq!(normalized(1.5), 1.0);
        assert_eq!(normalized(-0.2), 0.0);
    }
}
