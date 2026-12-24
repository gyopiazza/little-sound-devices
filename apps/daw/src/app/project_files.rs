//! New, open, save and quit, and the question about unsaved changes.

use std::path::{Path, PathBuf};

use daw_core::{APP_NAME, DawHost, LoadedProject, PROJECT_FILE_EXTENSION, Project, ProjectFile};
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

fn project_dialog(dialog: rfd::FileDialog) -> rfd::FileDialog {
    dialog.add_filter(format!("{APP_NAME} Project"), &[PROJECT_FILE_EXTENSION])
}

fn load_project(path: &Path) -> Result<LoadedProject, String> {
    Ok(ProjectFile::load_from_path(path)?.into_project(load_audio_file))
}

fn describe_warnings(warnings: &[String]) -> Option<String> {
    let first = warnings.first()?;
    Some(format!("{} warning(s): {first}", warnings.len()))
}

impl<H: DawHost> DawApp<H> {
    /// Let the user choose files with `choose`, which may also read them, without blocking the
    /// app. Continues with `then` unless they cancel.
    pub(super) fn choose_files<T: Send + 'static>(
        &self,
        choose: impl FnOnce(rfd::FileDialog) -> Option<T> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let chosen = cx
                .background_executor()
                .spawn(async move { choose(rfd::FileDialog::new()) })
                .await;
            if let Some(chosen) = chosen {
                let _ = this.update(cx, |app, cx| then(app, chosen, cx));
            }
        })
        .detach();
    }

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
        self.proceed(action, cx);
    }

    pub fn confirm_save_and_proceed(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.pending_unsaved_action.take() else {
            return;
        };
        if let Some(path) = self.project_path.clone() {
            if self.write_project_to_path(path, cx) {
                self.proceed(action, cx);
            }
        } else {
            self.save_project_as_then(Some(action), cx);
        }
    }

    pub(super) fn proceed(&mut self, action: PendingUnsavedAction, cx: &mut Context<Self>) {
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
        self.choose_files(
            move |dialog| project_dialog(dialog).set_file_name(&suggested).save_file(),
            move |app, mut path, cx| {
                if path.extension().is_none() {
                    path.set_extension(PROJECT_FILE_EXTENSION);
                }
                let previous_name = app.project.name.clone();
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    app.project.name = stem.to_string();
                }
                let complete = app.write_project_to_path(path.clone(), cx);
                if app.project_path.as_ref() != Some(&path) {
                    app.project.name = previous_name;
                }
                if complete && let Some(action) = follow_up {
                    app.proceed(action, cx);
                }
                cx.notify();
            },
            cx,
        );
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
        let project = Project::new_default(self.engine_sample_rate());
        self.show_project(LoadedProject::from(project), None, cx);
        self.status_message = Some("Created new project".to_string());
    }

    pub(super) fn open_project_dialog(&mut self, cx: &mut Context<Self>) {
        self.choose_files(
            |dialog| {
                let path = project_dialog(dialog).pick_file()?;
                let loaded = load_project(&path);
                Some((path, loaded))
            },
            |app, (path, loaded), cx| {
                match loaded {
                    Ok(loaded) => {
                        let problems = describe_warnings(&loaded.warnings);
                        app.record_last_project_path(&path);
                        app.show_project(loaded, Some(path), cx);
                        // Plugins add their problems once they have loaded.
                        let name = &app.project.name;
                        app.status_message = Some(match problems {
                            None => format!("Opened {name}"),
                            Some(problems) => format!("Opened {name} ({problems})"),
                        });
                    }
                    Err(err) => app.status_message = Some(format!("Open failed: {err}")),
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Open the project that the app starts with. Only problems are worth a message, unless there
    /// is one already.
    pub(super) fn open_project_at_launch(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let problem = match load_project(&path) {
            Ok(loaded) => {
                let problems = describe_warnings(&loaded.warnings);
                self.show_project(loaded, Some(path), cx);
                problems
            }
            Err(err) => Some(format!("Open failed: {err}")),
        };
        self.status_message = self.status_message.take().or(problem);
    }

    /// Show `loaded` in place of the present project, of which only the clipboard stays.
    pub(super) fn show_project(
        &mut self,
        loaded: LoadedProject,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.stop_and_rewind(cx);
        self.discard_all_plugins();
        let mut project = loaded.project;
        // A file remembers the rate of the device it was saved with.
        project.sample_rate = self.engine_sample_rate();
        self.replace_project(project, &loaded.device_states, cx);
        self.project_path = path;
        self.history.clear();
        self.arrangement_view.scroll_x = 0.0;
        self.arrangement_scroll_y_managed = 0.0;
        self.detail_view.scroll_x = 0.0;
        self.piano_roll_scroll_y = 0.0;
        self.mixer_scroll_x = 0.0;
        self.hovered_arrangement_clip = None;
        self.hovered_piano_note = None;
        self.hovered_midi_lane_note = None;
        self.notify_all(cx);
    }

    pub(super) fn record_last_project_path(&mut self, path: &Path) {
        let normalized = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if self.settings.general.last_project_path.as_ref() != Some(&normalized) {
            self.settings.general.last_project_path = Some(normalized);
            self.save_settings();
        }
    }
}
