use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Rectangle, Renderer, Theme};
use ui::core::scene::{self, HAlign, VAlign};

use crate::ui::{BadgeIcon, Color, Painter, Point, Rect};

use super::motion::Live;
use super::{MARK_HASH, Message, icons, mix, ui_color};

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
    /// Hover button on slice card `card`. Hidden unless that card is hovered.
    /// `x` and `w` are in the virtual width, `y` and `h` in points.
    Badge {
        card: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        icon: BadgeIcon,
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

    fn badge(&mut self, card: usize, hit: Rect, icon: BadgeIcon) {
        self.flush_lines();
        self.marks.push(Mark::Badge {
            card,
            x: hit.left(),
            y: hit.top(),
            w: hit.width(),
            h: hit.height(),
            icon,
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
    hint: Option<&'static str>,
    hover_tag: u64,
}

#[derive(Default)]
pub(super) struct MarksState {
    armed: bool,
    fingerprint: Cell<u64>,
    /// Slice card under the pointer. The page is not rebuilt for this.
    hover: Option<usize>,
    /// Index in `marks` of the badge under the pointer, if any.
    hot_badge: Option<usize>,
    /// Click flash. It eases from above the hover lift down to the hover lift.
    flash: Option<Flash>,
    /// Last hover hint published by this canvas, so we only emit a message when
    /// the hovered region or badge hint changes.
    published_hint: Option<&'static str>,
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

/// Badge disc diameter, in points. Even integer so `cx - half` stays on the
/// pixel grid and the circular quad and vector glyph share one exact center.
const BADGE_SIZE: f32 = 16.0;
const BADGE_GLYPH: f32 = 13.0;
const BADGE_FILL: Color = Color::rgba(14, 15, 18, 210);
const BADGE_FILL_HOT: Color = Color::rgba(236, 236, 240, 245);
const BADGE_INK: Color = Color::rgb(220, 222, 228);
const BADGE_INK_HOT: Color = Color::rgb(18, 19, 22);

#[allow(clippy::too_many_arguments)]
pub(super) fn marks_canvas(
    marks: Vec<Mark>,
    overlay: Option<Mark>,
    virtual_w: f32,
    id: Option<u32>,
    fingerprint: u64,
    live: Option<Live>,
    hint: Option<&'static str>,
    hover_tag: u64,
) -> canvas::Canvas<Marks, Message, Theme, Renderer> {
    iced::widget::canvas(Marks {
        marks,
        overlay,
        virtual_w,
        id,
        fingerprint,
        live,
        hint,
        hover_tag,
    })
}

fn badge_hint(icon: BadgeIcon) -> &'static str {
    match icon {
        BadgeIcon::Lock => "Unlock Slice — Release this pinned slice so it can change",
        BadgeIcon::Unlock => "Lock Slice — Pin this slice to its lane",
        BadgeIcon::Exclude => "Exclude Slice — Remove this slice from the active selection",
        BadgeIcon::Restore => "Restore Slice — Include this slice back in the active selection",
    }
}

impl Marks {
    fn resolve_hint(
        &self,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
        hot_badge: Option<usize>,
    ) -> Option<&'static str> {
        if let Some(mark_index) = hot_badge
            && let Some(Mark::Badge { icon, .. }) = self.marks.get(mark_index)
        {
            return Some(badge_hint(*icon));
        }
        if cursor.is_over(bounds) {
            self.hint
        } else {
            None
        }
    }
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
                let (hover, hot_badge) =
                    pointer_target(&self.marks, self.virtual_w, content, cursor, state.hover);
                let hover_changed = state.hover != hover || state.hot_badge != hot_badge;
                state.hover = hover;
                state.hot_badge = hot_badge;
                let next_hint = self.resolve_hint(bounds, cursor, hot_badge);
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
                let had_hover = state.hover.is_some() || state.hot_badge.is_some();
                state.hover = None;
                state.hot_badge = None;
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
                let (hover, hot_badge) =
                    pointer_target(&self.marks, self.virtual_w, content, cursor, state.hover);
                state.hover = hover;
                state.hot_badge = hot_badge;
                // A badge press is not a preview, so the card does not flash.
                if let Some(card) = hover
                    && hot_badge.is_none()
                {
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
        let content = content_bounds(bounds, self.live.as_ref());
        if self.live.is_some() {
            record_marks(&self.marks, self.virtual_w, bounds, content, state, now);
            if let Some(live) = &self.live {
                super::motion::record(content, live);
            }
            return Vec::new();
        }
        record_marks(&self.marks, self.virtual_w, bounds, content, state, now);
        // Stopped canvases keep the highlight from the last structural wake.
        if let Some(overlay) = &self.overlay {
            record_marks(
                std::slice::from_ref(overlay),
                self.virtual_w,
                bounds,
                content,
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
        Mark::Badge {
            card,
            x,
            y,
            w,
            h,
            icon,
        } => {
            hash = mix(hash, 4);
            hash = mix(hash, *card as u64);
            hash = mix(hash, x.to_bits() as u64);
            hash = mix(hash, y.to_bits() as u64);
            hash = mix(hash, w.to_bits() as u64);
            hash = mix(hash, h.to_bits() as u64);
            mix(hash, *icon as u64)
        }
    }
}

fn is_interactive_card(radius: f32) -> bool {
    (radius - crate::editor::SLICE_RADIUS).abs() < 0.01
        || (radius - crate::editor::LANE_CELL_RADIUS).abs() < 0.01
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
        if !is_interactive_card(*radius) {
            continue;
        }
        if x >= *left && x <= *left + *w && y >= *top && y <= *top + *h {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// Badge mark index on slice card `card` that contains the cursor, if any.
fn badge_at(
    marks: &[Mark],
    card: usize,
    virtual_w: f32,
    bounds: Rectangle,
    cursor: iced::mouse::Cursor,
) -> Option<usize> {
    let position = cursor.position()?;
    let px = unscale_x(virtual_w, bounds.width, position.x - bounds.x);
    let py = position.y - bounds.y;
    marks.iter().enumerate().find_map(|(index, mark)| match mark {
        Mark::Badge {
            card: owner,
            x,
            y,
            w,
            h,
            ..
        } if *owner == card && px >= *x && px <= *x + *w && py >= *y && py <= *y + *h => {
            Some(index)
        }
        _ => None,
    })
}

/// Card under the pointer and the mark index of any badge under the pointer.
/// A badge centered on a narrow card hangs past its edges; while the pointer
/// stays on it, the card that showed it keeps the hover.
fn pointer_target(
    marks: &[Mark],
    virtual_w: f32,
    bounds: Rectangle,
    cursor: iced::mouse::Cursor,
    current: Option<usize>,
) -> (Option<usize>, Option<usize>) {
    if let Some(card) = current
        && let Some(badge) = badge_at(marks, card, virtual_w, bounds, cursor)
    {
        return (Some(card), Some(badge));
    }
    let hover = card_at(marks, virtual_w, bounds, cursor);
    let badge = hover.and_then(|card| badge_at(marks, card, virtual_w, bounds, cursor));
    (hover, badge)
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

/// Waveform cards and lane cells sit inside a uniform point inset from all
/// four edges of their well. The well background itself still spans `bounds`.
fn content_bounds(bounds: Rectangle, live: Option<&Live>) -> Rectangle {
    let pad = match live {
        Some(Live::Wave { .. }) => crate::editor::WAVE_PAD,
        Some(Live::Lane { .. }) => crate::editor::LANE_PAD,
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
    for (mark_index, mark) in marks.iter().enumerate() {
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
                let well = !interactive
                    && x.abs() < 0.01
                    && (*w - virtual_w).abs() < 0.01;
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
            Mark::Lines {
                width,
                color,
                segments,
            } => {
                for segment in segments {
                    let x1 = content.x + scale_x(virtual_w, content.width, segment[0]);
                    let y1 = content.y + segment[1];
                    let x2 = content.x + scale_x(virtual_w, content.width, segment[2]);
                    let y2 = content.y + segment[3];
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
                scene::text_weighted(
                    content.x + scale_x(virtual_w, content.width, *x),
                    content.y + *y,
                    content.width,
                    *size,
                    ui_color(*color),
                    HAlign::Center,
                    VAlign::Middle,
                    1.0,
                    scene::TextWeight::Medium,
                    text,
                );
            }
            Mark::Badge {
                card: owner,
                x,
                y,
                w,
                h,
                icon,
            } => {
                // Locked badges stay visible even when not hovered so the user
                // can see at a glance which slices are pinned.
                let visible = *icon == BadgeIcon::Lock || state.hover == Some(*owner);
                if !visible {
                    continue;
                }
                let cx = (content.x + scale_x(virtual_w, content.width, *x + *w * 0.5)).round();
                let cy = (content.y + *y + *h * 0.5).round();
                let (fill, ink) = if state.hot_badge == Some(mark_index) {
                    (BADGE_FILL_HOT, BADGE_INK_HOT)
                } else {
                    (BADGE_FILL, BADGE_INK)
                };
                let half = BADGE_SIZE * 0.5;
                scene::quad(cx - half, cy - half, BADGE_SIZE, BADGE_SIZE, half, ui_color(fill));
                record_badge_glyph(cx, cy, *icon, ink);
            }
        }
    }
}

/// Paints a Phosphor badge glyph centered on the circular badge disc.
fn record_badge_glyph(cx: f32, cy: f32, icon: BadgeIcon, ink: Color) {
    scene::icon(cx, cy, BADGE_GLYPH * 0.86, icons::badge(icon), ui_color(ink));
}

fn record_stroke(x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Color) {
    let width = width.max(1.0);
    let dx = (x2 - x1).abs();
    let dy = (y2 - y1).abs();
    let color = ui_color(color);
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
    use super::{FLASH_DURATION, HOVER_LIFT, PRESS_LIFT, card_at, cell_lift_at, pointer_target};
    use crate::editor::SLICE_RADIUS;
    use crate::ui::{BadgeIcon, Color};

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

    #[test]
    fn the_pointer_hits_a_lane_cell_and_misses_the_well() {
        let marks = vec![
            Mark::Fill {
                x: 0.0,
                y: 0.0,
                w: 160.0,
                h: crate::editor::LANE_HEIGHT,
                radius: crate::editor::LANE_WELL_RADIUS,
                color: crate::editor::WAVE_WELL,
            },
            Mark::Fill {
                x: 0.0,
                y: crate::editor::LANE_PAD,
                w: 78.0,
                h: crate::editor::LANE_HEIGHT - crate::editor::LANE_PAD * 2.0,
                radius: crate::editor::LANE_CELL_RADIUS,
                color: Color::rgb(37, 37, 41),
            },
            Mark::Fill {
                x: 82.0,
                y: crate::editor::LANE_PAD,
                w: 78.0,
                h: crate::editor::LANE_HEIGHT - crate::editor::LANE_PAD * 2.0,
                radius: crate::editor::LANE_CELL_RADIUS,
                color: Color::rgb(232, 168, 74),
            },
        ];
        let bounds = nice_plug_iced::iced::Rectangle {
            x: 10.0,
            y: 20.0,
            width: 160.0,
            height: crate::editor::LANE_HEIGHT,
        };
        let at = |x: f32, y: f32| {
            card_at(
                &marks,
                160.0,
                bounds,
                nice_plug_iced::iced::mouse::Cursor::Available(nice_plug_iced::iced::Point::new(
                    x, y,
                )),
            )
        };
        assert_eq!(at(25.0, 35.0), Some(0));
        assert_eq!(at(120.0, 35.0), Some(1));
        assert_eq!(at(90.0, 35.0), None);
        assert_eq!(at(25.0, 21.0), None);
    }

    #[test]
    fn hovering_a_badge_marks_it_hot_and_keeps_narrow_card_hover() {
        let marks = vec![
            Mark::Fill {
                x: 4.0,
                y: 6.0,
                w: 8.0,
                h: 100.0,
                radius: SLICE_RADIUS,
                color: Color::rgb(42, 41, 46),
            },
            Mark::Fill {
                x: 14.0,
                y: 6.0,
                w: 90.0,
                h: 100.0,
                radius: SLICE_RADIUS,
                color: Color::rgb(96, 170, 236),
            },
            Mark::Badge {
                card: 0,
                x: -2.0,
                y: 9.0,
                w: 20.0,
                h: 20.0,
                icon: BadgeIcon::Exclude,
            },
            Mark::Badge {
                card: 1,
                x: 81.0,
                y: 9.0,
                w: 20.0,
                h: 20.0,
                icon: BadgeIcon::Exclude,
            },
        ];
        let bounds = nice_plug_iced::iced::Rectangle {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 112.0,
        };
        let target = |x: f32, y: f32, current: Option<usize>| {
            pointer_target(
                &marks,
                200.0,
                bounds,
                nice_plug_iced::iced::mouse::Cursor::Available(nice_plug_iced::iced::Point::new(
                    x, y,
                )),
                current,
            )
        };
        assert_eq!(target(50.0, 50.0, None), (Some(1), None));
        assert_eq!(target(90.0, 15.0, Some(1)), (Some(1), Some(3)));
        // Overhanging part of card 0's badge sits over card 1; while card 0 is
        // already hovered, the pointer stays on card 0's badge.
        assert_eq!(target(16.0, 15.0, Some(0)), (Some(0), Some(2)));
        // Without prior hover on card 0, card 1 owns that point.
        assert_eq!(target(16.0, 15.0, None), (Some(1), None));
    }
}
