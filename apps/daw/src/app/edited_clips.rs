//! The clips that the Piano Roll edits together, on one time axis.
//!
//! A beat of the Clip Detail counts from the left of its content, as `detail_timeline` places it
//! in the arrangement. For a clip on its own it is a content beat of that clip.

use std::collections::{BTreeMap, BTreeSet};

use daw_core::{Clip, ClipId, ClipTimeline, DawHost, MidiClip, MidiNote, NoteKey, Project, TrackId};
use daw_ui::{snap_to_grid, theme};
use gpui_kit::*;

use crate::ui::clip_detail::MAX_PITCH;
use super::{ActivePanel, DawApp, DragState, TimeSelection};

/// A MIDI clip in the Piano Roll.
#[derive(Clone, Copy)]
pub struct EditedClip<'a> {
    pub track_id: TrackId,
    pub clip: &'a Clip,
    pub midi: &'a MidiClip,
    pub timeline: ClipTimeline,
    /// Beat of the Clip Detail at which its content starts.
    pub offset: f64,
    pub is_active: bool,
    /// The selected notes of all clips.
    pub selected: &'a BTreeSet<NoteKey>,
}

impl<'a> EditedClip<'a> {
    pub fn key(&self, index: usize) -> NoteKey {
        NoteKey { track_id: self.track_id, clip_id: self.clip.id, index }
    }

    /// Start and end in the Clip Detail of a note that is not selected. `None` for what a clip other
    /// than the active one does not play, which would lie over its neighbours.
    pub fn span_of(&self, note: &MidiNote) -> Option<(f64, f64)> {
        let (start, mut end) = (note.start_beat, note.start_beat + note.duration_beats);
        if !self.is_active {
            let heard = self.timeline.first_pass();
            if start < heard.start - 1e-6 || start >= heard.end - 1e-6 {
                return None;
            }
            end = end.min(heard.end);
        }
        Some((self.offset + start, self.offset + end))
    }

    /// [`Self::span_of`] the note at `index`, which always shows while it is selected.
    pub fn span_at(&self, index: usize, note: &MidiNote) -> Option<(f64, f64)> {
        self.span_of(note).or_else(|| {
            let start = self.offset + note.start_beat;
            self.selected.contains(&self.key(index)).then_some((start, start + note.duration_beats))
        })
    }

    pub fn selected_notes(&self) -> impl Iterator<Item = (NoteKey, &'a MidiNote)> + use<'a> {
        let notes = &self.midi.notes;
        let selected = self.selected.range(self.key(0)..=self.key(usize::MAX));
        selected.filter_map(|&key| Some((key, notes.get(key.index)?)))
    }
}

/// Where the clips of the Clip Detail were in the arrangement when it was last drawn.
#[derive(Default)]
pub(super) struct ShownClips {
    /// Beat at the left of the Clip Detail.
    origin: f64,
    /// Beat at which the content of each clip starts.
    clips: BTreeMap<ClipId, f64>,
}

impl<H: DawHost> DawApp<H> {
    /// The project that says where the clips are in the Clip Detail. While the region of one of
    /// several clips is dragged, its notes stay in place, so that the edge follows the pointer.
    fn detail_layout(&self) -> &Project {
        match (&self.drag.state, &self.drag.undo) {
            (Some(DragState::ClipRegion { .. }), Some(edit))
                if self.project.edited_clips().nth(1).is_some() =>
            {
                &edit.before
            }
            _ => &self.project,
        }
    }

    pub fn detail_timeline(&self) -> Option<ClipTimeline> {
        self.detail_layout().detail_timeline()
    }

    /// Beat of the Clip Detail at which the content of an edited clip starts.
    pub fn detail_offset(&self, track_id: TrackId, clip_id: ClipId) -> f64 {
        let layout = self.detail_layout();
        match (layout.clip(track_id, clip_id), layout.detail_timeline()) {
            (Some(clip), Some(all)) => clip.timeline(layout.bpm.max(1.0)).origin() - all.origin(),
            _ => 0.0,
        }
    }

