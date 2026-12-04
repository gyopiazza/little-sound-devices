use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Rectangle, Renderer, Theme};

use crate::ui::{Color, Painter, Point, Rect};

use super::motion::Live;
use super::scene::{self, HAlign, VAlign};
use super::{MARK_HASH, Message, mix};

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
    Lines {
        width: f32,
        color: Color,
        segments: Vec<[f32; 4]>,
    },
    Text {
        x: f32,
        y: f32,
        size: f32,
        color: Color,
        text: String,
    },
}

fn color_bits(color: Color) -> u64 {
    u32::from_le_bytes([color.r, color.g, color.b, color.a]) as u64
}

pub(super) struct MarkPainter {
    pub(super) marks: Vec<Mark>,
    lines: Option<LineBatch>,
    pub(super) fingerprint: u64,
    /// Playhead. Kept out of `fingerprint` so a step does not repaint the cells.
    pub(super) overlay: Option<Mark>,
}

impl MarkPainter {
    pub(super) fn new(marks: Vec<Mark>) -> Self {
        Self {
            marks,
            lines: None,
            fingerprint: MARK_HASH,
            overlay: None,
        }
    }
}

impl Default for MarkPainter {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

struct LineBatch {
    width: f32,
    color: Color,
    segments: Vec<[f32; 4]>,
}

impl MarkPainter {
    pub(super) fn finish(&mut self) {
        self.flush_lines();
        self.fingerprint = hash_marks(&self.marks);
    }

