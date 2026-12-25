//! Dragging notes and what is drawn in the lanes below them.

use std::collections::BTreeSet;

use daw_core::{ClipId, ClipKind, DawHost, MidiEventKind, TrackId};
use daw_ui::{min_length, snap_to_grid, snap_to_grid_ceil, theme};
use gpui_kit::*;

use crate::ui::clip_detail::{MAX_PITCH, MIN_PITCH};
use super::{DRAG_THRESHOLD_PX, DragState};
use super::super::{
    DawApp, MidiLaneKind, MidiNoteResizeEdge, TimeSelection, resize_midi_note_start,
    shift_midi_note_start,
};

impl<H: DawHost> DawApp<H> {
    pub(super) fn drag_notes(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::MoveMidiNote {
            track_id,
            clip_id,
            note_idx,
            orig_pitch,
            orig_start_beat,
            orig_duration_beats,
            start_x,
            start_y,
            has_dragged,
        } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start_x).into();
        let dy: f32 = (ev.position.y - start_y).into();
        if !has_dragged {
            if dx.abs() < DRAG_THRESHOLD_PX && dy.abs() < DRAG_THRESHOLD_PX {
                return;
            }
            self.drag.state = Some(DragState::MoveMidiNote {
                track_id,
                clip_id,
                note_idx,
                orig_pitch,
                orig_start_beat,
                orig_duration_beats,
                start_x,
                start_y,
                has_dragged: true,
            });
        }
        let snap = self.detail_snap_beats();
        let delta_beats = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;
        let snapped_anchor = snap_to_grid(orig_start_beat + delta_beats, snap).max(0.0);
        let beat_shift = snapped_anchor - orig_start_beat;
        let delta_rows = (dy / theme().piano_roll.row_h).round() as i32;

        let mut updated = false;
        if self.drag.notes.is_empty() {
            let new_pitch = (orig_pitch as i32 - delta_rows)
                .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                as u8;
            updated = self.project.update_midi_note(
                track_id,
                clip_id,
                note_idx,
                new_pitch,
                snapped_anchor,
                orig_duration_beats,
            );
        } else {
            for &(idx, orig) in &self.drag.notes {
                let new_pitch = (orig.pitch as i32 - delta_rows)
                    .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                    as u8;
                let new_start = (orig.start_beat + beat_shift).max(0.0);
                if self.project.update_midi_note(
                    track_id,
                    clip_id,
                    idx,
                    new_pitch,
                    new_start,
                    orig.duration_beats,
                ) {
                    updated = true;
                }
            }
        }
        if updated {
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_note_edge(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::ResizeMidiNote {
            track_id,
            clip_id,
            note_idx,
            orig_pitch,
            orig_start_beat,
            orig_duration_beats,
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
                track_id,
                clip_id,
                note_idx,
                orig_pitch,
                orig_start_beat,
                orig_duration_beats,
                edge,
                start_x,
                has_dragged: true,
            });
        }
        let snap = self.detail_snap_beats();
        let min_len = min_length(snap);
        let delta_beats = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;

