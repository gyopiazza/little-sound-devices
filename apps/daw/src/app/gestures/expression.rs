//! Dragging and drawing the envelopes of notes.

use daw_core::{DawHost, ExpressionKind, ExpressionPoint, FocusTarget, MidiNote, NoteKey, Project};
use daw_ui::snap_to_grid_floor;
use gpui_kit::*;

use crate::ui::clip_detail::PianoNoteHoverZone;
use super::super::expression::{has_dense_points, move_segment};
use super::super::{DawApp, EnvelopePart, EnvelopeTarget};
use super::{DRAG_THRESHOLD_PX, DragState};

impl<H: DawHost> DawApp<H> {
    /// Press where the envelopes of a kind are shown. As in an automation lane, that
    /// - drags a point, or deletes it if the pointer doesn't move,
    /// - adds a point on the line and drags it,
    /// - adds one where a double-click misses the line, or in a note without Pitch Bend.
    ///
    /// Beside the line, it drags the segment. In Draw Mode, dragging what is not a point draws, and
    /// a click adds a point. In the grid that is only so on the line and after a double-click: the
    /// rest of a note moves and resizes it, as always. `note` is the one of the grid that the press
    /// is in. Returns whether the press was about an envelope.
    pub fn press_envelope(
        &mut self,
        kind: ExpressionKind,
        note: Option<(NoteKey, PianoNoteHoverZone)>,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        self.update_snap_bypass(&ev.modifiers);
        if std::mem::take(&mut self.point_just_deleted) && ev.click_count >= 2 {
            return true;
        }
        let in_grid = kind == ExpressionKind::PitchBend;
        let body = note.filter(|(_, zone)| *zone == PianoNoteHoverZone::Body).map(|(key, _)| key);
        // In the grid, they copy and select notes.
        if in_grid && (ev.modifiers.alt || ev.modifiers.shift && body.is_some()) {
            return false;
        }
        let hit = self.envelope_under(kind, ev.position, note);
        let scale = self.envelope_scale(kind);
        let at = scale.beat_at(ev.position.x);
        let is_on = |target: &EnvelopeTarget| matches!(target.part, EnvelopePart::Point(_));
        let is_drawing = self.piano_roll_draw_mode ^ ev.modifiers.alt;
        if is_drawing && !hit.as_ref().is_some_and(is_on) && (!in_grid || hit.is_some()) {
            let line = hit.filter(|target| target.part == EnvelopePart::Line);
            // The first press of a double-click added a point already.
            let adds_point = ev.click_count < 2;
            self.start_draw_envelopes(kind, line.map(|target| target.key), adds_point, ev.position, cx);
            return true;
        }
        if let Some(target) = hit {
            // The first press of a double-click added a point already.
            if target.part != EnvelopePart::Line || ev.click_count < 2 {
                self.grab_envelope(target, None, ev.position, cx);
            }
            // Nor should the second one delete it.
            if let Some(DragState::Envelope { has_dragged, .. }) = &mut self.drag.state {
                *has_dragged |= ev.click_count >= 2;
            }
            return true;
        }
        if ev.click_count < 2 {
            return false;
        }
        let key = if in_grid {
            body
        } else {
            self.closest_envelope(kind, ev.position, self.envelope_notes_at(kind, at, at))
        };
        let Some((key, note)) = key.and_then(|key| Some((key, self.project.midi_note(key)?))) else {
            return false;
        };
        if in_grid && !note.expression_points(kind).is_empty() {
            return false;
        }
        if is_drawing {
            self.start_draw_envelopes(kind, Some(key), true, ev.position, cx);
            return true;
        }
        let value = (!in_grid).then(|| scale.value_at(note.pitch, f32::from(ev.position.y)));
        let beat = at - self.note_start(key, note);
        let target = EnvelopeTarget { key, kind, part: EnvelopePart::Line, beat };
        self.grab_envelope(target, value, ev.position, cx);
        true
    }

    /// The beat of the Clip Detail at which a note starts.
    fn note_start(&self, key: NoteKey, note: &MidiNote) -> f64 {
        self.detail_offset(key.track_id, key.clip_id) + note.start_beat
    }

