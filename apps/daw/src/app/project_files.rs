//! New, open, save and quit, and the question about unsaved changes.

use std::path::{Path, PathBuf};

use daw_core::{
    APP_NAME, DEFAULT_SAMPLE_RATE, DawHost, PROJECT_FILE_EXTENSION, Project, ProjectFile,
};
use daw_engine::load_audio_file;
use gpui_kit::*;

use super::{DawApp, SettingsTab};

/// Action deferred while waiting for the user to respond to the Unsaved Changes dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingUnsavedAction {
    Quit,
    NewProject,
    OpenProject,
}

impl<H: DawHost> DawApp<H> {
    pub(super) fn compute_window_title(&self) -> String {
        let dirty = if self.has_unsaved_changes() { " •" } else { "" };
        format!("{APP_NAME} — {}{dirty}", self.project.name)
    }

    pub(super) fn sync_window_title(&mut self, window: &mut Window) {
        let title = self.compute_window_title();
        if title != self.last_window_title {
            window.set_window_title(&title);
            self.last_window_title = title;
        }
    }

    pub fn request_new_project(&mut self, cx: &mut Context<Self>) {
        self.close_command_palette(cx);
        if self.check_unsaved_changes() {
            self.pending_unsaved_action = Some(PendingUnsavedAction::NewProject);
            cx.notify();
        } else {
            self.reset_to_new_project_state(cx);
        }
    }