        let mut updated = false;
        match edge {
            MidiNoteResizeEdge::End => {
                let new_anchor_dur =
                    snap_to_grid(orig_duration_beats + delta_beats, snap).max(min_len);
                let dur_shift = new_anchor_dur - orig_duration_beats;
                if self.drag.notes.is_empty() {
                    updated = self.project.update_midi_note(
                        track_id,
                        clip_id,
                        note_idx,
                        orig_pitch,
                        orig_start_beat,
                        new_anchor_dur,
                    );
                } else {
                    for &(idx, orig) in &self.drag.notes {
                        let new_dur = (orig.duration_beats + dur_shift).max(min_len);
                        if self.project.update_midi_note(
                            track_id,
                            clip_id,
                            idx,
                            orig.pitch,
                            orig.start_beat,
                            new_dur,
                        ) {
                            updated = true;
                        }
                    }
                }
            }
            MidiNoteResizeEdge::Start => {
                let (new_anchor_start, new_anchor_dur) = resize_midi_note_start(
                    orig_start_beat,
                    orig_duration_beats,
                    delta_beats,
                    snap,
                    min_len,
                );
                let start_shift = new_anchor_start - orig_start_beat;
                if self.drag.notes.is_empty() {
                    updated = self.project.update_midi_note(
                        track_id,
                        clip_id,
                        note_idx,
                        orig_pitch,
                        new_anchor_start,
                        new_anchor_dur,
                    );
                } else {
                    for &(idx, orig) in &self.drag.notes {
                        let (new_start, new_dur) = shift_midi_note_start(
                            orig.start_beat,
                            orig.duration_beats,
                            start_shift,
                            min_len,
                        );
                        if self.project.update_midi_note(
                            track_id,
                            clip_id,
                            idx,
                            orig.pitch,
                            new_start,
                            new_dur,
                        ) {
                            updated = true;
                        }
                    }
                }
            }
        }
        if updated {
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_new_note(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::DrawMidiNote {
            track_id,
            clip_id,
            note_idx,
            pitch,
            start_beat,
            start_x,
        } = drag else {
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
        if self
            .project
            .update_midi_note(track_id, clip_id, note_idx, pitch, start_beat, new_dur)
        {
            self.notify_clip_detail(cx);
        }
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
            let snap = self.detail_snap_beats();
            let snapped_start = Self::snap_beat(raw_start, snap);
            let snapped_cur = Self::snap_beat(raw_cur, snap);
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

            self.selection.notes = if additive {
                self.drag.marquee_notes.clone()
            } else {
                BTreeSet::new()
            };
            let mut origin = 0.0;
            if let Some(clip) = self.project.clip(track_id, clip_id) {
                origin = clip.timeline(self.project.bpm).origin();
                if let ClipKind::Midi(midi) = &clip.kind {
                    for (idx, note) in midi.notes.iter().enumerate() {
                        let n_end = note.start_beat + note.duration_beats;
                        let time_hit = n_end > beat_min && note.start_beat < beat_max;
                        let pitch_hit = note.pitch >= pitch_lo && note.pitch <= pitch_hi;
                        if time_hit && pitch_hit {
                            self.selection.notes.insert(idx);
                        }
                    }
                }
            }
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
        for &(idx, orig_note) in &self.drag.notes {
            match lane {
                MidiLaneKind::Velocity => {
                    let delta_vel = (delta_norm * 126.0).round() as i32;
                    let v = (orig_note.velocity as i32 + delta_vel).clamp(1, 127) as u8;
                    changed |= self.project.set_midi_note_velocity(track_id, clip_id, idx, v);
                }
                MidiLaneKind::Probability => {
                    let p = ((orig_note.probability + delta_norm).clamp(0.0, 1.0) * 100.0)
                        .round()
                        / 100.0;
                    changed |= self
                        .project
                        .set_midi_note_probability(track_id, clip_id, idx, p);
                }
            }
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
            orig_vel_amount,
            orig_prob_amount,
        } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start_x).into();
        let dy: f32 = (start_y - ev.position.y).into();
        let delta = dx + dy;
        match lane {
            MidiLaneKind::Velocity => {
                let next = (orig_vel_amount as f32 + delta * 0.5).round().clamp(1.0, 127.0)
                    as u8;
                if next != self.midi_lanes.velocity_amount {
                    self.midi_lanes.velocity_amount = next;
                    self.notify_clip_detail(cx);
                }
            }
            MidiLaneKind::Probability => {
                let next = ((orig_prob_amount + delta * 0.005).clamp(0.05, 1.0) * 20.0)
                    .round()
                    / 20.0;
                if (next - self.midi_lanes.probability_amount).abs() > 1e-4 {
                    self.midi_lanes.probability_amount = next;
                    self.notify_clip_detail(cx);
                }
            }
        }
    }

    /// A click between the notes places the insert marker.
    pub(super) fn click_beside_notes(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let b = self.detail.bounds.get();
        let lx = f32::from(start_x - b.origin.x).max(0.0) + self.detail.view.scroll_x;
        let rel_beat = Self::snap_beat(
            (lx / self.detail.view.px_per_beat.max(1.0)) as f64,
            self.detail_snap_beats(),
        );
        let clip_origin = self
            .project
            .clip(track_id, clip_id)
            .map(|c| c.timeline(self.project.bpm).origin())
            .unwrap_or(0.0);
        let arr_beat = (clip_origin + rel_beat).max(0.0);
        self.selection.time = Some(TimeSelection::point(track_id, arr_beat));
        self.set_insert_marker_beat(arr_beat, cx);
    }
}
