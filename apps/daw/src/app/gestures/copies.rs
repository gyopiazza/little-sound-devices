//! Dragging copies of clips and notes instead of moving them, while the copy modifier is held.
//!
//! The modifier can be pressed and released at any time during the drag: the copies take the place
//! of what was grabbed, which goes back to where it was, and the other way round.

use std::time::Duration;

use daw_core::{ClipId, ClipKind, DawHost, FocusTarget, TrackId};
use gpui_kit::Context;

use super::changes::note_at;
use super::{Drag, DragState};
use super::super::DawApp;

impl Drag {
    pub(in crate::app) fn is_copying(&self) -> bool {
        !self.copied_clips.is_empty() || !self.copied_notes.is_empty()
    }
}

impl<H: DawHost> DawApp<H> {
    /// Drag copies from now on, or else what was grabbed. Does nothing before a press has become a
    /// drag, or if something else is dragged.
    pub(in crate::app) fn set_drag_copies(&mut self, copy: bool, cx: &mut Context<Self>) {
        if copy == self.drag.is_copying() {
            return;
        }
        match self.drag.state {
            Some(DragState::MoveClip { has_dragged: true, .. }) => {
                if copy {
                    self.drag_clip_copies();
                } else {
                    self.drag_copied_clips();
                }
                self.carry_dragged_automation();
            }
            Some(DragState::MoveMidiNote {
                track_id,
                clip_id,
                has_dragged: true,
                ..
            }) => self.swap_notes_and_copies(track_id, clip_id, copy),
            _ => return,
        }
        self.sync_drag_cursor(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    fn drag_clip_copies(&mut self) {
        let mut clips = std::mem::take(&mut self.drag.clips);
        clips.retain_mut(|(track_id, clip_id, start)| {
            let Some(copy) = self.project.copy_clip(*track_id, *clip_id) else {
                return false;
            };
            self.project.move_clip(*track_id, *clip_id, *start);
            self.select_instead(*track_id, *clip_id, copy);
            self.drag.copied_clips.push(std::mem::replace(clip_id, copy));
            true
        });
        self.drag.clips = clips;
    }

    fn drag_copied_clips(&mut self) {
        let mut clips = std::mem::take(&mut self.drag.clips);
        let originals = std::mem::take(&mut self.drag.copied_clips);
        for ((track_id, clip_id, _), original) in clips.iter_mut().zip(originals) {
            let copy = std::mem::replace(clip_id, original);
            if let Some(start) = self.project.clip(*track_id, copy).map(|c| c.start_beat) {
                self.project.move_clip(*track_id, original, start);
            }
            self.select_instead(*track_id, copy, original);
            self.project.remove_clip(*track_id, copy);
        }
        self.drag.clips = clips;
    }

    /// Select and hover the clip `to` if `from` is.
    fn select_instead(&mut self, track_id: TrackId, from: ClipId, to: ClipId) {
        if self.project.selected_clips.remove(&(track_id, from)) {
            self.project.selected_clips.insert((track_id, to));
        }
        if self.project.selected_clip == Some((track_id, from)) {
            self.project.selected_clip = Some((track_id, to));
        }
        if let Some((_, hovered, _)) = &mut self.hover.clip
            && *hovered == from
        {
            *hovered = to;
        }
    }

    fn swap_notes_and_copies(&mut self, track_id: TrackId, clip_id: ClipId, copy: bool) {
        let clip = self.project.clip_mut(track_id, clip_id);
        let Some(ClipKind::Midi(midi)) = clip.map(|c| &mut c.kind) else {
            return;
        };
        let notes = midi.notes.make_mut();
        let grabbed = self.hover.note.map(|(_, _, idx, _)| idx);
        let grabbed = self.drag.notes.iter().position(|&(idx, _)| Some(idx) == grabbed);
        if copy {
            let originals = &mut self.drag.copied_notes;
            self.drag.notes.retain_mut(|(idx, orig)| {
                let Some(note) = notes.get_mut(*idx) else {
                    return false;
                };
                let moved = std::mem::replace(note, *orig);
                originals.push(std::mem::replace(idx, notes.len()));
                notes.push(moved);
                true
            });
        } else {
            let originals = std::mem::take(&mut self.drag.copied_notes);
            // The copies are the last notes of the clip, in this order.
            for ((idx, _), original) in self.drag.notes.iter_mut().zip(originals).rev() {
                let copy = std::mem::replace(idx, original);
                if copy < notes.len() {
                    notes[original] = notes.remove(copy);
                }
            }
        }
        self.selection.notes = self.drag.notes.iter().map(|&(idx, _)| idx).collect();
        if let (Some(hover), Some(i)) = (&mut self.hover.note, grabbed)
            && let Some(&(idx, _)) = self.drag.notes.get(i)
        {
            hover.2 = idx;
        }
    }

    /// Automation follows the dragged clips, and is copied along with copies.
    pub(in crate::app) fn carry_dragged_automation(&mut self) {
        let Some(edit) = self.drag.undo.take() else {
            return;
        };
        let clips: Vec<_> = self.drag.clips.iter().map(|&(tid, cid, _)| (tid, cid)).collect();
        // Also takes back what this did before to the tracks of copies.
        self.carry_clip_automation(&edit.before, &clips);
        if self.drag.is_copying() {
            for i in 0..self.drag.clips.len() {
                let (track_id, copy, from) = self.drag.clips[i];
                let Some(clip) = self.project.clip(track_id, copy) else {
                    continue;
                };
                let (to, length) = (clip.start_beat, clip.length_beats);
                let lanes = edit.before.extract_track_automation(track_id, from, from + length);
                if self.project.paste_track_automation(track_id, to, length, &lanes) {
                    self.sync_track_automation(track_id);
                }
            }
        }
        self.drag.undo = Some(edit);
    }

    /// Leave the copies where they are when the mouse is released. Copies that are still where they
    /// were made go away again.
    pub(super) fn drop_copies(&mut self, cx: &mut Context<Self>) {
        if !self.drag.is_copying() {
            return;
        }
        if !self.copies_moved() {
            self.set_drag_copies(false, cx);
            return;
        }
        let clips: Vec<_> = self.drag.clips.iter().map(|&(tid, cid, _)| (tid, cid)).collect();
        self.project.clear_under_clips(&clips);
        for &(track_id, clip_id) in &clips {
            // The render of the original may not be finished yet.
            self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        }
        let label = match (clips.len(), self.drag.notes.len()) {
            (0, 1) => "Copy MIDI Note",
            (0, _) => "Copy MIDI Notes",
            (1, _) => "Copy Clip",
            _ => "Copy Clips",
        };
        if let Some(edit) = &mut self.drag.undo {
            edit.label = label.to_string();
        }
    }

    fn copies_moved(&self) -> bool {
        let clip_moved = |&(track_id, clip_id, start): &(TrackId, ClipId, f64)| {
            let clip = self.project.clip(track_id, clip_id);
            clip.is_some_and(|c| (c.start_beat - start).abs() > 1e-4)
        };
        if let Some(DragState::MoveMidiNote { track_id, clip_id, .. }) = self.drag.state {
            return self.drag.notes.iter().any(|&(idx, orig)| {
                note_at(&self.project, track_id, clip_id, idx).is_some_and(|note| {
                    note.pitch != orig.pitch || (note.start_beat - orig.start_beat).abs() > 1e-4
                })
            });
        }
        self.drag.clips.iter().any(clip_moved)
    }

    /// How to show the copies that `drag` made, if it did.
    pub(super) fn copies_focus(&self, drag: DragState) -> Option<FocusTarget> {
        match drag {
            DragState::MoveClip { clip_id, .. } => {
                let grabbed = self.drag.copied_clips.iter().position(|&c| c == clip_id)?;
                let &(track_id, clip_id, _) = self.drag.clips.get(grabbed)?;
                let start_beat = self.project.clip(track_id, clip_id)?.start_beat;
                Some(FocusTarget::Clip { track_id, clip_id, start_beat })
            }
            DragState::MoveMidiNote { track_id, clip_id, note_idx, .. } => {
                let grabbed = self.drag.copied_notes.iter().position(|&n| n == note_idx)?;
                let &(idx, _) = self.drag.notes.get(grabbed)?;
                let note = note_at(&self.project, track_id, clip_id, idx)?;
                Some(FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch: note.pitch,
                    start_beat: note.start_beat,
                    note_indices: self.drag.notes.iter().map(|&(idx, _)| idx).collect(),
                })
            }
            _ => None,
        }
    }
}
