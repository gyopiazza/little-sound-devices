//! The envelopes of notes in the Piano Roll: Pitch Bend over the notes in the grid, Slide and
//! Pressure in lanes below it. How they are dragged and drawn is in `gestures/expression.rs`.

use std::ops::Range;

use daw_core::{
    DawHost, Edit, ExpressionKind, ExpressionPoint, FocusTarget, MidiNote, NoteKey, TrackId,
};
use daw_ui::theme;
use gpui_kit::*;

use crate::ui::clip_detail::{MAX_PITCH, PianoNoteHoverZone, midi_lane_norm_at, midi_lane_y_for_norm};
use super::{DawApp, MidiLane};

/// How far from its line an envelope is still hit.
const LINE_HIT_PX: f32 = 3.0;
/// A press this close to the line, but not on it, moves the segment.
const SEGMENT_HIT_PX: f32 = 8.0;
/// Within a note, no more of it is given to a point than its dot covers.
const POINT_IN_NOTE_HIT_PX: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvelopePart {
    Point(usize),
    /// On the line, where a point can be added.
    Line,
    /// Beside the line that leads to the point with this index.
    Segment(usize),
}

/// A place on the envelope of a note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnvelopeTarget {
    pub key: NoteKey,
    pub kind: ExpressionKind,
    pub part: EnvelopePart,
    /// From the start of the note.
    pub beat: f64,
}

/// Where the envelopes of a kind are in the window.
#[derive(Debug, Clone, Copy)]
pub struct EnvelopeScale {
    pub kind: ExpressionKind,
    pub bounds: Bounds<Pixels>,
    pub px_per_beat: f32,
    pub scroll_x: f32,
    /// Of the grid, for Pitch Bend.
    pub scroll_y: f32,
}

/// Diameter of the dot for a point.
pub fn point_size(kind: ExpressionKind) -> f32 {
    match kind {
        ExpressionKind::PitchBend => theme().piano_roll.bend_point,
        ExpressionKind::Slide | ExpressionKind::Pressure => theme().automation.point,
    }
}

impl EnvelopeScale {
    pub fn x_of(&self, detail_beat: f64) -> f32 {
        f32::from(self.bounds.origin.x) + detail_beat as f32 * self.px_per_beat - self.scroll_x
    }

    /// Where a point is drawn. At the left and right of the view, it is moved in as a whole, clear of
    /// the line at the end of a region. `None` if it is out of view.
    pub fn point_x(&self, detail_beat: f64) -> Option<f32> {
        let x = self.x_of(detail_beat);
        let (left, right) = (f32::from(self.bounds.left()), f32::from(self.bounds.right()));
        let inset = point_size(self.kind) * 0.5 + theme().stroke.thick;
        (left..=right).contains(&x).then(|| x.min(right - inset).max(left + inset))
    }

    /// The beat of the Clip Detail at `x`.
    pub fn beat_at(&self, x: Pixels) -> f64 {
        f64::from((f32::from(x - self.bounds.origin.x) + self.scroll_x) / self.px_per_beat)
    }

    /// A Pitch Bend of 0 is in the middle of the row of the note, and a semitone is a row.
    pub fn y_of(&self, pitch: u8, value: f32) -> f32 {
        let local = if self.kind == ExpressionKind::PitchBend {
            let row = f32::from(MAX_PITCH) - f32::from(pitch) - value;
            (row + 0.5) * theme().piano_roll.row_h - self.scroll_y
        } else {
            midi_lane_y_for_norm(value, f32::from(self.bounds.size.height))
        };
        f32::from(self.bounds.origin.y) + local
    }

    pub fn value_at(&self, pitch: u8, y: f32) -> f32 {
        let local = y - f32::from(self.bounds.origin.y);
        self.kind.clamp(if self.kind == ExpressionKind::PitchBend {
            let row = (local + self.scroll_y) / theme().piano_roll.row_h - 0.5;
            f32::from(MAX_PITCH) - f32::from(pitch) - row
        } else {
            midi_lane_norm_at(local, f32::from(self.bounds.size.height))
        })
    }

    /// How much higher the value is one pixel further up.
    pub fn value_per_px(&self) -> f32 {
        if self.kind == ExpressionKind::PitchBend {
            1.0 / theme().piano_roll.row_h
        } else {
            let sizes = &theme().piano_roll;
            1.0 / (f32::from(self.bounds.size.height) - 2.0 * sizes.lane_padding).max(1.0)
        }
    }