    /// The beat in a note that a point at `beat` goes to. If it snaps, then to the ends of the note
    /// as well as to the grid.
    fn snap_in_note(&self, key: NoteKey, note: &MidiNote, beat: f64) -> f64 {
        let end = note.duration_beats;
        let beat = beat.clamp(0.0, end);
        if self.detail_snap_beats() <= 0.0 {
            return beat;
        }
        let start = self.note_start(key, note);
        let on_grid = self.snap_detail_beat(start + beat) - start;
        let targets = [0.0, end, on_grid].into_iter().filter(|target| (0.0..=end).contains(target));
        let closest = targets.min_by(|a, b| (a - beat).abs().total_cmp(&(b - beat).abs()));
        closest.unwrap_or(beat)
    }

    /// What snaps to the grid in time also snaps to semitones.
    fn snaps_to_semitones(&self, kind: ExpressionKind) -> bool {
        kind == ExpressionKind::PitchBend && self.detail_snap_beats() > 0.0
    }

    /// Add a point close to `beat` in a note, at `value` or else on the line. Returns its index and
    /// its beat.
    fn add_point(
        &self,
        key: NoteKey,
        note: &mut MidiNote,
        kind: ExpressionKind,
        beat: f64,
        value: Option<f32>,
    ) -> (usize, f64) {
        let snapped = self.snap_in_note(key, note, beat);
        // On top of another point it would be of no use.
        let is_taken = note.expression_points(kind).iter().any(|p| (p.beat - snapped).abs() < 1e-6);
        let beat = if is_taken { beat.clamp(0.0, note.duration_beats) } else { snapped };
        let value = value.unwrap_or_else(|| note.expression_at(kind, beat));
        let mut index = 0;
        note.edit_expression(|expression| index = expression.insert_point(kind, beat, value));
        (index, beat)
    }

    /// Start to drag a part of an envelope. On the line, that is a new point, at `value` if given.
    fn grab_envelope(
        &mut self,
        mut target: EnvelopeTarget,
        value: Option<f32>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let EnvelopeTarget { key, kind, part, beat } = target;
        let Some(mut note) = self.project.midi_note(key).cloned() else {
            return;
        };
        self.activate_clip(key.track_id, key.clip_id, cx);
        self.grab_note(key);
        self.drop_time_selection(cx);
        let label = match part {
            EnvelopePart::Point(_) => format!("Move {} Point", kind.label()),
            EnvelopePart::Line => format!("Add {} Point", kind.label()),
            EnvelopePart::Segment(_) => format!("Move {}", kind.label()),
        };
        self.begin_drag_undo(label, self.focus_on_selected(key));
        if part == EnvelopePart::Line {
            let (index, beat) = self.add_point(key, &mut note, kind, beat, value);
            (target.part, target.beat) = (EnvelopePart::Point(index), beat);
            self.project.set_midi_note(key, note.clone());
        }
        self.drag.notes = vec![(key, note)];
        let has_dragged = part == EnvelopePart::Line;
        self.drag.state = Some(DragState::Envelope { target, start: position, has_dragged });
        self.hover.envelope = Some(target);
        self.notify_clip_detail(cx);
    }

    fn focus_on_selected(&self, shown: NoteKey) -> FocusTarget {
        let selected = self.selection.notes.iter().copied().collect();
        FocusTarget::midi_notes(&self.project, shown, selected)
    }