    fn flush_lines(&mut self) {
        let Some(batch) = self.lines.take() else {
            return;
        };
        if batch.segments.is_empty() {
            return;
        }
        self.marks.push(Mark::Lines {
            width: batch.width,
            color: batch.color,
            segments: batch.segments,
        });
    }
}

impl Painter for MarkPainter {
    fn fill(&mut self, rect: Rect, radius: f32, color: Color) {
        self.flush_lines();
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

    fn line(&mut self, from: Point, to: Point, width: f32, color: Color) {
        let same = self
            .lines
            .as_ref()
            .is_some_and(|batch| batch.width == width && batch.color == color);
        if !same {
            self.flush_lines();
            self.lines = Some(LineBatch {
                width,
                color,
                // The waveform is 512 columns. One allocation covers it.
                segments: Vec::with_capacity(512),
            });
        }
        if let Some(batch) = self.lines.as_mut() {
            batch.segments.push([from.x, from.y, to.x, to.y]);
        }
    }

    fn text_centered(&mut self, at: Point, text_value: &str, size: f32, color: Color) {
        self.flush_lines();
        self.marks.push(Mark::Text {
            x: at.x,
            y: at.y,
            size,
            color,
            text: text_value.to_owned(),
        });
    }

    fn highlight(&mut self, rect: Rect, radius: f32, color: Color) {
        self.flush_lines();
        let (w, h) = (rect.width(), rect.height());
        if w < 0.5 || h < 0.5 {
            return;
        }
        self.overlay = Some(Mark::Fill {
            x: rect.left(),
            y: rect.top(),
            w,
            h,
            radius,
            color,
        });
    }
}

pub(super) struct Marks {
    marks: Vec<Mark>,
    overlay: Option<Mark>,
    virtual_w: f32,
    id: Option<u32>,
    fingerprint: u64,
    /// Uncached playhead. Present while this canvas was opened with `animate_*`.
    live: Option<Live>,
}

#[derive(Default)]
pub(super) struct MarksState {
    armed: bool,
    fingerprint: Cell<u64>,
    /// Slice card under the pointer. The page is not rebuilt for this.
    hover: Option<usize>,
    /// Click flash. It eases from above the hover lift down to the hover lift.
    flash: Option<Flash>,
}

struct Flash {
    card: usize,
    started: Instant,
}

/// How far a hovered slice card moves toward white.
const HOVER_LIFT: f32 = 0.10;
/// Where a click starts. Brighter than [`HOVER_LIFT`], then it eases back.
const PRESS_LIFT: f32 = 0.24;
const FLASH_DURATION: Duration = Duration::from_millis(180);

pub(super) fn marks_canvas(
    marks: Vec<Mark>,
    overlay: Option<Mark>,
    virtual_w: f32,
    id: Option<u32>,
    fingerprint: u64,
    live: Option<Live>,
) -> canvas::Canvas<Marks, Message, Theme, Renderer> {
    iced::widget::canvas(Marks {
        marks,
        overlay,
        virtual_w,
        id,
        fingerprint,
        live,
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
        match event {
            iced::Event::Mouse(iced::mouse::Event::CursorMoved { .. }) => {
                let hover = card_at(&self.marks, self.virtual_w, bounds, cursor);
                if state.hover == hover {
                    return None;
                }
                state.hover = hover;
                Some(canvas::Action::request_redraw())
            }
            iced::Event::Mouse(iced::mouse::Event::CursorLeft) => {
                if state.hover.is_none() {
                    return None;
                }
                state.hover = None;
                Some(canvas::Action::request_redraw())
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
                if let Some(card) = card_at(&self.marks, self.virtual_w, bounds, cursor) {
                    state.hover = Some(card);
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
                let x = unscale_x(self.virtual_w, bounds.width, position.x - bounds.x);
                let y = position.y - bounds.y;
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
                // NextFrame, not a timed request. The shell drops a timed
                // request when nothing else is already drawing.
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
        // The fingerprint counts structural changes, not frames.
        let changed = state.fingerprint.get() != self.fingerprint;
        if changed {
            state.fingerprint.set(self.fingerprint);
            super::COUNTERS.misses.fetch_add(1, Ordering::Relaxed);
        } else {
            super::COUNTERS.hits.fetch_add(1, Ordering::Relaxed);
        }
        // Waveform and lanes are opened with `animate_*`. They stay in the
        // quad batch. A retained texture and a cached mesh were both slower
        // on this window: the texture raised CPU, and the mesh dropped frames.
        let now = Instant::now();
        if self.live.is_some() {
            record_marks(&self.marks, self.virtual_w, bounds, state, now);
            if let Some(live) = &self.live {
                super::motion::record(bounds, live);
            }
            return Vec::new();
        }
        record_marks(&self.marks, self.virtual_w, bounds, state, now);
        // Stopped canvases keep the highlight from the last structural wake.
        if let Some(overlay) = &self.overlay {
            record_marks(
                std::slice::from_ref(overlay),
                self.virtual_w,
                bounds,
                state,
                now,
            );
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

fn hash_marks(marks: &[Mark]) -> u64 {
    marks
        .iter()
        .fold(MARK_HASH, |hash, mark| hash_mark(hash, mark))
}

fn hash_mark(mut hash: u64, mark: &Mark) -> u64 {
    match mark {
        Mark::Fill {
            x,
            y,
            w,
            h,
            radius,
            color,
        } => {
            hash = mix(hash, 1);
            hash = mix(hash, x.to_bits() as u64);
            hash = mix(hash, y.to_bits() as u64);
            hash = mix(hash, w.to_bits() as u64);
            hash = mix(hash, h.to_bits() as u64);
            hash = mix(hash, radius.to_bits() as u64);
            mix(hash, color_bits(*color))
        }
        Mark::Lines {
            width,
            color,
            segments,
        } => {
            hash = mix(hash, 2);
            hash = mix(hash, width.to_bits() as u64);
            hash = mix(hash, color_bits(*color));
            for segment in segments {
                for value in segment {
                    hash = mix(hash, value.to_bits() as u64);
                }
            }
            hash
        }
        Mark::Text {
            x,
            y,
            size,
            color,
            text,
        } => {
            hash = mix(hash, 3);
            hash = mix(hash, x.to_bits() as u64);
            hash = mix(hash, y.to_bits() as u64);
            hash = mix(hash, size.to_bits() as u64);
            hash = mix(hash, color_bits(*color));
            for byte in text.bytes() {
                hash = mix(hash, byte as u64);
            }
            hash
        }
    }
}

fn is_slice_card(radius: f32) -> bool {
    (radius - crate::editor::SLICE_RADIUS).abs() < 0.01
}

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
    let mut index = 0usize;
    for mark in marks {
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
        if !is_slice_card(*radius) {
            continue;
        }
        if x >= *left && x <= *left + *w && y >= *top && y <= *top + *h {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn cell_lift(card: usize, hover: Option<usize>, flash: Option<&Flash>, now: Instant) -> f32 {
    let elapsed = flash.and_then(|flash| {
        (flash.card == card).then(|| now.saturating_duration_since(flash.started))
    });
    cell_lift_at(hover == Some(card), elapsed)
}

fn cell_lift_at(hovered: bool, flash_elapsed: Option<Duration>) -> f32 {
    let Some(elapsed) = flash_elapsed else {
        return if hovered { HOVER_LIFT } else { 0.0 };
    };
    let t = (elapsed.as_secs_f32() / FLASH_DURATION.as_secs_f32()).clamp(0.0, 1.0);
    // Ease out so the flash spends its time settling on the hover color.
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    let target = if hovered { HOVER_LIFT } else { 0.0 };
    PRESS_LIFT + (target - PRESS_LIFT) * eased
}

fn record_marks(
    marks: &[Mark],
    virtual_w: f32,
    bounds: Rectangle,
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
                if is_slice_card(*radius) {
                    let lift = cell_lift(card, state.hover, state.flash.as_ref(), now);
                    if lift > 0.0 {
                        color = color.lift(lift);
                    }
                    card += 1;
                }
                let x = bounds.x + scale_x(virtual_w, bounds.width, *x);
                let w = scale_x(virtual_w, bounds.width, *w);
                scene::quad(x, bounds.y + *y, w, *h, *radius, color);
            }
            Mark::Lines {
                width,
                color,
                segments,
            } => {
                for segment in segments {
                    let x1 = bounds.x + scale_x(virtual_w, bounds.width, segment[0]);
                    let y1 = bounds.y + segment[1];
                    let x2 = bounds.x + scale_x(virtual_w, bounds.width, segment[2]);
                    let y2 = bounds.y + segment[3];
                    record_stroke(x1, y1, x2, y2, *width, *color);
                }
            }
            Mark::Text {
                x,
                y,
                size,
                color,
                text,
            } => {
                scene::text(
                    bounds.x + scale_x(virtual_w, bounds.width, *x),
                    bounds.y + *y,
                    bounds.width,
                    *size,
                    *color,
                    HAlign::Center,
                    VAlign::Middle,
                    1.0,
                    text,
                );
            }
        }
    }
}

fn record_stroke(x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Color) {
    let width = width.max(1.0);
    let dx = (x2 - x1).abs();
    let dy = (y2 - y1).abs();
    if dx < 0.5 {
        let h = dy.max(width);
        scene::quad(x1 - width * 0.5, y1.min(y2), width, h, 0.0, color);
    } else if dy < 0.5 {
        let w = dx.max(width);
        scene::quad(x1.min(x2), y1 - width * 0.5, w, width, 0.0, color);
    } else {
        scene::quad(
            x1.min(x2),
            y1.min(y2),
            dx.max(width),
            dy.max(width),
            0.0,
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{FLASH_DURATION, HOVER_LIFT, PRESS_LIFT, card_at, cell_lift_at};
    use crate::editor::SLICE_RADIUS;
    use crate::ui::Color;

    use super::Mark;

    #[test]
    fn a_click_starts_brighter_than_hover_and_settles_on_it() {
        assert!((cell_lift_at(true, Some(std::time::Duration::ZERO)) - PRESS_LIFT).abs() < 1.0e-4);
        assert!(PRESS_LIFT > HOVER_LIFT);
        let mid = cell_lift_at(true, Some(FLASH_DURATION / 2));
        assert!(mid < PRESS_LIFT && mid > HOVER_LIFT);
        let end = cell_lift_at(true, Some(FLASH_DURATION));
        assert!((end - HOVER_LIFT).abs() < 1.0e-4);
        assert_eq!(cell_lift_at(true, None), HOVER_LIFT);
        assert_eq!(cell_lift_at(false, None), 0.0);
        assert!((cell_lift_at(false, Some(FLASH_DURATION)) - 0.0).abs() < 1.0e-4);
    }

    #[test]
    fn the_pointer_hits_a_slice_card_and_misses_the_well() {
        let marks = vec![
            Mark::Fill {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 112.0,
                radius: 4.0,
                color: Color::rgb(22, 24, 28),
            },
            Mark::Fill {
                x: 4.0,
                y: 6.0,
                w: 90.0,
                h: 100.0,
                radius: SLICE_RADIUS,
                color: Color::rgb(42, 41, 46),
            },
            Mark::Fill {
                x: 102.0,
                y: 6.0,
                w: 90.0,
                h: 100.0,
                radius: SLICE_RADIUS,
                color: Color::rgb(96, 170, 236),
            },
        ];
        let bounds = nice_plug_iced::iced::Rectangle {
            x: 10.0,
            y: 20.0,
            width: 200.0,
            height: 112.0,
        };
        let at = |x: f32, y: f32| {
            card_at(
                &marks,
                200.0,
                bounds,
                nice_plug_iced::iced::mouse::Cursor::Available(nice_plug_iced::iced::Point::new(
                    x, y,
                )),
            )
        };
        assert_eq!(at(20.0, 40.0), Some(0));
        assert_eq!(at(130.0, 40.0), Some(1));
        assert_eq!(at(109.0, 40.0), None);
        assert_eq!(at(10.0, 20.0), None);
    }
}
