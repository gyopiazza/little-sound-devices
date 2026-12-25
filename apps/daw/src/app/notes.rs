//! Editing the notes of a MIDI clip and their velocity and probability.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{
    ClipId, ClipKind, DawHost, Edit, EngineCommand, FocusTarget, MidiEventKind, MidiNote, TrackId,
    nudge_beat_snapped,
};
use daw_ui::{snap_to_grid, theme};
use gpui_kit::*;

use crate::ui::clip_detail::{MAX_PITCH, MIN_PITCH};
use super::{ActivePanel, DawApp, DragState};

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
        if let Some(clip) = self.project.clip(track_id, clip_id) {
            if let ClipKind::Midi(midi) = &clip.kind {
                self.drag.notes
                    .extend(midi.notes.iter().enumerate().map(|(i, &n)| (i, n)));
            }
        }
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
        let Some(orig_note) = self.project.clip(track_id, clip_id).and_then(|c| {
            if let ClipKind::Midi(m) = &c.kind {
                m.notes.get(note_idx).copied()
            } else {
                None
            }
        }) else {
            return;
        };

        if !self.selection.notes.contains(&note_idx) {
            self.selection.notes.clear();
            self.selection.notes.insert(note_idx);
        }
        self.drop_time_selection(cx);
        self.snapshot_selected_notes_for_drag(track_id, clip_id);

        let sel_indices: Vec<usize> = self.selection.notes.iter().copied().collect();
        let label = match lane {
            MidiLaneKind::Velocity => {
                if sel_indices.len() > 1 {
                    "Edit MIDI Velocities"
                } else {
                    "Edit MIDI Velocity"
                }
            }
            MidiLaneKind::Probability => {
                if sel_indices.len() > 1 {
                    "Edit MIDI Probabilities"
                } else {
                    "Edit MIDI Probability"
                }
            }
        };
        self.begin_drag_undo(
            label,
            FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch: orig_note.pitch,
                start_beat: orig_note.start_beat,
                note_indices: sel_indices,
            },
        );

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
        let has_sel = !self.selection.notes.is_empty();

        let targets: Vec<usize> = self
            .drag.notes
            .iter()
            .filter_map(|&(idx, note)| {
                if has_sel && !self.selection.notes.contains(&idx) {
                    return None;
                }
                let nx = (note.start_beat as f32) * px_per_beat - scroll_x;
                (nx >= lo_x && nx <= hi_x).then_some(idx)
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
        let has_sel = !self.selection.notes.is_empty();

        let mut changed = false;
        for &(idx, orig_note) in &self.drag.notes {
            if has_sel && !self.selection.notes.contains(&idx) {
                continue;
            }
            let nx = (orig_note.start_beat as f32) * px_per_beat - scroll_x;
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
        let note_count = match self.project.clip(track_id, clip_id) {
            Some(c) => match &c.kind {
                ClipKind::Midi(m) => m.notes.len(),
                _ => return,
            },
            None => return,
        };
        if note_count == 0 {
            return;
        }
        let targets: Vec<usize> = if !self.selection.notes.is_empty() {
            self.selection.notes
                .iter()
                .copied()
                .filter(|&i| i < note_count)
                .collect()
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

            let orig = self.project.clip(track_id, clip_id).and_then(|c| {
                if let ClipKind::Midi(m) = &c.kind {
                    m.notes.get(idx).copied()
                } else {
                    None
                }
            });
            let Some(note) = orig else { continue };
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
        let Some((track_id, clip_id)) = self.project.selected_clip else {
            return;
        };
        if self.selection.notes.is_empty() {
            return;
        }
        let origs: Vec<(usize, MidiNote)> = {
            let Some(clip) = self.project.clip(track_id, clip_id) else {
                return;
            };
            let ClipKind::Midi(midi) = &clip.kind else {
                return;
            };
            self.selection.notes
                .iter()
                .filter_map(|&idx| midi.notes.get(idx).copied().map(|n| (idx, n)))
                .collect()
        };
        if origs.is_empty() {
            return;
        }

        let applied_beats = if beat_direction != 0 {
            let min_start = origs
                .iter()
                .map(|(_, n)| n.start_beat)
                .fold(f64::INFINITY, f64::min);
            let grid = self.detail_grid_step();
            let target_start = nudge_beat_snapped(min_start, grid, beat_direction);
            target_start - min_start
        } else {
            0.0
        };

        let applied_pitch = if delta_pitch != 0 {
            let min_p = origs
                .iter()
                .map(|(_, n)| n.pitch as i32)
                .min()
                .unwrap_or(60);
            let max_p = origs
                .iter()
                .map(|(_, n)| n.pitch as i32)
                .max()
                .unwrap_or(60);
            if delta_pitch > 0 {
                delta_pitch.min((MAX_PITCH as i32) - max_p).max(0)
            } else {
                delta_pitch.max((MIN_PITCH as i32) - min_p).min(0)
            }
        } else {
            0
        };

        if applied_beats.abs() < 1e-9 && applied_pitch == 0 {
            return;
        }

        let before = self.project.clone();
        let (_, first_orig) = origs[0];
        let affected_indices: Vec<usize> = origs.iter().map(|&(i, _)| i).collect();
        let mut updated = false;
        for &(idx, orig) in &origs {
            let new_pitch =
                (orig.pitch as i32 + applied_pitch).clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
            let new_start = (orig.start_beat + applied_beats).max(0.0);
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
        if updated {
            let label = if origs.len() == 1 {
                "Move MIDI Note"
            } else {
                "Move MIDI Notes"
            };
            let new_first_pitch = (first_orig.pitch as i32 + applied_pitch)
                .clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
            let new_first_start = (first_orig.start_beat + applied_beats).max(0.0);
            self.record_undo(Edit::new(
                label,
                before,
                FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch: first_orig.pitch,
                    start_beat: first_orig.start_beat,
                    note_indices: affected_indices.clone(),
                },
            )
            .then_focus(FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch: new_first_pitch,
                    start_beat: new_first_start,
                    note_indices: affected_indices,
                }));
            self.sync_track_clips_only(track_id);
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

    /// Begin drawing a new MIDI note at `(pitch, start_beat)` and stretching its duration as the user drags.
    pub fn start_draw_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        pitch: u8,
        start_beat: f64,
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let note_len = self.detail_default_note_len();
        self.begin_drag_undo(
            "Add MIDI Note",
            FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch,
                start_beat,
                note_indices: Vec::new(),
            },
        );
        if let Some(idx) = self.project.add_midi_note(
            track_id,
            clip_id,
            MidiNote {
                pitch,
                velocity: 100,
                start_beat,
                duration_beats: note_len,
                probability: 1.0,
            },
        ) {
            self.selection.notes.clear();
            self.selection.notes.insert(idx);
            self.drag.state = Some(DragState::DrawMidiNote {
                track_id,
                clip_id,
                note_idx: idx,
                pitch,
                start_beat,
                start_x,
            });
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

    #[allow(dead_code)]
    pub fn add_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note: MidiNote,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if let Some(idx) = self.project.add_midi_note(track_id, clip_id, note) {
            self.selection.notes.clear();
            self.selection.notes.insert(idx);
            let focus_before = FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch: note.pitch,
                start_beat: note.start_beat,
                note_indices: Vec::new(),
            };
            let focus_after = FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch: note.pitch,
                start_beat: note.start_beat,
                note_indices: vec![idx],
            };
            self.record_undo(Edit::new("Add MIDI Note", before, focus_before)
            .then_focus(focus_after));
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn delete_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        cx: &mut Context<Self>,
    ) {
        self.delete_midi_notes(track_id, clip_id, &[note_idx], cx);
    }

    pub fn delete_midi_notes(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        indices: &[usize],
        cx: &mut Context<Self>,
    ) {
        if indices.is_empty() {
            return;
        }
        let mut sorted: Vec<usize> = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();

        let anchor_note = self.project.clip(track_id, clip_id).and_then(|c| {
            if let ClipKind::Midi(m) = &c.kind {
                sorted.first().and_then(|&i| m.notes.get(i).copied())
            } else {
                None
            }
        });

        let before = self.project.clone();
        let mut removed_any = false;
        // Remove in descending index order so earlier indices stay valid.
        for &idx in sorted.iter().rev() {
            if self.project.remove_midi_note(track_id, clip_id, idx) {
                removed_any = true;
            }
        }
        if removed_any {
            self.selection.notes.clear();
            let (focus_before, focus_after) = match anchor_note {
                Some(n) => (
                    FocusTarget::MidiNote {
                        track_id,
                        clip_id,
                        pitch: n.pitch,
                        start_beat: n.start_beat,
                        note_indices: sorted.clone(),
                    },
                    FocusTarget::MidiNote {
                        track_id,
                        clip_id,
                        pitch: n.pitch,
                        start_beat: n.start_beat,
                        note_indices: Vec::new(),
                    },
                ),
                None => (
                    FocusTarget::Clip {
                        track_id,
                        clip_id,
                        start_beat: 0.0,
                    },
                    FocusTarget::Clip {
                        track_id,
                        clip_id,
                        start_beat: 0.0,
                    },
                ),
            };
            let label = if sorted.len() == 1 {
                "Delete MIDI Note"
            } else {
                "Delete MIDI Notes"
            };
            self.record_undo(Edit::new(label, before, focus_before)
            .then_focus(focus_after));
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn delete_selected_midi_note(&mut self, cx: &mut Context<Self>) {
        if let Some((track_id, clip_id)) = self.project.selected_clip {
            if !self.selection.notes.is_empty() {
                let indices: Vec<usize> = self.selection.notes.iter().copied().collect();
                self.delete_midi_notes(track_id, clip_id, &indices, cx);
            }
        }
    }

    /// Snapshot all currently selected notes in `(track_id, clip_id)` at drag start
    /// so multi-note moves and resizes preserve relative offsets and durations.
    pub fn snapshot_selected_notes_for_drag(&mut self, track_id: TrackId, clip_id: ClipId) {
        self.drag.notes.clear();
        if let Some(clip) = self.project.clip(track_id, clip_id) {
            if let ClipKind::Midi(midi) = &clip.kind {
                for &idx in &self.selection.notes {
                    if let Some(&note) = midi.notes.get(idx) {
                        self.drag.notes.push((idx, note));
                    }
                }
            }
        }
    }
}
