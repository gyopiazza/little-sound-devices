//! Batched marks canvas for the interactive keyboard well and step sequencer lane.

use std::time::{Duration, Instant};

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Rectangle, Renderer, Theme};
use ui::core::scene::{self, HAlign, VAlign};

use crate::ui::{Color, Painter, Point, Rect};

use super::motion::Live;
use super::{Message, ui_color};

pub(super) fn scale_x(virtual_w: f32, bounds_w: f32, x: f32) -> f32 {
    if virtual_w > 0.0 {
        x * bounds_w / virtual_w
    } else {
        x
    }
}

pub(super) fn unscale_x(virtual_w: f32, bounds_w: f32, local_x: f32) -> f32 {
    if bounds_w > 0.0 {
        local_x * virtual_w / bounds_w
    } else {
        local_x
    }
}

#[derive(Clone)]
pub(super) enum Mark {
    Fill {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: Color,
    },
    Text {
        x: f32,
        y: f32,
        size: f32,
        color: Color,
        text: String,
    },
}

pub(super) struct MarkPainter {
    pub(super) marks: Vec<Mark>,
}

impl MarkPainter {
    pub(super) fn new() -> Self {
        Self { marks: Vec::new() }
    }
}

impl Painter for MarkPainter {
    fn fill(&mut self, rect: Rect, radius: f32, color: Color) {
        let (w, h) = (rect.width(), rect.height());
        if w < 0.5 || h < 0.5 {
            return;
        }
        self.marks.push(Mark::Fill {
            x: rect.left(),
            y: rect.top(),
            w,
            h,
            radius,
            color,
        });
    }

    fn text_centered(&mut self, at: Point, text_value: &str, size: f32, color: Color) {
        self.marks.push(Mark::Text {
            x: at.x,
            y: at.y,
            size,
            color,
            text: text_value.to_owned(),
        });
    }
}

pub(super) struct Marks {
    marks: Vec<Mark>,
    virtual_w: f32,
    id: Option<u32>,
    live: Option<Live>,
    hint: Option<&'static str>,
    hover_tag: u64,
}

#[derive(Default)]
pub(super) struct MarksState {
    armed: bool,
    hover: Option<usize>,
    flash: Option<Flash>,
    published_hint: Option<&'static str>,
}

struct Flash {
    card: usize,
    started: Instant,
}

const HOVER_LIFT: f32 = 0.09;
const PRESS_LIFT: f32 = 0.22;
const FLASH_DURATION: Duration = Duration::from_millis(160);

pub(super) fn marks_canvas(
    marks: Vec<Mark>,
    virtual_w: f32,
    id: Option<u32>,
    live: Option<Live>,
    hint: Option<&'static str>,
    hover_tag: u64,
) -> canvas::Canvas<Marks, Message, Theme, Renderer> {
    iced::widget::canvas(Marks {
        marks,
        virtual_w,
        id,
        live,
        hint,
        hover_tag,
    })
}

impl canvas::Program<Message, Theme, Renderer> for Marks {
    type State = MarksState;