    pub(super) fn drag_envelope(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::Envelope { target, start, has_dragged } = drag else {
            return;
        };
        // It may move past other points, but `target` is about the note as it was before.
        let mut moved_target = target;
        let moved = ev.position - start;
        let (dx, dy) = (f32::from(moved.x), f32::from(moved.y));
        if !has_dragged && dx.abs() < DRAG_THRESHOLD_PX && dy.abs() < DRAG_THRESHOLD_PX {
            return;
        }
        let Some((key, before)) = self.drag.notes.first().cloned() else {
            return;
        };
        let kind = target.kind;
        let scale = self.envelope_scale(kind);
        let is_fine = ev.modifiers.shift;
        let sensitivity = if is_fine { 0.25 } else { 1.0 };
        let snaps = self.snaps_to_semitones(kind) && !is_fine;
        let change = -dy * scale.value_per_px() * sensitivity;
        let points = before.expression_points(kind);
        let mut note = before.clone();
        match target.part {
            EnvelopePart::Point(index) => {
                let Some(&point) = points.get(index) else {
                    return;
                };
                // Only up or down, it stays where it is, also beside the grid.
                let beat = if dx.abs() < DRAG_THRESHOLD_PX {
                    point.beat
                } else {
                    self.snap_in_note(key, &before, point.beat + f64::from(dx / scale.px_per_beat))
                };
                // Only sideways, it keeps its value, also between semitones.
                let value = if dy.abs() < DRAG_THRESHOLD_PX {
                    point.value
                } else if snaps {
                    (point.value + change).round()
                } else {
                    point.value + change
                };
                note.edit_expression(|expression| {
                    if let Some(index) = expression.move_point(kind, index, beat, value) {
                        (moved_target.part, moved_target.beat) = (EnvelopePart::Point(index), beat);
                    }
                });
            }
            EnvelopePart::Line => return,
            EnvelopePart::Segment(next) => {
                let level = |index: usize| points.get(index).map(|point| point.value);
                let is_slope = matches!(
                    (next.checked_sub(1).and_then(level), level(next)),
                    (Some(from), Some(to)) if from != to
                );
                // A slope is between semitones anyway, but its ends may be on some.
                let was = if is_slope { 0.0 } else { before.expression_at(kind, target.beat) };
                let change = if snaps { (was + change).round() - was } else { change };
                move_segment(&mut note, kind, next, change, scale.px_per_beat);
            }
        }
        self.drag.state = Some(DragState::Envelope { target, start, has_dragged: true });
        self.hover.envelope = Some(moved_target);
        self.project.set_midi_note(key, note);
        self.notify_clip_detail(cx);
    }

    /// The step of the grid around a beat of the Clip Detail, which is empty if snapping is off.
    fn draw_step(&self, at: f64) -> (f64, f64) {
        let step = self.detail_snap_beats();
        if step <= 0.0 {
            return (at, at);
        }
        let shift = self.detail_grid_shift().unwrap_or(0.0);
        let start = snap_to_grid_floor(at + shift, step) - shift;
        (start, start + step)
    }

    /// Start to draw, if `adds_point` with a point that stays if the pointer doesn't move. `on_line`
    /// is the note whose line was pressed, if one was.
    fn start_draw_envelopes(
        &mut self,
        kind: ExpressionKind,
        on_line: Option<NoteKey>,
        adds_point: bool,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let scale = self.envelope_scale(kind);
        let at = scale.beat_at(position.x);
        let closest = |from, to| self.closest_envelope(kind, position, self.notes_to_draw(kind, from, to));
        let key = on_line.or_else(|| closest(at, at));
        let (from, to) = self.draw_step(at);
        let clicked: Vec<NoteKey> = if !adds_point {
            Vec::new()
        } else if self.draws_over_selected(kind) {
            self.notes_to_draw(kind, from, to).iter().map(|&(key, ..)| key).collect()
        } else {
            key.or_else(|| closest(from, to)).into_iter().collect()
        };
        self.drop_time_selection(cx);
        self.drag.notes.clear();
        // What is shown is set when it is known what was drawn over.
        self.begin_drag_undo(format!("Draw {}", kind.label()), FocusTarget::Global);
        self.hover.envelope = None;
        for clicked in clicked {
            let Some(before) = self.project.midi_note(clicked).cloned() else { continue };
            let mut note = before.clone();
            let value = scale.value_at(note.pitch, f32::from(position.y));
            let value = if self.snaps_to_semitones(kind) { value.round() } else { value };
            let value = (on_line != Some(clicked)).then_some(value);
            let beat = at - self.note_start(clicked, &note);
            let (index, beat) = self.add_point(clicked, &mut note, kind, beat, value);
            self.drag.notes.push((clicked, before));
            self.project.set_midi_note(clicked, note);
            if key.is_none_or(|key| key == clicked) {
                let part = EnvelopePart::Point(index);
                self.hover.envelope = Some(EnvelopeTarget { key: clicked, kind, part, beat });
            }
        }
        self.drag.state = Some(DragState::DrawEnvelopes {
            kind,
            key,
            from: position,
            drawn: (at, at),
            has_dragged: false,
        });
        self.notify_clip_detail(cx);
    }

