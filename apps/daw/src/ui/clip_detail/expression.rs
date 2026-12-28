//! The envelopes of notes: Pitch Bend over the notes in the grid, Slide and Pressure in lanes.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{DawHost, ExpressionKind, ExpressionPoint, MidiNote, NoteKey};
use daw_ui::{Chooser, MenuGroup as _, is_pan_mod, paint_envelope_point, paint_playhead, theme};
use gpui_kit::{component::menu::PopupMenuItem, *};

use super::{LaneBackdrop, lane_frame, paint_lane_readout, paint_value_pill};
use crate::app::{
    ActivePanel, DawApp, EnvelopePart, EnvelopeScale, EnvelopeTarget, MidiLane, editable_points,
    envelope_label, has_envelope,
};
use crate::ui::widgets::value_menu;

/// The menu that shows and hides what MPE adds to the notes.
pub(super) fn expression_menu<H: DawHost>(cx: &Context<DawApp<H>>) -> Div {
    value_menu(
        Chooser::new("detail-expression", "Expression"),
        cx,
        |app, cx| app.activate_panel(ActivePanel::ClipDetail, cx),
        |menu, app, entity| {
            menu.group(MidiLane::EXPRESSION.map(|lane| {
                let entity = entity.clone();
                PopupMenuItem::new(lane.label()).checked(app.midi_lanes.get(lane).shown).on_click(
                    move |_, _w, cx| {
                        let _ = entity.update(cx, |app, cx| app.toggle_midi_lane(lane, cx));
                    },
                )
            }))
        },
    )
}

/// What a press would do to the envelope of a kind under the pointer. Same as over automation.
pub(super) fn envelope_cursor<H: DawHost>(
    app: &DawApp<H>,
    kind: ExpressionKind,
) -> Option<CursorStyle> {
    let target = app.hover.envelope.filter(|target| target.kind == kind)?;
    Some(match target.part {
        _ if app.piano_roll_draw_mode => CursorStyle::Crosshair,
        EnvelopePart::Point(_) => CursorStyle::OpenHand,
        EnvelopePart::Line => CursorStyle::Crosshair,
        EnvelopePart::Segment(_) => CursorStyle::ResizeUpDown,
    })
}

struct ShownEnvelope {
    note: MidiNote,
    /// In the Clip Detail.
    start: f64,
    end: f64,
    /// Another note is edited here, as it is selected.
    is_behind: bool,
}

/// The envelopes of a kind that are in view.
pub(super) struct Envelopes {
    pub scale: EnvelopeScale,
    notes: Vec<ShownEnvelope>,
    /// The value under the pointer, with its pitch and its beat in the Clip Detail.
    pointed: Option<(SharedString, u8, f64, f32)>,
}

impl Envelopes {
    pub fn new<H: DawHost>(app: &DawApp<H>, kind: ExpressionKind) -> Self {
        let scale = app.envelope_scale(kind);
        let from = f64::from(scale.scroll_x / scale.px_per_beat);
        let to = from + f64::from(f32::from(scale.bounds.size.width) / scale.px_per_beat);
        let is_in_view = |(start, end): (f64, f64)| end >= from && start <= to;
        let shown = || {
            let notes = app.envelope_notes(kind);
            notes.filter(|&(_, note, span)| is_in_view(span) && has_envelope(note, kind))
        };
        let is_selected = |key: &NoteKey| app.selection.notes.contains(key);
        // In the grid, envelopes do not hide each other.
        let in_front: Vec<(f64, f64)> = if kind == ExpressionKind::PitchBend {
            Vec::new()
        } else {
            shown().filter(|(key, ..)| is_selected(key)).map(|(.., span)| span).collect()
        };
        let notes = shown()
            .map(|(key, note, (start, end))| ShownEnvelope {
                note: note.clone(),
                start,
                end,
                is_behind: !is_selected(&key) && in_front.iter().any(|&(a, b)| a < end && b > start),
            })
            .collect();
        let pointed = app.hover.envelope.filter(|target| target.kind == kind).and_then(|target| {
            let EnvelopeTarget { key, part, beat, .. } = target;
            let note = app.project.midi_note(key)?;
            let value = match part {
                EnvelopePart::Point(index) => note.expression_points(kind).get(index)?.value,
                EnvelopePart::Line | EnvelopePart::Segment(_) => note.expression_at(kind, beat),
            };
            let at = app.detail_offset(key.track_id, key.clip_id) + note.start_beat + beat;
            Some((envelope_label(kind, value).into(), note.pitch, at, value))
        });
        Self { scale, notes, pointed }
    }

    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let t = theme();
        let scale = EnvelopeScale { bounds, ..self.scale };
        let color: Hsla = rgb(t.colors.expression).into();
        let behind = color.opacity(t.opacity.outside_values);
        let inside: Hsla = rgb(t.colors.bg_inset).into();
        let in_grid = scale.kind == ExpressionKind::PitchBend;

