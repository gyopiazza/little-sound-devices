//! Dragging notes and what is drawn in the lanes below them.

use daw_core::{ClipId, DawHost, MidiEventKind, MidiNote, NoteKey, TrackId};
use daw_ui::{min_length, snap_to_grid, snap_to_grid_ceil, theme};
use gpui_kit::*;

use crate::ui::clip_detail::{MAX_PITCH, MIN_PITCH};
use super::{DRAG_THRESHOLD_PX, DragState};
use super::super::{
    DawApp, EditedClip, MidiNoteResizeEdge, TimeSelection, clamp_note_move, move_notes,
    resize_midi_note_start, shift_midi_note_start,
};

impl<H: DawHost> DawApp<H> {
    pub(super) fn drag_notes(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::MoveMidiNote { key, orig_start_beat, start, has_dragged } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start.x).into();
        let dy: f32 = (ev.position.y - start.y).into();
        if !has_dragged {
            if dx.abs() < DRAG_THRESHOLD_PX && dy.abs() < DRAG_THRESHOLD_PX {
                return;
            }
            self.drag.state = Some(DragState::MoveMidiNote {
                key,
                orig_start_beat,
                start,
                has_dragged: true,
            });
        }
        let delta_beats = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;
        let delta_rows = (dy / theme().piano_roll.row_h).round() as i32;
        let grabbed = self.detail_offset(key.track_id, key.clip_id) + orig_start_beat;
        let beats = self.snap_detail_beat(grabbed + delta_beats) - grabbed;
        let (beats, semitones) = clamp_note_move(&self.drag.notes, beats, -delta_rows);
        if move_notes(&mut self.project, &self.drag.notes, beats, semitones) {
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_note_edge(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::ResizeMidiNote {
            key,
            orig_start_beat,
            orig_length_beats,
            edge,
            start_x,
            has_dragged,
        } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start_x).into();
        if !has_dragged {
            if dx.abs() < DRAG_THRESHOLD_PX {
                return;
            }
            self.drag.state = Some(DragState::ResizeMidiNote {
                key,
                orig_start_beat,
                orig_length_beats,
                edge,
                start_x,
                has_dragged: true,
            });
        }
        let snap = self.detail_snap_beats();
        let min_len = min_length(snap);
        let delta_beats = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;
        let offset = self.detail_offset(key.track_id, key.clip_id);
        // Start of the grabbed note on the grid of several clips.
        let on_grid = self.detail_grid_shift().map(|shift| shift + offset + orig_start_beat);
        // How far the edge of the grabbed note moves.
        let shift = match edge {
            MidiNoteResizeEdge::End => {
                // On its own grid, the length of a note is snapped, wherever the note starts.
                let from = on_grid.unwrap_or(0.0);
                let end = snap_to_grid(from + orig_length_beats + delta_beats, snap);
                (end - from).max(min_len) - orig_length_beats
            }
            MidiNoteResizeEdge::Start => {
                let start = on_grid.unwrap_or(orig_start_beat);
                let (new_start, _) =
                    resize_midi_note_start(start, orig_length_beats, delta_beats, snap, min_len);
                new_start - start
            }
        };

        let mut updated = false;
        for (key, orig) in &self.drag.notes {
            let mut note = orig.clone();
            match edge {
                MidiNoteResizeEdge::End => {
                    note.duration_beats = (orig.duration_beats + shift).max(min_len);
                }
                MidiNoteResizeEdge::Start => {
                    let (start_beat, duration_beats) =
                        shift_midi_note_start(orig.start_beat, orig.duration_beats, shift, min_len);
                    note.set_start(start_beat, duration_beats);
                }
            }
            updated |= self.project.set_midi_note(*key, note);
        }
        if updated {
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_new_note(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::DrawMidiNote { key, beat, start_x } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start_x).into();
        let snap = self.detail_snap_beats();
        let new_dur = if dx <= 3.0 {
            self.detail_default_note_len()
        } else {
            let raw_dur = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;
            snap_to_grid_ceil(raw_dur, snap).max(min_length(snap))
        };
        // From the last, so that the others keep their index.
        for (part, _) in self.drag.notes.drain(..).skip(1).rev() {
            self.project.remove_midi_note(part.track_id, part.clip_id, part.index);
        }
        let Some(note) = self.project.midi_note(key).cloned() else {
            return;
        };
        let mut parts = self.drawn_parts(key, beat, new_dur).into_iter();
        let Some((.., duration_beats)) = parts.next() else {
            return;
        };
        let note = MidiNote { duration_beats, ..note };
        self.project.set_midi_note(key, note.clone());
        self.drag.notes.push((key, note.clone()));
        for ((track_id, clip_id), start_beat, duration_beats) in parts {
            let part = MidiNote { start_beat, duration_beats, ..note.clone() };
            if let Some(index) = self.project.add_midi_note(track_id, clip_id, part.clone()) {
                self.drag.notes.push((NoteKey { track_id, clip_id, index }, part));
            }
        }
        self.selection.notes = self.drag.notes.iter().map(|&(key, _)| key).collect();
        self.notify_clip_detail(cx);
    }

    /// What a note drawn from a beat of the Clip Detail is in each clip: where it starts in the
    /// content, and how long it is. It ends with its own clip and goes on in those that start
    /// later, on the same track if there is a choice.
    fn drawn_parts(
        &self,
        key: NoteKey,
        beat: f64,
        duration: f64,
    ) -> Vec<((TrackId, ClipId), f64, f64)> {
        let clips = self.editable_clips();
        let Some(own) = clips.iter().find(|clip| clip.id() == (key.track_id, key.clip_id)) else {
            return Vec::new();
        };
        let start_beat = self.project.midi_note(key).map_or(0.0, |note| note.start_beat);
        let (end, mut covered) = (beat + duration, own.span().1);
        // On its own, a clip also takes notes outside of its region.
        if clips.len() == 1 || covered <= beat {
            return vec![(own.id(), start_beat, duration)];
        }
        let mut parts = vec![(own.id(), start_beat, end.min(covered) - beat)];
        let later = |clip: &&EditedClip, from: f64| {
            (from - 1e-6..end - 1e-6).contains(&clip.span().0)
        };
        let order = |clip: &EditedClip| (clip.span().0, clip.track_id != key.track_id);
        while let Some(next) = clips.iter().filter(|clip| later(clip, covered)).min_by(|a, b| {
            let ((a, a_other), (b, b_other)) = (order(a), order(b));
            a.total_cmp(&b).then(a_other.cmp(&b_other))
        }) {
            let (start, stop) = next.span();
            parts.push((next.id(), next.timeline.first_content(), end.min(stop) - start));
            covered = stop;
        }
        parts
    }

    pub(super) fn drag_note_marquee(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::MarqueeSelectNotes {
            track_id,
            clip_id,
            start_x,
            start_y,
            additive,
            has_dragged,
            ..
        } = drag else {
            return;
        };
        let dx = f32::from(ev.position.x - start_x).abs();
        let dy = f32::from(ev.position.y - start_y).abs();
        let dragged = has_dragged || dx >= DRAG_THRESHOLD_PX || dy >= DRAG_THRESHOLD_PX;
        self.drag.state = Some(DragState::MarqueeSelectNotes {
            track_id,
            clip_id,
            start_x,
            start_y,
            current_x: ev.position.x,
            current_y: ev.position.y,
            additive,
            has_dragged: dragged,
        });
        if dragged {
            let b = self.detail.bounds.get();
            let ppb = self.detail.view.px_per_beat.max(1.0);
            let scroll_x = self.detail.view.scroll_x;
            let scroll_y = self.detail.scroll_y;
            let lx0 = f32::from(start_x - b.origin.x) + scroll_x;
            let lx1 = f32::from(ev.position.x - b.origin.x) + scroll_x;
            let ly0 = f32::from(start_y - b.origin.y) + scroll_y;
            let ly1 = f32::from(ev.position.y - b.origin.y) + scroll_y;

            let raw_start = (lx0 / ppb).max(0.0) as f64;
            let raw_cur = (lx1 / ppb).max(0.0) as f64;
            let snapped_start = self.snap_detail_beat(raw_start);
            let snapped_cur = self.snap_detail_beat(raw_cur);
            let sel_min = snapped_start.min(snapped_cur);
            let sel_max = snapped_start.max(snapped_cur);
            let has_time_frame = sel_max - sel_min > 1e-4;

            let (beat_min, beat_max) = if has_time_frame {
                (sel_min, sel_max)
            } else {
                (raw_start.min(raw_cur), raw_start.max(raw_cur))
            };
            let row_min = (ly0.min(ly1) / theme().piano_roll.row_h).floor() as i32;
            let row_max = (ly0.max(ly1) / theme().piano_roll.row_h).floor() as i32;
            let pitch_hi = (MAX_PITCH as i32 - row_min)
                .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                as u8;
            let pitch_lo = (MAX_PITCH as i32 - row_max)
                .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                as u8;

            let touched = self.editable_notes().filter(|(_, note, (start, end))| {
                *end > beat_min && *start < beat_max && (pitch_lo..=pitch_hi).contains(&note.pitch)
            });
            let touched: Vec<NoteKey> = touched.map(|(key, ..)| key).collect();
            // Empty unless the marquee adds to it.
            self.selection.notes = self.drag.marquee_notes.clone();
            self.selection.notes.extend(touched);
            let origin = self.detail_timeline().map_or(0.0, |timeline| timeline.origin());
            if has_time_frame {
                let abs_start = (origin + snapped_start).max(0.0);
                let abs_cur = (origin + snapped_cur).max(0.0);
                self.selection.time =
                    Some(TimeSelection::range(track_id, track_id, abs_start, abs_cur));
                self.insert_marker_beat = abs_start.min(abs_cur);
                self.selection.last_midi_timespan = Some((
                    track_id,
                    clip_id,
                    abs_start.min(abs_cur),
                    abs_start.max(abs_cur),
                ));
            } else {
                self.selection.time = None;
            }
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_piano_key(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::AuditionPianoKey {
            track_id,
            active_pitch,
        } = drag else {
            return;
        };
        let ly = self.detail_content_y(ev.position.y);
        let row_idx = (ly / theme().piano_roll.row_h).floor() as i32;
        let new_pitch =
            (MAX_PITCH as i32 - row_idx).clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
        if new_pitch != active_pitch {
            self.send_live_midi(
                track_id,
                MidiEventKind::NoteOff {
                    channel: 0,
                    note: active_pitch,
                    velocity: 0,
                },
            );
            self.send_live_midi(
                track_id,
                MidiEventKind::NoteOn {
                    channel: 0,
                    note: new_pitch,
                    velocity: 100,
                },
            );
            self.drag.state = Some(DragState::AuditionPianoKey {
                track_id,
                active_pitch: new_pitch,
            });
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_lane_marker(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::EditMidiLaneMarker {
            track_id,
            clip_id,
            lane,
            note_idx,
            start_y,
            lane_height,
            orig_norm,
            ..
        } = drag else {
            return;
        };
        // Fine-tune with Shift (0.25x sensitivity), standard 1:1 vertical drag otherwise.
        let dy: f32 = (start_y - ev.position.y).into();
        let sens = if ev.modifiers.shift { 0.25 } else { 1.0 };
        let delta_norm = (dy / lane_height.max(1.0)) * sens;
        let next_norm = (orig_norm + delta_norm).clamp(0.0, 1.0);
        self.drag.state = Some(DragState::EditMidiLaneMarker {
            track_id,
            clip_id,
            lane,
            note_idx,
            start_y,
            lane_height,
            orig_norm,
            current_norm: next_norm,
        });

        let mut changed = false;
        for &(key, ref orig_note) in &self.drag.notes {
            changed |= lane.offset_value(&mut self.project, key, orig_note, delta_norm);
        }
        if changed {
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_lane_line(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::DrawMidiLane {
            track_id,
            clip_id,
            lane,
            start_x,
            start_y,
            prev_x,
            ramp,
            ..
        } = drag else {
            return;
        };
        let effective_ramp = ramp || ev.modifiers.alt;
        let end_y = if effective_ramp && ev.modifiers.shift {
            start_y
        } else {
            ev.position.y
        };
        self.drag.state = Some(DragState::DrawMidiLane {
            track_id,
            clip_id,
            lane,
            start_x,
            start_y,
            prev_x: ev.position.x,
            current_x: ev.position.x,
            current_y: end_y,
            ramp: effective_ramp,
        });
        if effective_ramp {
            let start_norm = self.midi_lane_norm_at_y(lane, start_y);
            let end_norm = self.midi_lane_norm_at_y(lane, end_y);
            let _ = self.apply_midi_lane_ramp(
                track_id,
                clip_id,
                lane,
                start_x,
                start_norm,
                ev.position.x,
                end_norm,
            );
        } else {
            let norm = self.midi_lane_norm_at_y(lane, ev.position.y);
            let _ = self.paint_midi_lane_span(
                track_id,
                clip_id,
                lane,
                prev_x,
                ev.position.x,
                norm,
            );
        }
        self.notify_clip_detail(cx);
    }

    pub(super) fn drag_random_amount(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::AdjustMidiLaneRandomAmount {
            lane,
            start_x,
            start_y,
            orig_amount,
        } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start_x).into();
        let dy: f32 = (start_y - ev.position.y).into();
        let next = lane.drag_amount(orig_amount, dx + dy);
        let amount = self.midi_lanes.amount_mut(lane);
        if (std::mem::replace(amount, next) - next).abs() > 1e-4 {
            self.notify_clip_detail(cx);
        }
    }

    /// A click between the notes places the insert marker.
    pub(super) fn click_beside_notes(
        &mut self,
        track_id: TrackId,
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let b = self.detail.bounds.get();
        let lx = f32::from(start_x - b.origin.x).max(0.0) + self.detail.view.scroll_x;
        let rel_beat =
            self.snap_detail_beat((lx / self.detail.view.px_per_beat.max(1.0)) as f64);
        let origin = self.detail_timeline().map_or(0.0, |timeline| timeline.origin());
        let arr_beat = (origin + rel_beat).max(0.0);
        self.selection.time = Some(TimeSelection::point(track_id, arr_beat));
        self.set_insert_marker_beat(arr_beat, cx);
    }
}
