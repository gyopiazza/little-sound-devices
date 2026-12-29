//! New, open, save and quit, and the question about unsaved changes.

use std::path::{Path, PathBuf};

use daw_core::{APP_NAME, DawHost, LoadedProject, PROJECT_FILE_EXTENSION, Project, ProjectFile};
use daw_engine::load_audio_file;
use gpui_kit::*;

use super::missing_audio::LocatedAudio;
use super::{DawApp, DawClipboard, Hover, ProjectAudioList, Selection, SettingsTab};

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

pub(super) fn load_project(path: &Path) -> Result<LoadedProject, String> {
    Ok(ProjectFile::load_from_path(path)?.into_project(load_audio_file))
}

/// Where to save a project the user wants at `chosen`: in a folder of its own, unless it is the
/// one that is there already.
fn in_own_folder(chosen: PathBuf, current: Option<&Path>) -> Result<PathBuf, String> {
    let (Some(name), Some(stem), Some(dir)) =
        (chosen.file_name(), chosen.file_stem(), chosen.parent())
    else {
        return Err(format!("invalid path '{}'", chosen.display()));
    };
    // The dialog has asked whether to replace a file that exists.
    let has_folder = dir.file_name() == Some(stem) || current.and_then(Path::parent) == Some(dir);
    if has_folder || chosen.exists() {
        return Ok(chosen);
    }
    let path = dir.join(stem).join(name);
    if path.exists() && current != Some(&path) {
        return Err(format!("there is already a project in '{}'", dir.join(stem).display()));
    }
    Ok(path)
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
        if self.wait_for_save(PendingUnsavedAction::NewProject) {
            return;
        }
        if self.check_unsaved_changes() {
            self.pending_unsaved_action = Some(PendingUnsavedAction::NewProject);
            cx.notify();
        } else {
            self.reset_to_new_project_state(cx);
        }
    }

    pub fn request_open_project(&mut self, cx: &mut Context<Self>) {
        self.close_command_palette(cx);
        if self.wait_for_save(PendingUnsavedAction::OpenProject) {
            return;
        }
        if self.check_unsaved_changes() {
            self.pending_unsaved_action = Some(PendingUnsavedAction::OpenProject);
            cx.notify();
        } else {
            self.open_project_dialog(cx);
        }
    }

    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        if !self.force_quit && self.wait_for_save(PendingUnsavedAction::Quit) {
            return;
        }
        if self.force_quit || !self.check_unsaved_changes() {
            self.shutdown_and_quit(cx);
        } else {
            self.close_command_palette(cx);
            self.pending_unsaved_action = Some(PendingUnsavedAction::Quit);
            cx.notify();
        }
    }

    pub fn should_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.force_quit && self.wait_for_save(PendingUnsavedAction::Quit) {
            return false;
        }
        if self.force_quit || !self.check_unsaved_changes() {
            self.cleanup_before_exit();
            cx.quit();
            true
        } else {
            if self.palette.open {
                self.close_command_palette_with_window(window, cx);
            }
            self.pending_unsaved_action = Some(PendingUnsavedAction::Quit);
            self.sync_window_title(window);

            if let Some((track_id, location)) = self.pending_rename.take() {
                self.begin_rename_track(track_id, location, window, cx);
            }

            if self.settings_window.open
                && self.settings_window.tab == SettingsTab::Audio
                && self.settings_window.selects_dirty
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
            self.save_to(path, None, Some(action), cx);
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
            self.save_to(path, None, None, cx);
        } else {
            self.save_project_as_then(None, cx);
        }
    }

    pub fn save_project_as(&mut self, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        self.save_project_as_then(None, cx);
    }

    pub fn show_project_folder(&mut self, cx: &mut Context<Self>) {
        match &self.project_path {
            Some(path) => cx.reveal_path(path),
            None => {
                self.status_message = Some("Save the project to give it a folder".into());
                cx.notify();
            }
        }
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
                let name = path.file_stem().and_then(|s| s.to_str()).map(str::to_string);
                match in_own_folder(path, app.project_path.as_deref()) {
                    Ok(path) => app.save_to(path, name, follow_up, cx),
                    Err(err) => {
                        app.status_message = Some(format!("Save failed: {err}"));
                        cx.notify();
                    }
                }
            },
            cx,
        );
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

    /// Open the project that the app starts with, while its window comes up. Only problems are
    /// worth a message, unless there is one already.
    pub(super) fn open_project_at_launch(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.opening = Some(cx.spawn(async move |this, cx| {
            let from = path.clone();
            let load = cx.background_executor().spawn(async move { load_project(&from) });
            let loaded = load.await;
            let _ = this.update(cx, |app, cx| {
                app.opening = None;
                let problem = match loaded {
                    Ok(_) if app.has_unsaved_changes() => {
                        let name = path.file_stem().unwrap_or_default().to_string_lossy();
                        Some(format!("Did not open {name}, to keep your changes"))
                    }
                    Ok(loaded) => {
                        let problems = describe_warnings(&loaded.warnings);
                        app.show_project(loaded, Some(path), cx);
                        problems
                    }
                    Err(err) => Some(format!("Open failed: {err}")),
                };
                app.status_message = app.status_message.take().or(problem);
                cx.notify();
            });
        }));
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
        self.selection = Selection::default();
        self.midi_lanes.show_only(loaded.midi_lanes);
        self.pending_join = None;
        self.opening = None;
        // Goes on in the background, but is not about this project.
        self.saving = None;
        self.unsaved_takes.clear();
        self.located_audio = LocatedAudio::default();
        self.missing_audio_dialog = None;
        // The same project opened again looks unchanged, though its files may be gone.
        self.browser.project_audio = ProjectAudioList::default();
        let mut project = loaded.project;
        // A file remembers the rate of the device it was saved with.
        project.sample_rate = self.engine_sample_rate();
        self.replace_project(project, &loaded.device_states, cx);
        if let Some(path) = &path {
            self.search_missing_audio(path, cx);
        }
        self.project_path = path;
        self.history.clear();
        self.arrangement.scroll_to_start();
        self.detail.scroll_to_start();
        self.shown_clips = Default::default();
        if let Some(DawClipboard::MidiNotes { active_clip, .. }) = &mut self.clipboard {
            *active_clip = None;
        }
        self.mixer.scroll_x = 0.0;
        self.hover = Hover::default();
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::in_own_folder;

    #[test]
    fn a_project_gets_a_folder_of_its_own() {
        let dir = std::env::temp_dir().join(format!("daw-own-folder-{}", std::process::id()));
        let path = |s: &str| dir.join(s);
        let place = |chosen: &str, current: Option<&Path>| in_own_folder(path(chosen), current);

        assert_eq!(place("Song.daw", None), Ok(path("Song/Song.daw")));
        assert_eq!(place("Song/Song.daw", None), Ok(path("Song/Song.daw")));
        // Another version beside the present one shares its audio.
        let current = path("Song/Song.daw");
        assert_eq!(place("Song/Song 2.daw", Some(&current)), Ok(path("Song/Song 2.daw")));

        std::fs::create_dir_all(path("Song")).unwrap();
        std::fs::write(&current, "").unwrap();
        // The dialog did not ask about this one.
        assert!(place("Song.daw", None).is_err());
        assert_eq!(place("Song.daw", Some(&current)), Ok(current.clone()));
        std::fs::write(path("Old.daw"), "").unwrap();
        assert_eq!(place("Old.daw", None), Ok(path("Old.daw")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
