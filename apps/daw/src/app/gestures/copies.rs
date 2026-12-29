//! Dragging copies of clips and notes instead of moving them, while the copy modifier is held.
//!
//! The modifier can be pressed and released at any time during the drag: the copies take the place
//! of what was grabbed, which goes back to where it was, and the other way round.

use std::time::Duration;

use daw_core::{ClipId, DawHost, FocusTarget, NoteKey, TrackId};
use gpui_kit::Context;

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
                self.carry_dragged_automation(cx);
            }
            Some(DragState::MoveMidiNote { has_dragged: true, .. }) => {
                self.swap_notes_and_copies(copy);
            }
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

    /// Select and hover the clip `to`, with the same notes, if `from` is.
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
        let notes = std::mem::take(&mut self.selection.notes).into_iter();
        self.selection.notes = notes
            .map(|note| if note.clip_id == from { NoteKey { clip_id: to, ..note } } else { note })
            .collect();
    }

    fn swap_notes_and_copies(&mut self, copy: bool) {
        let grabbed = self.hover.note.map(|(key, _)| key);
        let grabbed = self.drag.notes.iter().position(|&(key, _)| Some(key) == grabbed);
        if copy {
            let originals = &mut self.drag.copied_notes;
            self.drag.notes.retain_mut(|(key, orig)| {
                let clip = self.project.midi_clip_mut(key.track_id, key.clip_id);
                let Some(clip) = clip.filter(|clip| key.index < clip.notes.len()) else {
                    return false;
                };
                let notes = clip.notes.make_mut();
                let moved = std::mem::replace(&mut notes[key.index], orig.clone());
                originals.push(*key);
                key.index = notes.len();
                notes.push(moved);
                true
            });
        } else {
            let originals = std::mem::take(&mut self.drag.copied_notes);
            // The copies are the last notes of their clip, in this order.
            for ((key, _), original) in self.drag.notes.iter_mut().zip(originals).rev() {
                let copy = std::mem::replace(key, original).index;
                let clip = self.project.midi_clip_mut(key.track_id, key.clip_id);
                if let Some(clip) = clip.filter(|clip| copy < clip.notes.len()) {
                    let notes = clip.notes.make_mut();
                    notes[original.index] = notes.remove(copy);
                }
            }
        }
        self.selection.notes = self.drag.notes.iter().map(|&(key, _)| key).collect();
        if let (Some(hover), Some(i)) = (&mut self.hover.note, grabbed)
            && let Some(&(key, _)) = self.drag.notes.get(i)
        {
            hover.0 = key;
        }
    }

    /// Automation follows the dragged clips, and is copied along with copies.
    pub(in crate::app) fn carry_dragged_automation(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.drag.undo.take() else {
            return;
        };
        let clips: Vec<_> = self.drag.clips.iter().map(|&(tid, cid, _)| (tid, cid)).collect();
        // Also takes back what this did before to the tracks of copies.
        self.carry_clip_automation(&edit.before, &clips, cx);
        if self.drag.is_copying() {
            for i in 0..self.drag.clips.len() {
                let (track_id, copy, from) = self.drag.clips[i];
                let Some(clip) = self.project.clip(track_id, copy) else {
                    continue;
                };
                let (to, length) = (clip.start_beat, clip.length_beats);
                let lanes = edit.before.extract_track_automation(track_id, from, from + length);
                if self.project.paste_track_automation(track_id, to, length, &lanes) {
                    self.sync_track_automation(track_id, cx);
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
        if let Some(DragState::MoveMidiNote { .. }) = self.drag.state {
            return self.drag.notes.iter().any(|(key, orig)| {
                self.project.midi_note(*key).is_some_and(|note| {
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
            DragState::MoveMidiNote { key, .. } => {
                let grabbed = self.drag.copied_notes.iter().position(|&n| n == key)?;
                let &(shown, _) = self.drag.notes.get(grabbed)?;
                let copies = self.drag.notes.iter().map(|&(key, _)| key).collect();
                Some(FocusTarget::midi_notes(&self.project, shown, copies))
            }
            _ => None,
        }
    }
}
