//! Saving the project while the user goes on working and playing.
//!
//! The UI only collects what is to be saved: the settings of the plugins, which have to be asked
//! on the main thread, and a copy of the project, which shares its audio. The rest happens in the
//! background.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use daw_core::{
    AudioFile, AudioFileId, DawHost, DeviceId, DeviceStates, Project, ProjectFile, ShownMidiLanes,
};
use gpui_kit::*;

use super::audio_files::bring_audio;
use super::project_files::PendingUnsavedAction;
use super::DawApp;

/// The save that is under way. It ends without effect on the app once this is replaced or gone.
pub(super) struct Save {
    id: u64,
    path: PathBuf,
    /// Name the project gets with this save.
    name: Option<String>,
    /// What the user waits to do once everything is saved.
    then: Option<PendingUnsavedAction>,
    /// Asked for while this one was under way.
    next: Option<(PathBuf, Option<String>)>,
}

/// ID, former place if any, and new place.
type NewFiles = Vec<(AudioFileId, Option<AudioFile>, AudioFile)>;

/// What has been collected for the background.
struct Snapshot {
    project: Project,
    states: DeviceStates,
    midi_lanes: ShownMidiLanes,
    /// Where the project was saved before.
    old_path: Option<PathBuf>,
    /// Takes that nothing else can refer to yet.
    unsaved_takes: HashSet<PathBuf>,
    /// Of the project, the plugins and the places of audio, to tell changes made after this.
    revision: u64,
    plugin_changes: u64,
    located_audio: u64,
    /// Whether all plugins handed over their settings.
    complete: bool,
}

impl Snapshot {
    /// Runs in the background. Returns the audio files that are new in the folder of `path`.
    fn write(&mut self, path: &Path) -> Result<NewFiles, String> {
        let old_files = self.project.audio_files.clone();
        // Must succeed first, or that audio would be lost.
        let new = bring_audio(&mut self.project, self.old_path.as_deref(), path)?;
        let mut file = ProjectFile::from_project(&self.project, &self.states);
        file.midi_lanes = self.midi_lanes;
        file.save_to_path(path)?;
        let new = new.into_iter().map(|(id, file)| (id, old_files.get(id).cloned(), file));
        let new: NewFiles = new.collect();
        for (_, old, new) in &new {
            if let Some(old) = old
                && self.unsaved_takes.contains(&old.path)
                && new.path.exists()
            {
                let _ = std::fs::remove_file(&old.path);
            }
        }
        Ok(new)
    }
}