    /// How far a position is from the line of a note that starts at `start`.
    fn distance(&self, note: &MidiNote, start: f64, position: Point<Pixels>) -> f32 {
        let y = f32::from(position.y);
        // A jump is a line too, which is only as wide as it is drawn.
        let reach = px(theme().stroke.thick);
        let (top, bottom) = [position.x - reach, position.x, position.x + reach]
            .map(|x| (self.beat_at(x) - start).clamp(0.0, note.duration_beats))
            .map(|beat| self.y_of(note.pitch, note.expression_at(self.kind, beat)))
            .iter()
            .fold((f32::MAX, f32::MIN), |(top, bottom), &y| (top.min(y), bottom.max(y)));
        (top - y).max(y - bottom).max(0.0)
    }
}

/// Whether the Piano Roll shows an envelope for the note: in the lanes also the neutral one.
pub fn has_envelope(note: &MidiNote, kind: ExpressionKind) -> bool {
    kind != ExpressionKind::PitchBend || !note.expression_points(kind).is_empty()
}

/// The points of a note that can be seen and dragged. None where they are too dense to tell apart,
/// as in a recording: then the envelope moves as a whole.
pub fn editable_points(note: &MidiNote, kind: ExpressionKind, px_per_beat: f32) -> Range<usize> {
    let inside = points_inside(note, kind);
    if is_dense(note, kind, &inside, px_per_beat) { inside.start..inside.start } else { inside }
}

/// The points that are not before the start nor after the end of a note.
fn points_inside(note: &MidiNote, kind: ExpressionKind) -> Range<usize> {
    let points = note.expression_points(kind);
    points.partition_point(|p| p.beat < 0.0)
        ..points.partition_point(|p| p.beat <= note.duration_beats)
}

/// Whether a note has points that are too dense to be shown.
pub(super) fn has_dense_points(note: &MidiNote, kind: ExpressionKind, px_per_beat: f32) -> bool {
    is_dense(note, kind, &points_inside(note, kind), px_per_beat)
}

fn is_dense(note: &MidiNote, kind: ExpressionKind, inside: &Range<usize>, px_per_beat: f32) -> bool {
    let width = note.duration_beats as f32 * px_per_beat;
    inside.len() > 4 && inside.len() as f32 * point_size(kind) > width
}

/// Move the segment that leads to the point `next` of `note` by `change`: its ends, or all points of
/// a dense envelope. Where that would be a point outside of the note, a new one at the edge of the
/// note moves instead.
pub(super) fn move_segment(
    note: &mut MidiNote,
    kind: ExpressionKind,
    next: usize,
    change: f32,
    px_per_beat: f32,
) {
    let end = note.duration_beats;
    let points = note.expression_points(kind);
    let inside = points_inside(note, kind);
    let ends = if is_dense(note, kind, &inside, px_per_beat) {
        0..points.len()
    } else {
        next.saturating_sub(1)..(next + 1).min(points.len())
    };
    let mut moving = ends.start.max(inside.start)..ends.end.min(inside.end);
    // Without points, one makes the envelope constant.
    let needs_start = ends.start < inside.start || points.is_empty();
    let needs_end = ends.end > inside.end;
    let edges = [(needs_start, 0.0), (needs_end, end)]
        .into_iter()
        .filter(|&(is_needed, beat)| is_needed && !points[moving.clone()].iter().any(|p| p.beat == beat))
        .map(|(_, beat)| (beat, note.expression_at(kind, beat)))
        .collect::<Vec<_>>();
    moving.end += edges.len();
    let mut moved = note.clone();
    let has_moved = moved.edit_expression(|expression| {
        for (beat, value) in edges {
            expression.insert_point(kind, beat, value);
        }
        moving.fold(false, |has_moved, index| {
            let ExpressionPoint { beat, value } = expression.points(kind)[index];
            expression.move_point(kind, index, beat, value + change);
            expression.points(kind)[index].value != value || has_moved
        })
    });
    if has_moved {
        *note = moved;
    }
}

pub fn envelope_label(kind: ExpressionKind, value: f32) -> String {
    match kind {
        ExpressionKind::PitchBend if value.fract() == 0.0 => format!("{value:+.0} st"),
        ExpressionKind::PitchBend => format!("{value:+.2} st"),
        ExpressionKind::Slide | ExpressionKind::Pressure => {
            format!("{} {}", kind.label(), kind.to_midi(value))
        }
    }
}

impl<H: DawHost> DawApp<H> {
    pub fn envelope_scale(&self, kind: ExpressionKind) -> EnvelopeScale {
        let bounds = match kind {
            ExpressionKind::PitchBend => &self.detail.bounds,
            _ => &self.midi_lanes.get(MidiLane::Envelopes(kind)).bounds,
        };
        EnvelopeScale {
            kind,
            bounds: bounds.get(),
            px_per_beat: self.detail.view.px_per_beat.max(1.0),
            scroll_x: self.detail.view.scroll_x,
            scroll_y: self.detail.scroll_y,
        }
    }