    /// The active clip comes first.
    pub fn edited_clips(&self) -> Vec<EditedClip<'_>> {
        let bpm = self.project.bpm.max(1.0);
        let shown = self.clips_to_show();
        let clips = self.project.edited_clips().enumerate();
        clips
            .map(|(i, (track_id, clip, midi))| EditedClip {
                track_id,
                clip,
                midi,
                timeline: clip.timeline(bpm),
                offset: shown.clips.get(&clip.id).map_or(0.0, |o| o - shown.origin),
                is_active: i == 0,
                selected: &self.selection.notes,
            })
            .collect()
    }

    /// The edited clips whose notes can be selected and changed.
    pub fn editable_clips(&self) -> Vec<EditedClip<'_>> {
        let mut clips = self.edited_clips();
        if self.focus_mode {
            clips.truncate(1);
        }
        clips
    }

    /// Every note that can be selected, with its start and end in the Clip Detail.
    pub fn editable_notes(&self) -> impl Iterator<Item = (NoteKey, &MidiNote, (f64, f64))> {
        self.editable_clips().into_iter().flat_map(|clip| {
            let notes = clip.midi.notes.iter().enumerate();
            notes.filter_map(move |(i, note)| Some((clip.key(i), note, clip.span_at(i, note)?)))
        })
    }

    /// The time selection, if it is on the track of a clip in the Clip Detail.
    pub fn detail_time_selection(&self) -> Option<TimeSelection> {
        self.selection.time.filter(|time| {
            let mut clips = self.project.detail_clips();
            clips.any(|(track_id, _)| self.time_selection_includes_track(time, track_id))
        })
    }

    /// What several edited clips have to be moved by for their grid, which is that of the
    /// arrangement. `None` for a clip on its own, whose grid starts with its content.
    pub fn detail_grid_shift(&self) -> Option<f64> {
        // As far as every grid and the shading of bars repeat, as it must not be negative.
        const BARS: u32 = 64;
        self.project.edited_clips().nth(1)?;
        let period = f64::from(BARS * self.project.beats_per_bar.max(1));
        Some(self.detail_timeline()?.origin().rem_euclid(period))
    }

    /// The beat of the grid that is closest to a beat of the Clip Detail.
    pub(super) fn snap_detail_beat(&self, beat: f64) -> f64 {
        let shift = self.detail_grid_shift().unwrap_or(0.0);
        snap_to_grid(beat + shift, self.detail_snap_beats()) - shift
    }

    /// Make an edited clip the active one. The others stay selected, and nothing moves.
    pub fn activate_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        let clip = (track_id, clip_id);
        let Some(previous) = self.project.selected_clip.filter(|&previous| previous != clip) else {
            return;
        };
        self.project.selected_clips.extend([previous, clip]);
        self.project.selected_clip = Some(clip);
        self.project.selected_track = track_id;
        self.selection.track_active = false;
        self.hover.lane_note = None;
        self.hover.envelope = None;
        self.drop_stale_notes();
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
        self.notify_devices(cx);
    }

    /// Edit the notes of the active clip only, or of all the edited clips again.
    pub fn toggle_focus_mode(&mut self, cx: &mut Context<Self>) {
        let has_several = self.project.edited_clips().nth(1).is_some();
        if self.active_panel != ActivePanel::ClipDetail || !has_several {
            return;
        }
        self.focus_mode = !self.focus_mode;
        self.hover.note = None;
        self.hover.envelope = None;
        self.drop_stale_notes();
        self.notify_clip_detail(cx);
    }

    pub fn select_all_notes(&mut self, cx: &mut Context<Self>) {
        if self.active_panel != ActivePanel::ClipDetail {
            return;
        }
        self.selection.notes = self.editable_notes().map(|(key, ..)| key).collect();
        self.drop_time_selection(cx);
        self.notify_clip_detail(cx);
    }

    /// Deselect notes that are gone or can no longer be edited.
    pub(super) fn drop_stale_notes(&mut self) {
        let mut notes = std::mem::take(&mut self.selection.notes);
        if !notes.is_empty() {
            let clips = self.editable_clips();
            notes.retain(|note| {
                let clip = clips.iter().find(|c| (c.track_id, c.clip.id) == (note.track_id, note.clip_id));
                clip.is_some_and(|c| note.index < c.midi.notes.len())
            });
        }
        self.selection.notes = notes;
    }

    /// The one of `notes` to bring into view: one of the active clip, if there is any.
    pub(super) fn note_to_show(&self, notes: &[NoteKey]) -> Option<NoteKey> {
        let is_active = |n: &&NoteKey| Some((n.track_id, n.clip_id)) == self.project.selected_clip;
        notes.iter().find(is_active).or(notes.first()).copied()
    }

    fn clips_to_show(&self) -> ShownClips {
        let layout = self.detail_layout();
        let bpm = layout.bpm.max(1.0);
        let clips = layout.detail_clips();
        ShownClips {
            origin: layout.detail_timeline().map_or(0.0, |all| all.origin()),
            clips: clips.map(|(_, c)| (c.id, c.timeline(bpm).origin())).collect(),
        }
    }

    /// Scroll so that the clips that stay in the Clip Detail stay in place while others come and
    /// go. Returns whether what is shown now is new: no clip stays, or there is only one anyway.
    pub(super) fn settle_detail_view(&mut self) -> bool {
        let now = self.clips_to_show();
        let before = std::mem::take(&mut self.shown_clips);
        let mut staying =
            now.clips.iter().filter_map(|(clip, &is)| Some((*before.clips.get(clip)?, is)));
        // One that was not moved, if there is any.
        let held = staying.clone().find(|(was, is)| was == is).or_else(|| staying.next());
        if let Some((was, is)) = held {
            let beats = (is - now.origin) - (was - before.origin);
            let view = &mut self.detail.view;
            view.scroll_x = (view.scroll_x + beats as f32 * view.px_per_beat).max(0.0);
        }
        let is_new = held.is_none() || now.clips.len().max(before.clips.len()) < 2;
        self.shown_clips = now;
        is_new
    }

    /// Make a clip that the user clicked the active one, and show it.
    pub(super) fn choose_clip(&mut self, clip: (TrackId, ClipId)) {
        let has_changed = self.project.selected_clip.replace(clip) != Some(clip);
        if has_changed || self.shown_clips.clips.len() > 1 {
            self.show_chosen_clip();
        }
    }

    /// Scroll to the active clip, unless it is beside others that stay and can be seen there.
    pub(super) fn show_chosen_clip(&mut self) {
        let is_new = self.settle_detail_view();
        if let Some((track_id, clip_id)) = self.project.selected_clip
            && (is_new || !self.is_active_clip_in_view())
        {
            self.focus_detail_on_selected_clip(track_id, clip_id);
        }
    }

    /// Whether the time of the active clip and some of its notes, if it has any, are in view.
    fn is_active_clip_in_view(&self) -> bool {
        let clips = self.edited_clips();
        let Some(active) = clips.first() else {
            return false;
        };
        let timeline = &active.timeline;
        // On its own, a clip shows its repeats where they are repeated from.
        let (start, length) = if clips.len() > 1 {
            (timeline.first_content(), timeline.length_beats)
        } else {
            (timeline.content_start, timeline.loop_beats)
        };
        let view = &self.detail.view;
        let x = view.beat_to_local_x(active.offset + start);
        let row_h = theme().piano_roll.row_h;
        let top = self.detail.scroll_y;
        let bottom = top + self.piano_roll_view_h();
        let is_in_view = |note: &MidiNote| {
            let y = f32::from(MAX_PITCH.saturating_sub(note.pitch)) * row_h;
            y + row_h > top && y < bottom
        };
        let notes = &active.midi.notes;
        x < view.width()
            && x + length as f32 * view.px_per_beat > 0.0
            && (notes.is_empty() || notes.iter().any(is_in_view))
    }
}

#[cfg(test)]
pub(super) mod tests;
