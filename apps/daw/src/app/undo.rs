//! Undo, redo, and showing what they changed.

use daw_core::{
    ClipId, DawHost, DeviceStates, Edit, FocusTarget, HistoryRestore, Project, TrackId,
};
use gpui_kit::*;

use super::follow;
use super::{ActivePanel, DawApp};

impl<H: DawHost> DawApp<H> {
    pub fn begin_drag_undo(&mut self, label: impl Into<String>, focus: FocusTarget) {
        self.drag.undo = Some(Edit::new(label, self.project.clone(), focus));
    }

    /// Make the edit that led to the present project undoable.
    pub(super) fn record_undo(&mut self, edit: Edit) {
        if follow::edits_timeline(&edit.before, &self.project, &edit.focus_before, &edit.focus_after) {
            self.pause_follow();
        }
        self.record_background_undo(edit);
    }

    /// [`Self::record_undo`] for changes the user does not make by hand (recorded takes, agent
    /// edits), which leave the views following the playhead.
    pub(super) fn record_background_undo(&mut self, edit: Edit) {
        self.history.push(edit, self.project.clone());
        self.drop_stale_notes();
    }

    /// Does nothing during a drag, which would go on to change what is no longer there.
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.drag.state.is_some() {
            return;
        }
        if let Some(restore) = self.history.undo() {
            let removed = self.apply_history_step("Undid", restore, cx);
            self.history.keep_states_for_redo(removed);
        }
    }

    /// Does nothing during a drag, like [`Self::undo`].
    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.drag.state.is_some() {
            return;
        }
        if let Some(restore) = self.history.redo() {
            let removed = self.apply_history_step("Redid", restore, cx);
            self.history.keep_states_for_undo(removed);
        }
    }

    /// Apply one undo/redo step; returns the final settings of devices it removed.
    pub(super) fn apply_history_step(
        &mut self,
        verb: &str,
        restore: HistoryRestore,
        cx: &mut Context<Self>,
    ) -> DeviceStates {
        let focus = &restore.focus;
        if follow::edits_timeline(&self.project, &restore.project, focus, focus) {
            self.pause_follow();
        }
        let mut project = restore.project;
        self.keep_view_state(&mut project);
        self.keep_audio_files(&mut project);
        let removed = self.replace_project(project, &restore.device_states, cx);
        self.apply_param_changes(&restore.param_changes, cx);
        self.reveal_focus_target(&restore.focus, cx);
        self.show_plugin_issues(Some(format!("{verb}: {}", restore.label)));
        self.notify_all(cx);
        removed
    }

    /// Row heights, collapsed tracks and unfolded automation are how the user looks at the
    /// project, which undo leaves alone.
    fn keep_view_state(&self, next: &mut Project) {
        for track in &mut next.tracks {
            if let Some(now) = self.project.tracks.iter().find(|t| t.id == track.id) {
                track.automation_expanded = now.automation_expanded;
                track.height = now.height;
                track.collapsed = now.collapsed;
            }
        }
        for ret in &mut next.returns {
            if let Some(now) = self.project.returns.iter().find(|r| r.id == ret.id) {
                ret.automation_expanded = now.automation_expanded;
            }
        }
        next.master.automation_expanded = self.project.master.automation_expanded;
    }

    /// Replace `self.project`, stop the plugins it lacks and start those it adds, and sync the
    /// audio engine. Returns the final settings of stopped devices.
    pub(super) fn replace_project(
        &mut self,
        mut new_project: Project,
        device_states: &DeviceStates,
        cx: &mut Context<Self>,
    ) -> DeviceStates {
        let removed = self.stop_devices_missing_from(&new_project);
        let moved = self.tracks_with_moved_devices(&new_project);
        self.reuse_audio_renders(&mut new_project);
        self.project = new_project;
        self.open_menus.close(cx);
        self.selection.warp_marker = None;
        self.hover.warp_marker = None;
        self.hover.envelope = None;
        self.transport.bpm = self.project.bpm;
        self.selection.notes.clear();
        self.selection.time = None;
        self.last_stop_sample = None;
        self.play_selection_stop_sample = None;
        self.renaming_track = None;
        self.pending_rename = None;
        self.sync_engine(cx);
        self.schedule_all_audio_clip_renders(false);

        for track_id in moved {
            self.sync_device_order(track_id);
        }
        self.load_missing_devices(device_states, cx);
        removed
    }

    /// Show a clip in the Clip Detail, and select it unless undo already selected it, possibly
    /// together with others.
    fn show_restored_clip(&mut self, track_id: TrackId, clip_id: ClipId) {
        let clip = (track_id, clip_id);
        self.project.selected_clip = Some(clip);
        if !self.project.selected_clips.contains(&clip) {
            self.project.selected_clips = [clip].into();
        }
    }

    /// Switch selection and scroll Arrangement, Clip Detail, and Mixer to reveal `target`.
    pub(super) fn reveal_focus_target(&mut self, target: &FocusTarget, cx: &mut Context<Self>) {
        match target {
            FocusTarget::Global => {}
            &FocusTarget::Track { track_id } | &FocusTarget::Device { track_id, .. } => {
                if self.project.track(track_id).is_some() {
                    self.project.show_track(track_id);
                    self.scroll_arrangement_to_track(track_id);
                    self.scroll_mixer_to_track(track_id);
                }
            }
            &FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            } => {
                self.leave_devices(cx);
                let switched_clip = self.project.selected_clip != Some((track_id, clip_id));
                if self.project.track(track_id).is_some() {
                    self.project.show_track(track_id);
                    self.scroll_arrangement_to_track(track_id);
                    self.scroll_mixer_to_track(track_id);
                }
                if let Some((clip_start, clip_len)) = self
                    .project
                    .clip(track_id, clip_id)
                    .map(|c| (c.start_beat, c.length_beats))
                {
                    self.show_restored_clip(track_id, clip_id);
                    self.scroll_arrangement_to_beat(clip_start, clip_len);
                    if switched_clip {
                        self.show_chosen_clip();
                    }
                } else {
                    self.scroll_arrangement_to_beat(start_beat, 4.0);
                }
            }
            FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch,
                start_beat,
                notes,
            } => {
                let track_id = *track_id;
                let clip_id = *clip_id;
                let pitch = *pitch;
                let start_beat = *start_beat;
                let switched_clip = self.project.selected_clip != Some((track_id, clip_id));

                if self.project.track(track_id).is_some() {
                    self.project.show_track(track_id);
                    self.scroll_arrangement_to_track(track_id);
                    self.scroll_mixer_to_track(track_id);
                }
                if let Some(clip) = self.project.clip(track_id, clip_id).cloned() {
                    self.show_restored_clip(track_id, clip_id);
                    self.activate_panel(ActivePanel::ClipDetail, cx);
                    self.scroll_arrangement_to_beat(clip.start_beat, clip.length_beats);

                    // Highlight the undone/redone notes as selected so the user can
                    // immediately see which notes were affected.
                    self.selection.notes = notes.iter().copied().collect();
                    self.drop_stale_notes();

                    // Only scroll the piano roll if the note is actually outside the
                    // current viewport (or if we just switched to a clip that was not shown).
                    let is_new = self.settle_detail_view() && switched_clip;
                    let beat = self.detail_offset(track_id, clip_id) + start_beat;
                    self.scroll_detail_to_note_if_needed(pitch, beat, is_new);
                }
            }
        }
    }
}