    /// The notes whose envelopes of a kind can be edited, with their start and end in the Clip
    /// Detail. The lanes are about the active clip only.
    pub fn envelope_notes(
        &self,
        kind: ExpressionKind,
    ) -> impl Iterator<Item = (NoteKey, &MidiNote, (f64, f64))> {
        let lane_of = self.project.selected_clip.filter(|_| kind != ExpressionKind::PitchBend);
        self.editable_notes()
            .filter(move |(key, ..)| lane_of.is_none_or(|clip| clip == (key.track_id, key.clip_id)))
    }

    /// Of [`Self::envelope_notes`], those that sound between two beats of the Clip Detail, each with
    /// its start. Where notes overlap in a lane, the selected ones are edited.
    pub(super) fn envelope_notes_at(
        &self,
        kind: ExpressionKind,
        from: f64,
        to: f64,
    ) -> Vec<(NoteKey, &MidiNote, f64)> {
        let sounding = self.envelope_notes(kind).filter(|&(.., (start, end))| start < to && end > from);
        let mut notes: Vec<_> = sounding.map(|(key, note, (start, _))| (key, note, start)).collect();
        let is_selected = |key: &NoteKey| self.selection.notes.contains(key);
        if kind != ExpressionKind::PitchBend && notes.iter().any(|(key, ..)| is_selected(key)) {
            notes.retain(|(key, ..)| is_selected(key));
        }
        notes
    }

    /// The part of an envelope at a position in the window. `note` is the one of the grid that this
    /// is on, and where: a note keeps most of itself for being moved, and of its edges for being
    /// resized. Close to an end of a note, also beside it, the line is hit right at that end.
    pub fn envelope_under(
        &self,
        kind: ExpressionKind,
        position: Point<Pixels>,
        note: Option<(NoteKey, PianoNoteHoverZone)>,
    ) -> Option<EnvelopeTarget> {
        const NEVER: f32 = -1.0;
        let radius = theme().automation.hit_radius;
        let (point_px, segment_px) = match note {
            None => (radius, SEGMENT_HIT_PX),
            Some((_, PianoNoteHoverZone::Body)) => (POINT_IN_NOTE_HIT_PX, LINE_HIT_PX),
            Some(_) => (POINT_IN_NOTE_HIT_PX, NEVER),
        };
        // The lines of other notes that cross the edge of one must not get in the way of resizing.
        let resized = note.filter(|(_, zone)| zone.resize_edge().is_some()).map(|(key, _)| key);
        // In Draw Mode, a new note may start right there.
        let beside_px = if self.piano_roll_draw_mode { 0.0 } else { point_px };
        let scale = self.envelope_scale(kind);
        let at = scale.beat_at(position.x);
        // The first and last point of a note reach beyond it. In a lane, the next note is there.
        let margin = f64::from(point_px / scale.px_per_beat);
        let mut notes = self.envelope_notes_at(kind, at, at);
        if notes.is_empty() || kind == ExpressionKind::PitchBend {
            notes = self.envelope_notes_at(kind, at - margin, at + margin);
        }
        let hits = notes.into_iter().filter(|(_, note, _)| has_envelope(note, kind)).filter_map(
            |(key, note, start)| {
                let beat = (at - start).clamp(0.0, note.duration_beats);
                let target = |part, beat| EnvelopeTarget { key, kind, part, beat };
                let points = note.expression_points(kind);
                let editable = editable_points(note, kind, scale.px_per_beat);
                let is_dense = has_dense_points(note, kind, scale.px_per_beat);
                let closest = editable
                    .map(|index| {
                        let ExpressionPoint { beat, value } = points[index];
                        // Both where it is and where it is drawn.
                        let x = scale.x_of(start + beat);
                        let drawn = scale.point_x(start + beat).unwrap_or(x);
                        let pointer = f32::from(position.x);
                        let dx = pointer - pointer.clamp(x.min(drawn), x.max(drawn));
                        let dy = f32::from(position.y) - scale.y_of(note.pitch, value);
                        (dx.hypot(dy), target(EnvelopePart::Point(index), beat))
                    })
                    .min_by(|(a, _), (b, _)| a.total_cmp(b));
                if let Some(hit) = closest.filter(|&(distance, _)| distance <= point_px) {
                    return Some((0, hit));
                }
                let distance = scale.distance(note, start, position);
                let from_x = |beat: f64| (f32::from(position.x) - scale.x_of(start + beat)).abs();
                let is_beside = !(start..=start + note.duration_beats).contains(&at);
                let beside = if is_beside { from_x(beat) } else { 0.0 };
                let is_in_way = resized.is_some_and(|resized| resized != key);
                if distance <= LINE_HIT_PX && beside <= beside_px && !is_dense && !is_in_way {
                    let is_free = |end: &f64| !points.iter().any(|p| (p.beat - end).abs() < 1e-6);
                    let ends = [0.0, note.duration_beats].into_iter();
                    let end = ends
                        .filter(|&end| from_x(end) <= point_px)
                        .min_by(|&a, &b| from_x(a).total_cmp(&from_x(b)))
                        .filter(is_free);
                    if is_beside && end.is_none() {
                        return None;
                    }
                    let line = target(EnvelopePart::Line, end.unwrap_or(beat));
                    return Some((1, (distance.hypot(beside), line)));
                }
                if is_beside || distance > segment_px {
                    return None;
                }
                let segment = EnvelopePart::Segment(points.partition_point(|p| p.beat <= beat));
                Some((2, (distance, target(segment, beat))))
            },
        );
        let is_other = |target: &EnvelopeTarget| !self.selection.notes.contains(&target.key);
        let closest = hits.min_by(|(a, (da, ta)), (b, (db, tb))| {
            a.cmp(b).then(is_other(ta).cmp(&is_other(tb))).then(da.total_cmp(db))
        });
        closest.map(|(_, (_, target))| target)
    }