        // Its edge keeps it apart from notes of any color, which still show where it is dense.
        let edge_w = t.stroke.thick + 2.0 * t.stroke.thin;
        let edge = in_grid.then_some((edge_w, inside.opacity(t.opacity.outside_values), false));
        let lines = [(t.stroke.thick, behind, true), (t.stroke.thick, color, false)];
        for (width, color, is_behind) in edge.into_iter().chain(lines) {
            let mut line = Line::new(px(width), color);
            for shown in self.notes.iter().filter(|shown| shown.is_behind == is_behind) {
                shown.trace(&scale, &mut line, window);
            }
            line.paint(window);
        }
        for ShownEnvelope { note, start, end, is_behind } in &self.notes {
            let points = note.expression_points(scale.kind);
            let color = if *is_behind { behind } else { color };
            for ExpressionPoint { beat, value } in
                editable_points(note, scale.kind, scale.px_per_beat).map(|index| points[index])
            {
                let at = start + beat;
                let center = point(px(scale.x_of(at)), px(scale.y_of(note.pitch, value)));
                if at <= *end && bounds.contains(&center) {
                    paint_envelope_point(window, center, color, inside);
                }
            }
        }
        if let Some((label, pitch, beat, value)) = &self.pointed {
            if in_grid {
                // Beside the pointer, but within the grid.
                let size = size(px(t.piano_roll.value_w), px(t.control.small));
                let at = point(px(scale.x_of(*beat)), px(scale.y_of(*pitch, *value)));
                let gap = px(t.space.s8);
                let place = at + point(gap, -gap - size.height);
                let last = bounds.bottom_right() - point(size.width, size.height);
                paint_value_pill(window, cx, place.min(&last).max(&bounds.origin), label);
            } else {
                paint_lane_readout(window, cx, bounds, label);
            }
        }
    }
}

impl ShownEnvelope {
    /// Add the part of the envelope that is in view to `line`.
    fn trace(&self, scale: &EnvelopeScale, line: &mut Line, window: &mut Window) {
        let from = self.start.max(scale.beat_at(scale.bounds.left())) - self.start;
        let to = self.end.min(scale.beat_at(scale.bounds.right())) - self.start;
        if to <= from {
            return;
        }
        let points = self.note.expression_points(scale.kind);
        let first = points.partition_point(|p| p.beat < from);
        let end = points.partition_point(|p| p.beat <= to);
        let edge = |beat| ExpressionPoint { beat, value: self.note.expression_at(scale.kind, beat) };
        // At a jump, the value before it comes from the points.
        let start = (first == end || points[first].beat > from).then(|| edge(from));
        let last = (first == end || points[end - 1].beat < to).then(|| edge(to));
        let shown = start
            .into_iter()
            .chain(points[first..end].iter().copied())
            .chain(last)
            .map(|p| (scale.x_of(self.start + p.beat), scale.y_of(self.note.pitch, p.value)));
        let (top, bottom) = shown
            .clone()
            .fold((f32::MAX, f32::MIN), |(top, bottom), (_, y)| (top.min(y), bottom.max(y)));
        if px(bottom) + line.width < scale.bounds.top() || px(top) - line.width > scale.bounds.bottom() {
            return;
        }
        let mut is_first = true;
        decimate(shown, |(x, y)| {
            line.add(point(px(x), px(y)), std::mem::take(&mut is_first), window);
        });
    }
}

/// The envelopes of one color. One path cannot hold them all: it fails with more than 65,535
/// vertices, of which a point takes a few.
struct Line {
    width: Pixels,
    color: Hsla,
    path: PathBuilder,
    points: usize,
}

impl Line {
    const MAX_POINTS: usize = 8_000;

    fn new(width: Pixels, color: Hsla) -> Self {
        Self { width, color, path: PathBuilder::stroke(width), points: 0 }
    }

    fn add(&mut self, to: Point<Pixels>, is_first: bool, window: &mut Window) {
        if is_first { self.path.move_to(to) } else { self.path.line_to(to) }
        self.points += 1;
        if self.points == Self::MAX_POINTS {
            let full = std::mem::replace(self, Self::new(self.width, self.color));
            full.paint(window);
            self.path.move_to(to);
        }
    }