impl<H: DawHost> DawApp<H> {
    /// Save to `path`, and go on with `then` when that worked and nothing changed since.
    pub(super) fn save_to(
        &mut self,
        path: PathBuf,
        name: Option<String>,
        then: Option<PendingUnsavedAction>,
        cx: &mut Context<Self>,
    ) {
        if let Some(save) = &mut self.saving {
            save.next = Some((path, name));
            save.then = then.or(save.then);
            return;
        }
        self.last_save_id += 1;
        let id = self.last_save_id;
        self.saving = Some(Save { id, path: path.clone(), name: name.clone(), then, next: None });
        self.status_message = Some("Saving…".into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let Ok((device_ids, plugin_changes)) = this.update(cx, |app, _| app.devices_to_save())
            else {
                return;
            };
            // A plugin may take a while, and VST3 plugins and Audio Units cannot play meanwhile.
            // One at a time, so that neither the UI nor the audio waits for all of them.
            let mut states = DeviceStates::new();
            for &device_id in &device_ids {
                let captured = this.update(cx, |app, _| {
                    app.is_saving(id).then(|| app.device_settings_to_save(device_id))
                });
                let Ok(Some(captured)) = captured else {
                    return;
                };
                states.extend(captured);
                cx.background_executor().spawn(async {}).await;
            }
            let snapshot = this.update(cx, |app, _| {
                app.is_saving(id).then(|| app.snapshot(name, &device_ids, states, plugin_changes))
            });
            let Ok(Some(mut snapshot)) = snapshot else {
                return;
            };
            let write = async move {
                let result = snapshot.write(&path);
                (snapshot, result)
            };
            let (snapshot, result) = cx.background_executor().spawn(write).await;
            let _ = this.update(cx, |app, cx| {
                if app.is_saving(id) {
                    app.finish_save(snapshot, result, cx);
                }
            });
        })
        .detach();
    }

    fn is_saving(&self, id: u64) -> bool {
        self.saving.as_ref().is_some_and(|save| save.id == id)
    }

    /// If a save is under way, do `action` after it instead of now.
    pub(super) fn wait_for_save(&mut self, action: PendingUnsavedAction) -> bool {
        let Some(save) = &mut self.saving else {
            return false;
        };
        save.then = Some(action);
        true
    }

    fn snapshot(
        &mut self,
        name: Option<String>,
        asked: &[DeviceId],
        mut states: DeviceStates,
        plugin_changes: u64,
    ) -> Snapshot {
        // Those that came while the others were asked.
        let (device_ids, _) = self.devices_to_save();
        for device_id in device_ids.into_iter().filter(|id| !asked.contains(id)) {
            states.extend(self.device_settings_to_save(device_id));
        }

        let mut project = self.project.clone();
        project.name = name.unwrap_or(project.name);
        Snapshot {
            project,
            states,
            midi_lanes: self.midi_lanes.shown(),
            old_path: self.project_path.clone(),
            unsaved_takes: self.unsaved_takes.clone(),
            located_audio: self.located_audio.changes,
            revision: self.history.revision(),
            plugin_changes,
            complete: !self.has_plugin_issues(),
        }
    }

    fn finish_save(
        &mut self,
        snapshot: Snapshot,
        result: Result<NewFiles, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(Save { path, name, then, next, .. }) = self.saving.take() else {
            return;
        };
        cx.notify();
        let new_files = match result {
            Ok(new_files) => new_files,
            Err(err) => {
                self.show_plugin_issues(Some(format!("Save failed: {err}")));
                return;
            }
        };
        for (id, old, new) in new_files {
            if let Some(old) = &old {
                self.unsaved_takes.remove(&old.path);
            }
            // Unless the user pointed to another file meanwhile.
            if self.project.audio_files.get(id) == old.as_ref() {
                self.project.audio_files.insert(id, new);
            }
        }
        self.located_audio.saved = snapshot.located_audio;
        if let Some(name) = name {
            self.project.name = name;
        }
        self.record_last_project_path(&path);
        self.project_path = Some(path);
        self.history.mark_saved_at(snapshot.revision);
        self.mark_plugins_saved(&snapshot.states, snapshot.plugin_changes, snapshot.complete);
        self.show_plugin_issues(Some(format!("Saved {}", self.project.name)));

        if let Some((path, name)) = next {
            self.save_to(path, name, then, cx);
        } else if let Some(action) = then {
            // A plugin that kept its settings to itself must not be lost silently, and neither
            // must what the user did meanwhile.
            if self.has_unsaved_changes() {
                self.pending_unsaved_action = Some(action);
            } else {
                self.proceed(action, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use daw_core::{ExpressionKind, ProjectFile, ShownMidiLanes, TrackKind};
    use daw_engine::load_audio_file;
    use gpui_kit::TestAppContext;

    use crate::app::project_files::load_project;
    use crate::app::{MidiLane, MidiLaneKind, PendingUnsavedAction};
    use crate::app::tests::open_test_daw;

    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            Self(std::env::temp_dir().join(format!("daw-{test}-{}", std::process::id())))
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tracks(path: &Path) -> usize {
        let file = ProjectFile::load_from_path(path).unwrap();
        file.into_project(load_audio_file).project.tracks.len()
    }

    #[gpui_kit::test]
    fn changes_made_during_a_save_stay_unsaved(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let folder = Folder::new("save-meanwhile");
        let path = folder.file("song.daw");
        let before = app.update(cx, |a, cx| {
            a.add_track(TrackKind::Audio, cx);
            a.save_to(path.clone(), None, None, cx);
            a.project.tracks.len()
        });
        // Not a moment of the save may block the user.
        cx.executor().tick();
        app.update(cx, |a, cx| {
            assert!(a.saving.is_some());
            a.add_track(TrackKind::Audio, cx);
        });
        cx.run_until_parked();
        let saved = tracks(&path);
        app.update(cx, |a, cx| {
            assert!(a.saving.is_none());
            assert_eq!(a.has_unsaved_changes(), saved == before);
            a.save_to(path.clone(), None, None, cx);
        });
        cx.run_until_parked();
        assert_eq!(tracks(&path), before + 1);
        app.update(cx, |a, _| assert!(!a.has_unsaved_changes()));
    }

    #[gpui_kit::test]
    fn a_project_opens_with_the_lanes_it_was_saved_with(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let folder = Folder::new("save-lanes");
        let path = folder.file("song.daw");
        let shown = app.update(cx, |a, cx| {
            let bend = MidiLane::Envelopes(ExpressionKind::PitchBend);
            for lane in [bend, MidiLane::Values(MidiLaneKind::Probability)] {
                a.toggle_midi_lane(lane, cx);
            }
            a.toggle_midi_lane(MidiLane::Values(MidiLaneKind::Velocity), cx);
            // Only a change of the view, which there is no need to ask about.
            assert!(!a.has_unsaved_changes());
            a.save_to(path.clone(), None, None, cx);
            a.midi_lanes.shown()
        });
        cx.run_until_parked();
        assert!(shown.pitch_bend && shown.probability && !shown.velocity);
        app.update(cx, |a, cx| {
            a.reset_to_new_project_state(cx);
            assert_eq!(a.midi_lanes.shown(), ShownMidiLanes::default());
            a.show_project(load_project(&path).unwrap(), Some(path.clone()), cx);
            assert_eq!(a.midi_lanes.shown(), shown);
        });
    }

    #[gpui_kit::test]
    fn saves_follow_one_another_and_the_last_one_counts(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let folder = Folder::new("save-twice");
        let (first, second) = (folder.file("a.daw"), folder.file("b.daw"));
        let count = app.update(cx, |a, cx| {
            a.save_to(first.clone(), None, None, cx);
            a.add_track(TrackKind::Audio, cx);
            a.save_to(second.clone(), Some("b".into()), None, cx);
            a.project.tracks.len()
        });
        cx.run_until_parked();
        assert!(first.exists());
        assert_eq!(tracks(&second), count);
        app.update(cx, |a, _| {
            assert_eq!(a.project_path.as_ref(), Some(&second));
            assert_eq!(a.project.name, "b");
            assert!(!a.has_unsaved_changes());
        });
    }

    #[gpui_kit::test]
    fn what_follows_a_save_waits_for_it(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let folder = Folder::new("save-then");
        let path = folder.file("song.daw");
        app.update(cx, |a, cx| {
            a.add_track(TrackKind::Audio, cx);
            a.save_to(path.clone(), None, None, cx);
            a.request_new_project(cx);
            assert!(a.pending_unsaved_action.is_none(), "nothing to ask: it is being saved");
            assert!(a.project_path.is_none());
        });
        cx.run_until_parked();
        assert!(path.exists());
        app.update(cx, |a, cx| {
            assert!(a.project_path.is_none(), "a new project");
            assert!(a.pending_unsaved_action.is_none());

            // Where a file is in the way of the folder, saving fails, and nothing follows.
            a.add_track(TrackKind::Audio, cx);
            let blocked = path.join("song.daw");
            a.save_to(blocked, None, Some(PendingUnsavedAction::NewProject), cx);
        });
        let count = app.update(cx, |a, _| a.project.tracks.len());
        cx.run_until_parked();
        app.update(cx, |a, _| {
            assert_eq!(a.project.tracks.len(), count);
            assert!(a.has_unsaved_changes());
            assert!(a.status_message.as_ref().unwrap().starts_with("Save failed"));
        });
    }

    #[gpui_kit::test]
    fn another_project_is_not_touched_by_an_earlier_save(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let folder = Folder::new("save-gone");
        app.update(cx, |a, cx| {
            a.save_to(folder.file("song.daw"), Some("song".into()), None, cx);
            a.reset_to_new_project_state(cx);
        });
        cx.run_until_parked();
        app.update(cx, |a, _| {
            assert!(a.project_path.is_none());
            assert_ne!(a.project.name, "song");
        });
    }

    #[gpui_kit::test]
    fn the_project_of_the_last_time_opens_unless_the_user_was_faster(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let folder = Folder::new("launch");
        let path = folder.file("song.daw");
        app.update(cx, |a, cx| {
            a.add_track(TrackKind::Audio, cx);
            a.save_to(path.clone(), None, None, cx);
        });
        cx.run_until_parked();

        for is_faster in [false, true] {
            let (_window, app) = open_test_daw(cx);
            let tracks = app.update(cx, |a, cx| {
                a.open_project_at_launch(path.clone(), cx);
                if is_faster {
                    a.add_track(TrackKind::Midi, cx);
                    a.add_track(TrackKind::Midi, cx);
                }
                a.project.tracks.len()
            });
            cx.run_until_parked();
            app.update(cx, |a, _| {
                assert_eq!(a.project_path.is_none(), is_faster);
                assert_eq!(a.project.tracks.len(), if is_faster { tracks } else { tracks + 1 });
            });
        }
    }
}