    /// Whether drawing changes all selected notes and no others, as in the Velocity Lane.
    fn draws_over_selected(&self, kind: ExpressionKind) -> bool {
        let clip = self.project.selected_clip.filter(|_| kind != ExpressionKind::PitchBend);
        clip.is_some_and(|(_, clip_id)| self.has_selected_notes(clip_id))
    }

    /// The notes between two beats of the Clip Detail that can be drawn over, each with its start.
    fn notes_to_draw(&self, kind: ExpressionKind, from: f64, to: f64) -> Vec<(NoteKey, &MidiNote, f64)> {
        let mut notes = self.envelope_notes_at(kind, from, to);
        if self.draws_over_selected(kind) {
            notes.retain(|(key, ..)| self.selection.notes.contains(key));
        }
        notes
    }

    /// Draw from where the pointer was to where it is now: a line, or steps of the grid if snapping
    /// is on.
    pub(super) fn draw_envelopes(
        &mut self,
        drag: DragState,
        to: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let DragState::DrawEnvelopes { kind, mut key, from, drawn, has_dragged } = drag else {
            return;
        };
        if !has_dragged {
            let moved = to - from;
            if f32::from(moved.x).abs() < DRAG_THRESHOLD_PX && f32::from(moved.y).abs() < DRAG_THRESHOLD_PX {
                return;
            }
            // Drawing takes the place of the point of a click.
            for (key, before) in std::mem::take(&mut self.drag.notes) {
                self.project.set_midi_note(key, before);
            }
        }
        let scale = self.envelope_scale(kind);
        let (from_beat, to_beat) = (scale.beat_at(from.x), scale.beat_at(to.x));
        let step = self.detail_snap_beats();
        let (first, last) = (self.draw_step(from_beat), self.draw_step(to_beat));
        if step > 0.0 {
            let steps = ((last.0 - first.0) / step).round();
            for i in 0..=steps.abs() as usize {
                let start = first.0 + i as f64 * step * steps.signum();
                // The step under the pointer is as high as the pointer.
                let y = if i as f64 == steps.abs() {
                    to.y
                } else {
                    let along = (start + step * 0.5 - from_beat) / (to_beat - from_beat);
                    from.y + (to.y - from.y) * along.clamp(0.0, 1.0) as f32
                };
                let (near, far) = if steps < 0.0 { (start + step, start) } else { (start, start + step) };
                key = self.draw_line(kind, key, (near, y), (far, y));
            }
        } else if from_beat != to_beat {
            key = self.draw_line(kind, key, (from_beat, from.y), (to_beat, to.y));
        }
        if self.draws_over_selected(kind) {
            key = self.closest_envelope(kind, to, self.notes_to_draw(kind, to_beat, to_beat));
        }
        self.drag.state = Some(DragState::DrawEnvelopes {
            kind,
            key,
            from: to,
            drawn: (drawn.0.min(first.0).min(last.0), drawn.1.max(first.1).max(last.1)),
            has_dragged: true,
        });
        self.hover.envelope = key.and_then(|key| {
            let note = self.project.midi_note(key)?;
            let beat = (to_beat - self.note_start(key, note)).clamp(0.0, note.duration_beats);
            Some(EnvelopeTarget { key, kind, part: EnvelopePart::Line, beat })
        });
        self.notify_clip_detail(cx);
    }