    fn update(
        &self,
        state: &mut MarksState,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let Some(id) = self.id else {
            return None;
        };
        let cursor = cursor.land();
        let content = content_bounds(bounds, self.live.as_ref());
        match event {
            iced::Event::Mouse(iced::mouse::Event::CursorMoved { .. }) => {
                let hover = card_at(&self.marks, self.virtual_w, content, cursor);
                let hover_changed = state.hover != hover;
                state.hover = hover;
                let next_hint = if cursor.is_over(bounds) {
                    self.hint
                } else {
                    None
                };
                if state.published_hint != next_hint {
                    state.published_hint = next_hint;
                    let msg = match next_hint {
                        Some(hint) => Message::HoverEnter {
                            tag: self.hover_tag,
                            hint,
                        },
                        None => Message::HoverExit {
                            tag: self.hover_tag,
                        },
                    };
                    return Some(canvas::Action::publish(msg));
                }
                if hover_changed {
                    Some(canvas::Action::request_redraw())
                } else {
                    None
                }
            }
            iced::Event::Mouse(iced::mouse::Event::CursorLeft) => {
                let had_hover = state.hover.is_some();
                state.hover = None;
                if state.published_hint.take().is_some() {
                    return Some(canvas::Action::publish(Message::HoverExit {
                        tag: self.hover_tag,
                    }));
                }
                if had_hover {
                    Some(canvas::Action::request_redraw())
                } else {
                    None
                }
            }
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
                let inside = cursor
                    .position()
                    .is_some_and(|point| bounds.contains(point));
                if !inside {
                    state.armed = false;
                    return None;
                }
                state.armed = true;
                let hover = card_at(&self.marks, self.virtual_w, content, cursor);
                state.hover = hover;
                if let Some(card) = hover {
                    state.flash = Some(Flash {
                        card,
                        started: Instant::now(),
                    });
                }
                Some(canvas::Action::request_redraw().and_capture())
            }
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left))
                if state.armed =>
            {
                state.armed = false;
                let Some(position) = cursor.position() else {
                    return Some(canvas::Action::capture());
                };
                let x = unscale_x(self.virtual_w, content.width, position.x - content.x);
                let y = position.y - content.y;
                Some(canvas::Action::publish(Message::Canvas { id, x, y }).and_capture())
            }
            iced::Event::Window(iced::window::Event::RedrawRequested(_)) => {
                let Some(flash) = &state.flash else {
                    return None;
                };
                if flash.started.elapsed() >= FLASH_DURATION {
                    state.flash = None;
                    return None;
                }
                Some(canvas::Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &MarksState,
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let now = Instant::now();
        let content = content_bounds(bounds, self.live.as_ref());
        record_marks(&self.marks, self.virtual_w, bounds, content, state, now);
        if let Some(live) = &self.live {
            super::motion::record(content, live);
        }
        Vec::new()
    }

    fn mouse_interaction(
        &self,
        _state: &MarksState,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> iced::mouse::Interaction {
        if self.id.is_some() && cursor.is_over(bounds) {
            iced::mouse::Interaction::Pointer
        } else {
            iced::mouse::Interaction::default()
        }
    }
}

fn is_interactive_card(radius: f32) -> bool {
    (radius - crate::editor::KEY_RADIUS).abs() < 0.01
        || (radius - crate::editor::KEY_RADIUS * 0.75).abs() < 0.01
        || (radius - crate::editor::LANE_CELL_RADIUS).abs() < 0.01
}

/// Find the topmost interactive card under the cursor (iterating in reverse so
/// overlapping black keys win over white keys).
fn card_at(
    marks: &[Mark],
    virtual_w: f32,
    bounds: Rectangle,
    cursor: iced::mouse::Cursor,
) -> Option<usize> {
    let position = cursor.position()?;
    if !bounds.contains(position) {
        return None;
    }
    let x = unscale_x(virtual_w, bounds.width, position.x - bounds.x);
    let y = position.y - bounds.y;

    let mut total_cards = 0usize;
    for mark in marks {
        if let Mark::Fill { radius, .. } = mark
            && is_interactive_card(*radius)
        {
            total_cards += 1;
        }
    }
    let mut index = total_cards;
    for mark in marks.iter().rev() {
        let Mark::Fill {
            x: left,
            y: top,
            w,
            h,
            radius,
            ..
        } = mark
        else {
            continue;
        };
        if !is_interactive_card(*radius) {
            continue;
        }
        index -= 1;
        if x >= *left && x <= *left + *w && y >= *top && y <= *top + *h {
            return Some(index);
        }
    }
    None
}

fn cell_lift(card: usize, hover: Option<usize>, flash: Option<&Flash>, now: Instant) -> f32 {
    let elapsed = flash.and_then(|flash| {
        (flash.card == card).then(|| now.saturating_duration_since(flash.started))
    });
    let Some(elapsed) = elapsed else {
        return if hover == Some(card) { HOVER_LIFT } else { 0.0 };
    };
    let t = (elapsed.as_secs_f32() / FLASH_DURATION.as_secs_f32()).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    let target = if hover == Some(card) { HOVER_LIFT } else { 0.0 };
    PRESS_LIFT + (target - PRESS_LIFT) * eased
}

fn content_bounds(bounds: Rectangle, live: Option<&Live>) -> Rectangle {
    let pad = match live {
        Some(Live::Keys { .. }) => crate::editor::KEYS_PAD,
        Some(Live::Steps { .. }) => crate::editor::LANE_PAD,
        None => return bounds,
    };
    Rectangle {
        x: bounds.x + pad,
        y: bounds.y,
        width: (bounds.width - pad * 2.0).max(1.0),
        height: bounds.height,
    }
}

fn record_marks(
    marks: &[Mark],
    virtual_w: f32,
    bounds: Rectangle,
    content: Rectangle,
    state: &MarksState,
    now: Instant,
) {
    let mut card = 0usize;
    for mark in marks {
        match mark {
            Mark::Fill {
                x,
                y,
                w,
                h,
                radius,
                color,
            } => {
                let mut color = *color;
                let interactive = is_interactive_card(*radius);
                let well = !interactive && x.abs() < 0.01 && (*w - virtual_w).abs() < 0.01;
                if interactive {
                    let lift = cell_lift(card, state.hover, state.flash.as_ref(), now);
                    if lift > 0.0 {
                        color = color.lift(lift);
                    }
                    card += 1;
                }
                let target = if well { bounds } else { content };
                let x = target.x + scale_x(virtual_w, target.width, *x);
                let w = scale_x(virtual_w, target.width, *w);
                scene::quad(x, target.y + *y, w, *h, *radius, ui_color(color));
            }
            Mark::Text {
                x,
                y,
                size,
                color,
                text,
            } => {
                scene::text_weighted(
                    content.x + scale_x(virtual_w, content.width, *x),
                    content.y + *y,
                    content.width,
                    *size,
                    ui_color(*color),
                    HAlign::Center,
                    VAlign::Middle,
                    1.0,
                    scene::TextWeight::Bold,
                    text,
                );
            }
        }
    }
}