    pub fn request_open_project(&mut self, cx: &mut Context<Self>) {
        self.close_command_palette(cx);
        if self.check_unsaved_changes() {
            self.pending_unsaved_action = Some(PendingUnsavedAction::OpenProject);
            cx.notify();
        } else {
            self.open_project_dialog(cx);
        }
    }

    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.force_quit || !self.check_unsaved_changes() {
            self.shutdown_and_quit(cx);
        } else {
            self.close_command_palette(cx);
            self.pending_unsaved_action = Some(PendingUnsavedAction::Quit);
            cx.notify();
        }
    }

    pub fn should_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.force_quit || !self.check_unsaved_changes() {
            self.cleanup_before_exit();
            cx.quit();
            true
        } else {
            if self.command_palette_open {
                self.close_command_palette_with_window(window, cx);
            }
            self.pending_unsaved_action = Some(PendingUnsavedAction::Quit);
            self.sync_window_title(window);

            if let Some((track_id, location)) = self.pending_rename.take() {
                self.begin_rename_track(track_id, location, window, cx);
            }

            if self.settings_open
                && self.settings_tab == SettingsTab::Audio
                && self.audio_selects_dirty
            {
                self.sync_audio_selects(window, cx);
            }
            cx.notify();
            false
        }
    }

    pub fn cancel_pending_unsaved_action(&mut self, cx: &mut Context<Self>) {
        self.pending_unsaved_action = None;
        cx.notify();
    }

    pub fn confirm_discard_and_proceed(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.pending_unsaved_action.take() else {
            return;
        };
        match action {
            PendingUnsavedAction::Quit => self.shutdown_and_quit(cx),
            PendingUnsavedAction::NewProject => self.reset_to_new_project_state(cx),
            PendingUnsavedAction::OpenProject => self.open_project_dialog(cx),
        }
    }

    pub fn confirm_save_and_proceed(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.pending_unsaved_action.take() else {
            return;
        };
        if let Some(path) = self.project_path.clone() {
            if self.write_project_to_path(path, cx) {
                self.proceed_after_save(action, cx);
            }
        } else {
            self.save_project_as_then(Some(action), cx);
        }
    }

    pub(super) fn proceed_after_save(&mut self, action: PendingUnsavedAction, cx: &mut Context<Self>) {
        match action {
            PendingUnsavedAction::Quit => self.shutdown_and_quit(cx),
            PendingUnsavedAction::NewProject => self.reset_to_new_project_state(cx),
            PendingUnsavedAction::OpenProject => self.open_project_dialog(cx),
        }
    }

    pub(super) fn cleanup_before_exit(&mut self) {
        self.control_server = None;
        self.transport.is_playing = false;
        self.profile = None;
        self.detach_overlay();
        self.close_all_plugins();
        self.engine = None;
    }

    pub(super) fn shutdown_and_quit(&mut self, cx: &mut Context<Self>) {
        self.force_quit = true;
        self.cleanup_before_exit();
        cx.quit();
    }

    pub fn save_project(&mut self, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        if let Some(path) = self.project_path.clone() {
            self.write_project_to_path(path, cx);
        } else {
            self.save_project_as_then(None, cx);
        }
    }

    pub fn save_project_as(&mut self, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        self.save_project_as_then(None, cx);
    }

    pub(super) fn save_project_as_then(
        &mut self,
        follow_up: Option<PendingUnsavedAction>,
        cx: &mut Context<Self>,
    ) {
        let suggested = format!("{}.{}", self.project.name, PROJECT_FILE_EXTENSION);
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .add_filter(format!("{APP_NAME} Project"), &[PROJECT_FILE_EXTENSION])
                        .set_file_name(&suggested)
                        .save_file()
                })
                .await;

            if let Some(mut path) = picked {
                if path.extension().is_none() {
                    path.set_extension(PROJECT_FILE_EXTENSION);
                }
                let _ = this.update(cx, |app, cx| {
                    let previous_name = app.project.name.clone();
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        app.project.name = stem.to_string();
                    }
                    let complete = app.write_project_to_path(path.clone(), cx);
                    if app.project_path.as_ref() != Some(&path) {
                        app.project.name = previous_name;
                    }
                    if complete && let Some(action) = follow_up {
                        app.proceed_after_save(action, cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Returns `false` unless the project and every plugin's settings were written.
    pub(super) fn write_project_to_path(&mut self, path: PathBuf, cx: &mut Context<Self>) -> bool {
        if let Err(err) = self.write_unsaved_audio(&path) {
            self.status_message = Some(format!("Save failed: {err}"));
            cx.notify();
            return false;
        }
        let states = self.capture_all_device_states();
        let pf = ProjectFile::from_project(&self.project, &states);
        match pf.save_to_path(&path) {
            Ok(()) => {
                self.record_last_project_path(&path);
                self.project_path = Some(path);
                self.mark_project_saved(&states);
                // A plugin that kept its settings to itself must not be lost silently.
                let complete = !self.plugin_edits_unsaved();
                self.show_plugin_issues(Some(format!("Saved {}", self.project.name)));
                cx.notify();
                complete
            }
            Err(err) => {
                self.status_message = Some(format!("Save failed: {err}"));
                cx.notify();
                false
            }
        }
    }

    pub(super) fn reset_to_new_project_state(&mut self, cx: &mut Context<Self>) {
        self.stop_and_rewind(cx);
        self.discard_all_plugins();
        let sr = self
            .engine
            .as_ref()
            .map(|e| e.sample_rate())
            .unwrap_or(DEFAULT_SAMPLE_RATE);
        self.project = Project::new_default(sr);
        self.project_path = None;
        self.history.clear();
        self.selected_note_indices.clear();
        self.selected_clips.clear();
        self.time_selection = None;
        self.insert_marker_beat = 0.0;
        self.last_stop_sample = None;
        self.play_selection_stop_sample = None;
        self.renaming_track = None;
        self.pending_rename = None;
        self.arrangement_view.scroll_x = 0.0;
        self.arrangement_scroll_y_managed = 0.0;
        self.detail_view.scroll_x = 0.0;
        self.piano_roll_scroll_y = 0.0;
        self.mixer_scroll_x = 0.0;
        self.hovered_arrangement_clip = None;
        self.hovered_piano_note = None;
        self.hovered_midi_lane_note = None;
        self.transport.bpm = self.project.bpm;
        self.sync_engine();
        self.status_message = Some("Created new project".to_string());
        self.notify_all(cx);
    }

    pub(super) fn open_project_dialog(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let path = rfd::FileDialog::new()
                        .add_filter(format!("{APP_NAME} Project"), &[PROJECT_FILE_EXTENSION])
                        .pick_file()?;
                    let res = ProjectFile::load_from_path(&path)
                        .map(|pf| pf.into_project(load_audio_file));
                    Some((path, res))
                })
                .await;

            if let Some((path, res)) = loaded {
                let _ = this.update(cx, |app, cx| match res {
                    Ok(loaded_proj) => {
                        app.stop_and_rewind(cx);
                        app.discard_all_plugins();
                        app.status_message = None;
                        app.apply_restored_project(loaded_proj.project, &loaded_proj.device_states, cx);
                        app.record_last_project_path(&path);
                        app.project_path = Some(path);
                        app.history.clear();
                        app.arrangement_view.scroll_x = 0.0;
                        app.arrangement_scroll_y_managed = 0.0;
                        app.detail_view.scroll_x = 0.0;
                        app.piano_roll_scroll_y = 0.0;
                        app.mixer_scroll_x = 0.0;
                        app.hovered_arrangement_clip = None;
                        app.hovered_piano_note = None;
                        app.hovered_midi_lane_note = None;
                        // Plugins add their problems once they have loaded.
                        let status = if loaded_proj.warnings.is_empty() {
                            format!("Opened {}", app.project.name)
                        } else {
                            format!(
                                "Opened {} ({} warning(s): {})",
                                app.project.name,
                                loaded_proj.warnings.len(),
                                loaded_proj.warnings[0]
                            )
                        };
                        app.status_message = Some(status);
                        cx.notify();
                    }
                    Err(err) => {
                        app.status_message = Some(format!("Open failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn record_last_project_path(&mut self, path: &Path) {
        let normalized = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if self.settings.general.last_project_path.as_ref() != Some(&normalized) {
            self.settings.general.last_project_path = Some(normalized);
            self.save_settings();
        }
    }
}