    /// Draw a line between two beats of the Clip Detail, the way the pointer goes. In a lane with
    /// selected notes, that is over all of them. Else it is over one note at a time: `current` for
    /// as long as it sounds, then the closest one there. Returns the last one.
    fn draw_line(
        &mut self,
        kind: ExpressionKind,
        mut current: Option<NoteKey>,
        from: (f64, Pixels),
        to: (f64, Pixels),
    ) -> Option<NoteKey> {
        let notes = self.notes_to_draw(kind, from.0.min(to.0), from.0.max(to.0));
        let y_at = |beat: f64| from.1 + (to.1 - from.1) * ((beat - from.0) / (to.0 - from.0)) as f32;
        let mut pieces = Vec::new();
        if self.draws_over_selected(kind) {
            pieces.extend(notes.iter().map(|&(key, ..)| (key, from.0, to.0)));
        } else {
            // Times count up the way the pointer goes.
            let sign = (to.0 - from.0).signum();
            let span = |&(_, note, start): &(NoteKey, &MidiNote, f64)| {
                let end = start + note.duration_beats;
                if sign < 0.0 { (-end, -start) } else { (start, end) }
            };
            let scale = self.envelope_scale(kind);
            let (mut at, goal) = (from.0 * sign, to.0 * sign);
            while at < goal {
                let sounding = notes.iter().filter(|note| {
                    let (start, end) = span(note);
                    start <= at && at < end
                });
                let is_sounding = |key: &NoteKey| sounding.clone().any(|note| note.0 == *key);
                let position = point(px(scale.x_of(at * sign)), y_at(at * sign));
                current = current
                    .filter(is_sounding)
                    .or_else(|| self.closest_envelope(kind, position, sounding.clone().copied()));
                let end = match notes.iter().find(|note| Some(note.0) == current) {
                    Some(note) => {
                        let end = span(note).1.min(goal);
                        pieces.push((note.0, at * sign, end * sign));
                        end
                    }
                    None => {
                        let next = notes.iter().map(|note| span(note).0).filter(|start| *start > at);
                        next.fold(goal, f64::min)
                    }
                };
                at = end;
            }
        }
        for (key, a, b) in pieces {
            self.draw_over(kind, key, (a.min(b), a.max(b)), y_at);
        }
        current
    }

    /// Draw over a note between two beats of the Clip Detail, at the height `y_at` a beat.
    fn draw_over(
        &mut self,
        kind: ExpressionKind,
        key: NoteKey,
        (from, to): (f64, f64),
        y_at: impl Fn(f64) -> Pixels,
    ) {
        let Some(mut note) = self.project.midi_note(key).cloned() else {
            return;
        };
        if !self.drag.notes.iter().any(|(drawn, _)| *drawn == key) {
            self.drag.notes.push((key, note.clone()));
        }
        let scale = self.envelope_scale(kind);
        let (start, length) = (self.note_start(key, &note), note.duration_beats);
        let snaps = self.snaps_to_semitones(kind);
        let line = [from.max(start), to.min(start + length)].map(|beat| {
            let value = scale.value_at(note.pitch, f32::from(y_at(beat)));
            ExpressionPoint { beat: beat - start, value: if snaps { value.round() } else { value } }
        });
        note.edit_expression(|expression| expression.draw(kind, &line, 0.0..length));
        self.project.set_midi_note(key, note);
    }

    /// Where a line was drawn with more points than can be shown, keep those that make a difference.
    /// Points that were seen while drawing stay.
    pub(super) fn thin_drawn_envelopes(&mut self, kind: ExpressionKind, (from, to): (f64, f64)) {
        let px_per_beat = self.envelope_scale(kind).px_per_beat;
        for i in 0..self.drag.notes.len() {
            let key = self.drag.notes[i].0;
            let note = self.project.midi_note(key);
            if let Some(mut note) = note.filter(|n| has_dense_points(n, kind, px_per_beat)).cloned() {
                let start = self.note_start(key, &note);
                // What is outside of the note was not drawn over.
                let (from, to) = ((from - start).max(0.0), (to - start).min(note.duration_beats));
                note.edit_expression(|expression| expression.thin(kind, from, to));
                self.project.set_midi_note(key, note);
            }
        }
    }

    pub(super) fn delete_expression_point(
        &mut self,
        key: NoteKey,
        kind: ExpressionKind,
        index: usize,
    ) -> bool {
        let Some(mut note) = self.project.midi_note(key).cloned() else {
            return false;
        };
        let mut deleted = false;
        note.edit_expression(|expression| deleted = expression.remove_point(kind, index));
        self.hover.envelope = None;
        deleted && self.project.set_midi_note(key, note)
    }

    /// Whether the envelopes of the dragged notes differ from before, and how to show them.
    pub(super) fn expression_change(&self, before: &Project) -> (bool, FocusTarget) {
        let dragged: Vec<NoteKey> = self.drag.notes.iter().map(|&(key, _)| key).collect();
        let expression = |project: &Project, key| project.midi_note(key).map(|n| n.expression.clone());
        let changed = dragged.iter().any(|&key| expression(before, key) != expression(&self.project, key));
        let focus = self.note_to_show(&dragged).map_or(FocusTarget::Global, |key| self.focus_on_selected(key));
        (changed, focus)
    }
}