    fn paint(self, window: &mut Window) {
        if let Ok(path) = self.path.build() {
            window.paint_path(path, self.color);
        }
    }
}

/// Pass on no more than four points per column of pixels, which look the same as all of them: the
/// first and last one, and the peaks in between.
fn decimate(points: impl Iterator<Item = (f32, f32)>, mut keep: impl FnMut((f32, f32))) {
    type Seen = (usize, (f32, f32));
    // First, highest, lowest and last point of a column.
    let mut column: Option<[Seen; 4]> = None;
    let mut finish = |mut column: [Seen; 4]| {
        let mut kept = None;
        column.sort_unstable_by_key(|(index, _)| *index);
        for (index, point) in column {
            if kept.replace(index) != Some(index) {
                keep(point);
            }
        }
    };
    for (index, point) in points.enumerate() {
        let seen = (index, point);
        column = Some(match column {
            Some([first, highest, lowest, _]) if first.1.0.floor() == point.0.floor() => [
                first,
                if point.1 < highest.1.1 { seen } else { highest },
                if point.1 > lowest.1.1 { seen } else { lowest },
                seen,
            ],
            done => {
                if let Some(done) = done {
                    finish(done);
                }
                [seen; 4]
            }
        });
    }
    if let Some(column) = column {
        finish(column);
    }
}

pub(super) fn render_envelope_lane<H: DawHost>(
    app: &DawApp<H>,
    kind: ExpressionKind,
    backdrop: LaneBackdrop,
    lane_bounds: Rc<Cell<Bounds<Pixels>>>,
    cx: &Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let envelopes = Envelopes::new(app, kind);
    let cursor = envelope_cursor(app, kind)
        .unwrap_or(if app.piano_roll_draw_mode { CursorStyle::Crosshair } else { CursorStyle::Arrow });
    lane_frame(kind.label())
        .cursor(cursor)
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
            if this.drag.state.is_none() {
                this.hover_envelope(this.envelope_under(kind, ev.position, None), cx);
            }
        }))
        .on_hover(cx.listener(|this, hovered: &bool, _w, cx| {
            if !*hovered {
                this.hover_envelope(None, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.activate_panel(ActivePanel::ClipDetail, cx);
                if is_pan_mod(&ev.modifiers) {
                    this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                } else {
                    this.press_envelope(kind, None, ev, cx);
                }
            }),
        )
        .child(
            canvas(
                move |bounds, _w, _cx| lane_bounds.set(bounds),
                move |bounds, _, window, cx| {
                    // The lanes may be scrolled.
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return;
                    }
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        backdrop.paint(window, bounds);
                        envelopes.paint(bounds, window, cx);
                        paint_playhead(window, bounds, backdrop.playhead_x);
                    });
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use daw_ui::theme;
    use gpui_kit::{PathBuilder, point, px};

    use super::{Line, decimate};

    fn decimated(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
        let mut kept = Vec::new();
        decimate(points.iter().copied(), |point| kept.push(point));
        kept
    }

    #[test]
    fn decimation_keeps_the_peaks_and_ends_of_a_column() {
        let mut dense: Vec<_> = (0..10_000).map(|i| (i as f32 * 0.001, 5.0)).collect();
        dense[3_400].1 = -90.0;
        dense[3_300].1 = 70.0;
        let kept = decimated(&dense);
        assert!(kept.len() <= 40, "{}", kept.len());
        assert_eq!((kept.first(), kept.last()), (dense.first(), dense.last()));
        let peaks: Vec<_> = kept.iter().filter(|(_, y)| *y != 5.0).collect();
        assert_eq!(peaks, [&dense[3_300], &dense[3_400]]);
    }

    #[test]
    fn a_path_has_room_for_the_points_of_a_line() {
        let stroke = &theme().stroke;
        let mut path = PathBuilder::stroke(px(stroke.thick + 2.0 * stroke.thin));
        path.move_to(point(px(0.0), px(0.0)));
        for i in 1..Line::MAX_POINTS {
            path.line_to(point(px(i as f32 * 0.25), px((i % 2) as f32 * 90.0)));
        }
        assert!(path.build().is_ok());
    }

    #[test]
    fn decimation_leaves_what_is_sparse_and_jumps_alone() {
        let sparse = [(0.5, 1.0), (4.0, 9.0), (4.0, 2.0), (4.2, 2.0), (20.0, 3.0)];
        assert_eq!(decimated(&sparse), sparse);
        assert_eq!(decimated(&[]), []);
    }
}
