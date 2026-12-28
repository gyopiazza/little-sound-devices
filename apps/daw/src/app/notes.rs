//! Editing the notes of a MIDI clip and their velocity and probability.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use daw_core::{
    ClipId, DawHost, Edit, EngineCommand, FocusTarget, MidiEventKind, MidiNote, NoteKey, Project,
    TrackId, nudge_beat_snapped,
};
use daw_ui::{snap_to_grid, theme};
use gpui_kit::*;

use crate::ui::clip_detail::{MAX_PITCH, MIN_PITCH};
use super::{ActivePanel, DawApp, DragState, EditedClip};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiNoteResizeEdge {
    Start,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiLaneKind {
    Velocity,
    Probability,
}

/// Compute the new `(start_beat, duration_beats)` when resizing a MIDI note from its beginning.
/// Keeps the note's end beat pinned, clamps `start_beat >= 0.0`, and preserves at least
/// `min_len.min(orig_duration_beats)` so short notes never jump left when dragged right.
pub(super) fn resize_midi_note_start(
    orig_start_beat: f64,
    orig_duration_beats: f64,
    delta_beats: f64,
    snap: f64,
    min_len: f64,
) -> (f64, f64) {
    let orig_end = orig_start_beat + orig_duration_beats;
    let eff_min_len = min_len.min(orig_duration_beats);
    let max_start = (orig_end - eff_min_len).max(0.0);
    let new_start = snap_to_grid(orig_start_beat + delta_beats, snap).clamp(0.0, max_start);
    let new_dur = (orig_end - new_start).max(eff_min_len);
    (new_start, new_dur)
}

/// Apply an already-snapped `start_shift` to a selected MIDI note while keeping its end pinned.
pub(super) fn shift_midi_note_start(
    orig_start_beat: f64,
    orig_duration_beats: f64,
    start_shift: f64,
    min_len: f64,
) -> (f64, f64) {
    let orig_end = orig_start_beat + orig_duration_beats;
    let eff_min_len = min_len.min(orig_duration_beats);
    let max_start = (orig_end - eff_min_len).max(0.0);
    let new_start = (orig_start_beat + start_shift).clamp(0.0, max_start);
    let new_dur = (orig_end - new_start).max(eff_min_len);
    (new_start, new_dur)
}

/// Limit how far notes move together, so that none of them leaves the keys or the start of its clip.
pub(super) fn clamp_note_move(
    notes: &[(NoteKey, MidiNote)],
    beats: f64,
    semitones: i32,
) -> (f64, i32) {
    let first = notes.iter().map(|(_, n)| n.start_beat).fold(f64::INFINITY, f64::min);
    let lowest = notes.iter().map(|(_, n)| n.pitch).min().unwrap_or(MIN_PITCH);
    let highest = notes.iter().map(|(_, n)| n.pitch).max().unwrap_or(MAX_PITCH);
    let down = (i32::from(MIN_PITCH) - i32::from(lowest)).min(0);
    let up = (i32::from(MAX_PITCH) - i32::from(highest)).max(0);
    (beats.max(-first), semitones.clamp(down, up))
}

/// Put notes `beats` and `semitones` away from where they were.
pub(super) fn move_notes(
    project: &mut Project,
    notes: &[(NoteKey, MidiNote)],
    beats: f64,
    semitones: i32,
) -> bool {
    let mut moved = false;
    for &(key, note) in notes {
        moved |= project.update_midi_note(
            key.track_id,
            key.clip_id,
            key.index,
            note.pitch.saturating_add_signed(semitones as i8),
            note.start_beat + beats,
            note.duration_beats,
        );
    }
    moved
}

/// The velocity and probability lanes below the piano roll.
pub struct MidiLanes {
    pub show_velocity: bool,
    pub show_probability: bool,
    pub velocity_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub probability_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// How far randomizing may move a value.
    pub velocity_amount: u8,
    pub probability_amount: f32,
    pub(super) seed: u64,
}

impl Default for MidiLanes {
    fn default() -> Self {
        Self {
            show_velocity: true,
            show_probability: false,
            velocity_bounds: Rc::default(),
            probability_bounds: Rc::default(),
            velocity_amount: 20,
            probability_amount: 0.25,
            seed: 0x5A17_C0DE_1234_5678,
        }
    }
}

impl<H: DawHost> DawApp<H> {
    pub fn toggle_piano_roll_draw_mode(&mut self, cx: &mut Context<Self>) {
        self.piano_roll_draw_mode = !self.piano_roll_draw_mode;
        self.notify_clip_detail(cx);
    }

    pub fn toggle_velocity_lane(&mut self, cx: &mut Context<Self>) {
        self.midi_lanes.show_velocity = !self.midi_lanes.show_velocity;
        self.hover.lane_note = None;
        self.notify_clip_detail(cx);
    }

    pub fn toggle_probability_lane(&mut self, cx: &mut Context<Self>) {
        self.midi_lanes.show_probability = !self.midi_lanes.show_probability;
        self.hover.lane_note = None;
        self.notify_clip_detail(cx);
    }

    pub fn midi_lane_bounds(&self, lane: MidiLaneKind) -> Bounds<Pixels> {
        match lane {
            MidiLaneKind::Velocity => self.midi_lanes.velocity_bounds.get(),
            MidiLaneKind::Probability => self.midi_lanes.probability_bounds.get(),
        }
    }

    /// Map a window Y coordinate to normalized `[0.0, 1.0]` inside the given MIDI lane
    /// (top pad = `1.0`, bottom pad = `0.0`).
    pub fn midi_lane_norm_at_y(&self, lane: MidiLaneKind, window_y: Pixels) -> f32 {
        let sizes = &theme().piano_roll;
        let b = self.midi_lane_bounds(lane);
        let h = f32::from(b.size.height);
        let usable = (h - 2.0 * sizes.lane_padding).max(1.0);
        let ly = f32::from(window_y - b.origin.y);
        (1.0 - (ly - sizes.lane_padding) / usable).clamp(0.0, 1.0)
    }

    pub fn snapshot_all_notes_for_drag(&mut self, track_id: TrackId, clip_id: ClipId) {
        self.drag.notes.clear();
        if let Some(midi) = self.project.midi_clip(track_id, clip_id) {
            let notes = midi.notes.iter().enumerate();
            let key = |index| NoteKey { track_id, clip_id, index };
            self.drag.notes.extend(notes.map(|(i, &n)| (key(i), n)));
        }
    }

    /// Select a note that is about to be dragged, unless it already is, perhaps with others.
    fn grab_note(&mut self, key: NoteKey) {
        if !self.selection.notes.contains(&key) {
            self.selection.notes = [key].into();
        }
    }

    /// Add a note to the selection, or take it out.
    pub fn toggle_note(&mut self, key: NoteKey, cx: &mut Context<Self>) {
        if !self.selection.notes.remove(&key) {
            self.selection.notes.insert(key);
        }
        self.drop_time_selection(cx);
        self.notify_clip_detail(cx);
    }

    /// Whether a lane edit of a clip is limited to its selected notes.
    fn has_selected_notes(&self, clip_id: ClipId) -> bool {
        self.selection.notes.iter().any(|n| n.clip_id == clip_id)
    }

    pub fn start_edit_midi_lane_marker(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        note_idx: usize,
        window_y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let key = NoteKey { track_id, clip_id, index: note_idx };
        let Some(orig_note) = self.project.midi_note(key) else {
            return;
        };

        self.grab_note(key);
        self.drop_time_selection(cx);
        self.snapshot_selected_notes_for_drag();
        self.drag.notes.retain(|(note, _)| note.clip_id == clip_id);

        let count = self.drag.notes.len();
        let label = match lane {
            MidiLaneKind::Velocity => {
                if count > 1 {
                    "Edit MIDI Velocities"
                } else {
                    "Edit MIDI Velocity"
                }
            }
            MidiLaneKind::Probability => {
                if count > 1 {
                    "Edit MIDI Probabilities"
                } else {
                    "Edit MIDI Probability"
                }
            }
        };
        let selected = self.selection.notes.iter().copied().collect();
        self.begin_drag_undo(label, FocusTarget::midi_notes(&self.project, key, selected));

        let sizes = &theme().piano_roll;
        let b = self.midi_lane_bounds(lane);
        let lane_height = (f32::from(b.size.height) - 2.0 * sizes.lane_padding).max(24.0);
        let orig_norm = match lane {
            MidiLaneKind::Velocity => (orig_note.velocity.clamp(1, 127) as f32) / 127.0,
            MidiLaneKind::Probability => orig_note.probability.clamp(0.0, 1.0),
        };
        self.drag.state = Some(DragState::EditMidiLaneMarker {
            track_id,
            clip_id,
            lane,
            note_idx,
            start_y: window_y,
            lane_height,
            orig_norm,
            current_norm: orig_norm,
        });
        self.notify_clip_detail(cx);
    }

    pub fn start_draw_midi_lane(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        position: Point<Pixels>,
        ramp: bool,
        cx: &mut Context<Self>,
    ) {
        self.drop_time_selection(cx);
        self.snapshot_all_notes_for_drag(track_id, clip_id);
        let label = match (lane, ramp) {
            (MidiLaneKind::Velocity, true) => "Ramp MIDI Velocities",
            (MidiLaneKind::Velocity, false) => "Draw MIDI Velocities",
            (MidiLaneKind::Probability, true) => "Ramp MIDI Probabilities",
            (MidiLaneKind::Probability, false) => "Draw MIDI Probabilities",
        };
        self.begin_drag_undo(
            label,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat: 0.0,
            },
        );
        self.drag.state = Some(DragState::DrawMidiLane {
            track_id,
            clip_id,
            lane,
            start_x: position.x,
            start_y: position.y,
            prev_x: position.x,
            current_x: position.x,
            current_y: position.y,
            ramp,
        });
        if !ramp {
            let norm = self.midi_lane_norm_at_y(lane, position.y);
            self.paint_midi_lane_span(track_id, clip_id, lane, position.x, position.x, norm);
        }
        self.notify_clip_detail(cx);
    }

    pub fn start_adjust_midi_lane_random_amount(
        &mut self,
        lane: MidiLaneKind,
        position: Point<Pixels>,
    ) {
        self.drag.state = Some(DragState::AdjustMidiLaneRandomAmount {
            lane,
            start_x: position.x,
            start_y: position.y,
            orig_vel_amount: self.midi_lanes.velocity_amount,
            orig_prob_amount: self.midi_lanes.probability_amount,
        });
    }

    /// Freehand paint: set all targeted notes whose start X lies within `[x_a, x_b]` (with ±6px tolerance)
    /// to the normalized value `norm`.
    pub(super) fn paint_midi_lane_span(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        x_a: Pixels,
        x_b: Pixels,
        norm: f32,
    ) -> bool {
        let b = self.midi_lane_bounds(lane);
        let ox = f32::from(b.origin.x);
        let lo_x = f32::from(x_a).min(f32::from(x_b)) - ox - 6.0;
        let hi_x = f32::from(x_a).max(f32::from(x_b)) - ox + 6.0;
        let px_per_beat = self.detail.view.px_per_beat.max(1.0);
        let scroll_x = self.detail.view.scroll_x;
        let offset = self.detail_offset(track_id, clip_id);
        let has_sel = self.has_selected_notes(clip_id);

        let targets: Vec<usize> = self
            .drag.notes
            .iter()
            .filter_map(|&(key, note)| {
                if has_sel && !self.selection.notes.contains(&key) {
                    return None;
                }
                let nx = ((offset + note.start_beat) as f32) * px_per_beat - scroll_x;
                (nx >= lo_x && nx <= hi_x).then_some(key.index)
            })
            .collect();

        let mut changed = false;
        for idx in targets {
            let did = match lane {
                MidiLaneKind::Velocity => {
                    let v = (norm * 126.0).round() as u8 + 1;
                    self.project.set_midi_note_velocity(track_id, clip_id, idx, v)
                }
                MidiLaneKind::Probability => {
                    let p = (norm * 100.0).round() / 100.0;
                    self.project
                        .set_midi_note_probability(track_id, clip_id, idx, p)
                }
            };
            changed |= did;
        }
        changed
    }

    /// Linear ramp: restore notes outside `[start_x, current_x]` from `drag_orig_notes` and
    /// linearly interpolate targeted notes inside `[start_x, current_x]`.
    pub(super) fn apply_midi_lane_ramp(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        start_x: Pixels,
        start_norm: f32,
        end_x: Pixels,
        end_norm: f32,
    ) -> bool {
        let b = self.midi_lane_bounds(lane);
        let ox = f32::from(b.origin.x);
        let x0 = f32::from(start_x) - ox;
        let x1 = f32::from(end_x) - ox;
        let lo_x = x0.min(x1) - 4.0;
        let hi_x = x0.max(x1) + 4.0;
        let span = x1 - x0;
        let px_per_beat = self.detail.view.px_per_beat.max(1.0);
        let scroll_x = self.detail.view.scroll_x;
        let offset = self.detail_offset(track_id, clip_id);
        let has_sel = self.has_selected_notes(clip_id);

        let mut changed = false;
        for &(key, orig_note) in &self.drag.notes {
            if has_sel && !self.selection.notes.contains(&key) {
                continue;
            }
            let idx = key.index;
            let nx = ((offset + orig_note.start_beat) as f32) * px_per_beat - scroll_x;
            let did = if nx >= lo_x && nx <= hi_x {
                let t = if span.abs() < 1.0 {
                    1.0
                } else {
                    ((nx - x0) / span).clamp(0.0, 1.0)
                };
                let norm = (start_norm + (end_norm - start_norm) * t).clamp(0.0, 1.0);
                match lane {
                    MidiLaneKind::Velocity => {
                        let v = (norm * 126.0).round() as u8 + 1;
                        self.project.set_midi_note_velocity(track_id, clip_id, idx, v)
                    }
                    MidiLaneKind::Probability => {
                        let p = (norm * 100.0).round() / 100.0;
                        self.project
                            .set_midi_note_probability(track_id, clip_id, idx, p)
                    }
                }
            } else {
                match lane {
                    MidiLaneKind::Velocity => self.project.set_midi_note_velocity(
                        track_id,
                        clip_id,
                        idx,
                        orig_note.velocity,
                    ),
                    MidiLaneKind::Probability => self.project.set_midi_note_probability(
                        track_id,
                        clip_id,
                        idx,
                        orig_note.probability,
                    ),
                }
            };
            changed |= did;
        }
        changed
    }

    /// Randomize velocity or probability for selected notes (or all notes in the clip if none selected)
    /// within `±amount` of each note's current value.
    pub fn randomize_midi_lane(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        cx: &mut Context<Self>,
    ) {
        let Some(note_count) = self.project.midi_clip(track_id, clip_id).map(|m| m.notes.len()) else {
            return;
        };
        let targets: Vec<usize> = if self.has_selected_notes(clip_id) {
            let selected = self.selection.notes.iter().filter(|n| n.clip_id == clip_id);
            selected.map(|n| n.index).collect()
        } else {
            (0..note_count).collect()
        };
        if targets.is_empty() {
            return;
        }

        let before = self.project.clone();
        let vel_amt = self.midi_lanes.velocity_amount as i32;
        let prob_amt = self.midi_lanes.probability_amount;
        let mut changed = false;

        for &idx in &targets {
            // SplitMix64 step -> [-1.0, 1.0]
            self.midi_lanes.seed = self.midi_lanes.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.midi_lanes.seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let u = ((z >> 40) as f32) * (2.0 / 16_777_216.0) - 1.0;

            let key = NoteKey { track_id, clip_id, index: idx };
            let Some(note) = self.project.midi_note(key) else { continue };
            match lane {
                MidiLaneKind::Velocity => {
                    let delta = (u * (vel_amt as f32)).round() as i32;
                    let next_v = (note.velocity as i32 + delta).clamp(1, 127) as u8;
                    changed |= self
                        .project
                        .set_midi_note_velocity(track_id, clip_id, idx, next_v);
                }
                MidiLaneKind::Probability => {
                    let next_p = ((note.probability + u * prob_amt).clamp(0.0, 1.0) * 100.0).round()
                        / 100.0;
                    changed |= self
                        .project
                        .set_midi_note_probability(track_id, clip_id, idx, next_p);
                }
            }
        }

        if changed {
            let label = match lane {
                MidiLaneKind::Velocity => "Randomize MIDI Velocities",
                MidiLaneKind::Probability => "Randomize MIDI Probabilities",
            };
            self.record_undo(Edit::new(
                label,
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: 0.0,
                },
            ));
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
        }
    }

    /// Reset a single note's velocity (to `100`) or probability (to `1.0`) with undo.
    pub fn reset_midi_lane_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        note_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let changed = match lane {
            MidiLaneKind::Velocity => {
                self.project
                    .set_midi_note_velocity(track_id, clip_id, note_idx, 100)
            }
            MidiLaneKind::Probability => {
                self.project
                    .set_midi_note_probability(track_id, clip_id, note_idx, 1.0)
            }
        };
        if changed {
            let label = match lane {
                MidiLaneKind::Velocity => "Reset MIDI Velocity",
                MidiLaneKind::Probability => "Reset MIDI Probability",
            };
            self.record_undo(Edit::new(
                label,
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: 0.0,
                },
            ));
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
        }
    }

    /// Nudge selected MIDI note(s) horizontally by one detail snap-grid step in `beat_direction`
    /// (`> 0` right, `< 0` left, snapping off-grid selections to the grid first) and/or vertically
    /// by `delta_pitch` semitones, preserving relative offsets and clamping to valid bounds.
    pub fn nudge_selected_midi_notes(
        &mut self,
        beat_direction: i32,
        delta_pitch: i32,
        cx: &mut Context<Self>,
    ) {
        if beat_direction == 0 && delta_pitch == 0 {
            return;
        }
        let clips = self.editable_clips();
        let selected = || clips.iter().flat_map(|c| c.selected_notes().map(move |n| (c.offset, n)));
        let origs: Vec<(NoteKey, MidiNote)> = selected().map(|(_, (key, &note))| (key, note)).collect();
        let keys: Vec<NoteKey> = origs.iter().map(|&(key, _)| key).collect();
        let Some(shown) = self.note_to_show(&keys) else {
            return;
        };

        let beats = if beat_direction == 0 {
            0.0
        } else {
            let shift = self.detail_grid_shift().unwrap_or(0.0);
            let starts = selected().map(|(offset, (_, note))| shift + offset + note.start_beat);
            let first = starts.fold(f64::INFINITY, f64::min);
            nudge_beat_snapped(first, self.detail_grid_step(), beat_direction) - first
        };
        let (beats, semitones) = clamp_note_move(&origs, beats, delta_pitch);
        if beats.abs() < 1e-9 && semitones == 0 {
            return;
        }

        let before = self.project.clone();
        if move_notes(&mut self.project, &origs, beats, semitones) {
            let label = if origs.len() == 1 {
                "Move MIDI Note"
            } else {
                "Move MIDI Notes"
            };
            let focus_before = FocusTarget::midi_notes(&before, shown, keys.clone());
            let focus_after = FocusTarget::midi_notes(&self.project, shown, keys);
            self.record_undo(Edit::new(label, before, focus_before).then_focus(focus_after));
            self.sync_tracks_clips_only(origs.iter().map(|(key, _)| key.track_id));
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    /// Default length for a newly drawn note: the snap step, or the visible grid
    /// division when snapping is off.
    pub(super) fn detail_default_note_len(&self) -> f64 {
        let snap = self.detail_snap_beats();
        if snap > 0.0 {
            snap
        } else {
            self.detail_grid_step()
        }
    }

    /// Press a note to move it, or an edge of it to resize it, together with the other selected
    /// notes. Shift adds it to the selection. Its clip becomes the active one.
    pub fn press_midi_note(
        &mut self,
        key: NoteKey,
        edge: Option<MidiNoteResizeEdge>,
        position: Point<Pixels>,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(orig) = self.project.midi_note(key) else {
            return;
        };
        self.activate_clip(key.track_id, key.clip_id, cx);
        if edge.is_none() && shift {
            self.toggle_note(key, cx);
            return;
        }
        self.grab_note(key);
        if edge.is_none() {
            self.drop_time_selection(cx);
        }
        self.snapshot_selected_notes_for_drag();
        let selected: Vec<NoteKey> = self.selection.notes.iter().copied().collect();
        let label = match (edge, selected.len()) {
            (Some(_), 1) => "Resize MIDI Note",
            (Some(_), _) => "Resize MIDI Notes",
            (None, 1) => "Move MIDI Note",
            (None, _) => "Move MIDI Notes",
        };
        self.begin_drag_undo(label, FocusTarget::midi_notes(&self.project, key, selected));
        let has_dragged = false;
        self.drag.state = Some(match edge {
            Some(edge) => {
                DragState::ResizeMidiNote { key, orig, edge, start_x: position.x, has_dragged }
            }
            None => DragState::MoveMidiNote { key, orig, start: position, has_dragged },
        });
        self.notify_clip_detail(cx);
    }

    /// The clip that a note drawn at a beat of the Clip Detail goes into, and the content beat it
    /// starts at there. Of several clips, that is one that plays then, the active one first.
    pub(super) fn draw_target(&self, beat: f64) -> Option<(TrackId, ClipId, f64)> {
        let clips = self.editable_clips();
        let at = self.detail_timeline()?.to_arrangement(beat);
        // Over a repeat, the note goes to where it is repeated from.
        let playing = |c: &EditedClip| {
            let elapsed = at - c.clip.start_beat;
            let content_beat = c.timeline.playing_at(at.max(c.clip.start_beat))?;
            (elapsed > -1e-6 && elapsed < c.clip.length_beats - 1e-6)
                .then_some((c.track_id, c.clip.id, content_beat))
        };
        if clips.len() > 1
            && let Some(target) = clips.iter().find_map(playing)
        {
            return Some(target);
        }
        let active = clips.first()?;
        let start_beat = beat - active.offset;
        (start_beat > -1e-6).then_some((active.track_id, active.clip.id, start_beat))
    }

    /// Begin drawing a new MIDI note at `pitch` and a beat of the Clip Detail, and stretching its
    /// duration as the user drags.
    pub fn start_draw_midi_note(
        &mut self,
        pitch: u8,
        beat: f64,
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some((track_id, clip_id, start_beat)) = self.draw_target(beat) else {
            return;
        };
        self.activate_clip(track_id, clip_id, cx);
        let note_len = self.detail_default_note_len();
        self.begin_drag_undo(
            "Add MIDI Note",
            FocusTarget::MidiNote { track_id, clip_id, pitch, start_beat, notes: Vec::new() },
        );
        let note = MidiNote::new(pitch, 100, start_beat, note_len);
        if let Some(index) = self.project.add_midi_note(track_id, clip_id, note) {
            let key = NoteKey { track_id, clip_id, index };
            self.selection.notes = [key].into();
            self.drag.state = Some(DragState::DrawMidiNote { key, pitch, start_beat, start_x });
            self.notify_clip_detail(cx);
        } else {
            self.drag.undo = None;
        }
    }

    /// Begin a marquee selection drag in the Piano Roll.
    pub fn start_marquee_select_notes(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        pos: Point<Pixels>,
        additive: bool,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::ClipDetail;
        if additive {
            self.drag.marquee_notes = self.selection.notes.clone();
        } else {
            self.drag.marquee_notes.clear();
            self.selection.notes.clear();
        }
        self.drag.state = Some(DragState::MarqueeSelectNotes {
            track_id,
            clip_id,
            start_x: pos.x,
            start_y: pos.y,
            current_x: pos.x,
            current_y: pos.y,
            additive,
            has_dragged: false,
        });
        self.notify_clip_detail(cx);
    }

    /// Send an immediate live MIDI event (NoteOn / NoteOff) to `track_id`'s instrument chain.
    pub fn send_live_midi(&mut self, track_id: TrackId, event: MidiEventKind) {
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::LiveMidiEvent { track_id, event });
        }
    }

    /// Press a piano key on the left piano keyboard to audition it via live MIDI (supports glissando drag).
    pub fn start_piano_audition(&mut self, track_id: TrackId, pitch: u8, cx: &mut Context<Self>) {
        self.active_panel = ActivePanel::ClipDetail;
        self.send_live_midi(
            track_id,
            MidiEventKind::NoteOn {
                channel: 0,
                note: pitch,
                velocity: 100,
            },
        );
        self.drag.state = Some(DragState::AuditionPianoKey {
            track_id,
            active_pitch: pitch,
        });
        self.notify_clip_detail(cx);
    }

    /// Pitch currently being auditioned on the piano roll keyboard, if any.
    #[inline]
    pub fn active_audition_pitch(&self) -> Option<u8> {
        match self.drag.state {
            Some(DragState::AuditionPianoKey { active_pitch, .. }) => Some(active_pitch),
            _ => None,
        }
    }

    /// Add notes to their clips as one edit, and select them.
    pub(super) fn add_midi_notes(
        &mut self,
        label: &str,
        notes: Vec<(TrackId, ClipId, MidiNote)>,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let mut added = Vec::with_capacity(notes.len());
        for (track_id, clip_id, note) in notes {
            let index = self.project.add_midi_note(track_id, clip_id, note);
            added.extend(index.map(|index| NoteKey { track_id, clip_id, index }));
        }
        self.selection.notes = added.iter().copied().collect();
        if let Some(shown) = self.note_to_show(&added) {
            let focus_before = FocusTarget::Clip {
                track_id: shown.track_id,
                clip_id: shown.clip_id,
                start_beat: 0.0,
            };
            self.sync_tracks_clips_only(added.iter().map(|n| n.track_id));
            let focus_after = FocusTarget::midi_notes(&self.project, shown, added);
            self.record_undo(Edit::new(label, before, focus_before).then_focus(focus_after));
        }
        self.notify_clip_detail(cx);
        self.notify_arrangement(cx);
    }

    pub fn delete_midi_notes(&mut self, notes: &BTreeSet<NoteKey>, cx: &mut Context<Self>) {
        let notes: Vec<NoteKey> =
            notes.iter().copied().filter(|&n| self.project.midi_note(n).is_some()).collect();
        let Some(shown) = self.note_to_show(&notes) else {
            return;
        };
        let before = self.project.clone();
        // From the last, so that the others keep their index.
        for note in notes.iter().rev() {
            self.project.remove_midi_note(note.track_id, note.clip_id, note.index);
        }
        self.selection.notes.clear();
        self.hover.note = None;
        let label = if notes.len() == 1 {
            "Delete MIDI Note"
        } else {
            "Delete MIDI Notes"
        };
        self.sync_tracks_clips_only(notes.iter().map(|n| n.track_id));
        let focus_after = FocusTarget::midi_notes(&before, shown, Vec::new());
        let focus_before = FocusTarget::midi_notes(&before, shown, notes);
        self.record_undo(Edit::new(label, before, focus_before).then_focus(focus_after));
        self.notify_clip_detail(cx);
        self.notify_arrangement(cx);
    }

    pub fn delete_selected_midi_notes(&mut self, cx: &mut Context<Self>) {
        let notes = std::mem::take(&mut self.selection.notes);
        self.delete_midi_notes(&notes, cx);
    }

    /// Remember the selected notes at the start of a drag, so that they keep their relative
    /// offsets and durations.
    pub fn snapshot_selected_notes_for_drag(&mut self) {
        let selected = self.selection.notes.iter();
        self.drag.notes =
            selected.filter_map(|&key| Some((key, self.project.midi_note(key)?))).collect();
    }
}