    /// Of `notes`, the one whose envelope is closest to a position. For Pitch Bend, that is one
    /// which is near itself or its envelope, and rather a selected one where they overlap.
    pub(super) fn closest_envelope<'a>(
        &self,
        kind: ExpressionKind,
        position: Point<Pixels>,
        notes: impl IntoIterator<Item = (NoteKey, &'a MidiNote, f64)>,
    ) -> Option<NoteKey> {
        let scale = self.envelope_scale(kind);
        let row_h = theme().piano_roll.row_h;
        let near = notes.into_iter().filter_map(|(key, note, start)| {
            let distance = scale.distance(note, start, position);
            if kind != ExpressionKind::PitchBend {
                return Some((false, false, distance, key));
            }
            let row = scale.y_of(note.pitch, 0.0) - f32::from(position.y);
            let distance = distance.min(row.abs());
            let is_other = !self.selection.notes.contains(&key);
            (distance <= row_h).then_some((distance > row_h * 0.5, is_other, distance, key))
        });
        let closest = near.min_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2)));
        closest.map(|(.., key)| key)
    }

    /// The note whose Pitch Bend is dragged, drawn or pointed at, itself or its line.
    pub fn pointed_bend(&self) -> Option<NoteKey> {
        let line = self.hover.envelope.filter(|target| target.kind == ExpressionKind::PitchBend);
        let note = || {
            let (key, _) = self.hover.note?;
            has_envelope(self.project.midi_note(key)?, ExpressionKind::PitchBend).then_some(key)
        };
        line.map(|target| target.key).or_else(note)
    }

    pub fn hover_envelope(&mut self, target: Option<EnvelopeTarget>, cx: &mut Context<Self>) {
        if self.hover.envelope != target {
            self.hover.envelope = target;
            self.notify_clip_detail(cx);
        }
    }

    /// The track of an edited clip whose expression is shown but not heard, because its MPE is off.
    pub fn track_without_mpe(&self) -> Option<TrackId> {
        if !MidiLane::EXPRESSION.iter().any(|&lane| self.midi_lanes.get(lane).shown) {
            return None;
        }
        let clips = self.editable_clips();
        let is_mute = clips.iter().find(|clip| {
            let track = self.project.track(clip.track_id);
            track.is_some_and(|track| !track.routing.mpe) && clip.midi.notes.stats().needs_mpe
        });
        is_mute.map(|clip| clip.track_id)
    }

    /// Whether [`Self::clear_expression`] would do anything.
    pub fn has_selected_expression(&self) -> bool {
        let mut selected = self.selection.notes.iter();
        selected.any(|&key| self.project.midi_note(key).is_some_and(|n| n.expression.is_some()))
    }

    /// Take Pitch Bend, Slide and Pressure from the selected notes.
    pub fn clear_expression(&mut self, cx: &mut Context<Self>) {
        let notes: Vec<NoteKey> = self.selection.notes.iter().copied().collect();
        let (true, Some(shown)) = (self.has_selected_expression(), self.note_to_show(&notes)) else {
            return;
        };
        let before = self.project.clone();
        for &key in &notes {
            if let Some(note) = self.project.midi_note(key).filter(|note| note.expression.is_some()) {
                let note = MidiNote { expression: None, ..note.clone() };
                self.project.set_midi_note(key, note);
            }
        }
        self.hover.envelope = None;
        self.sync_tracks_clips_only(notes.iter().map(|key| key.track_id));
        let focus = FocusTarget::midi_notes(&before, shown, notes);
        self.record_undo(Edit::new("Clear Expression", before, focus));
        self.notify_clip_detail(cx);
    }
}

#[cfg(test)]
mod tests;
