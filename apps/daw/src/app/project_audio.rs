//! The audio files of the project as the browser lists them, and copying them into its folder.

use std::collections::BTreeMap;
use std::path::PathBuf;

use daw_core::{AudioFile, AudioFileId, AudioFiles, DawHost};
use gpui_kit::*;

use super::audio_files::{copy_to, is_own, media_dir};
use super::missing_audio::count_files;
use super::{BrowserRow, BrowserView, DawApp};

/// Where a file is, in the order in which they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AudioPlace {
    Missing,
    External,
    ProjectFolder,
}

pub struct ProjectAudioFile {
    pub id: AudioFileId,
    pub name: SharedString,
    pub path: PathBuf,
    pub place: AudioPlace,
}

/// The files that clips use, and the state of the project they are from.
#[derive(Default)]
pub struct ProjectAudioList {
    pub files: Vec<ProjectAudioFile>,
    listed: Option<(u64, AudioFiles, u64, Option<PathBuf>)>,
}

impl ProjectAudioList {
    pub fn count(&self, place: AudioPlace) -> usize {
        self.files.iter().filter(|file| file.place == place).count()
    }
}

impl<H: DawHost> DawApp<H> {
    fn project_audio(&self) -> Vec<ProjectAudioFile> {
        let clips = self.project.audio_clips();
        let used: BTreeMap<AudioFileId, bool> =
            clips.map(|clip| (clip.file, clip.is_missing())).collect();
        let project_path = self.project_path.as_deref();
        let mut files: Vec<ProjectAudioFile> = used
            .into_iter()
            .filter_map(|(id, missing)| {
                let path = self.project.audio_files.get(id)?.path.clone();
                let place = if missing {
                    AudioPlace::Missing
                } else if is_own(&path, project_path) {
                    AudioPlace::ProjectFolder
                } else {
                    AudioPlace::External
                };
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                Some(ProjectAudioFile { id, name: name.into_owned().into(), path, place })
            })
            .collect();
        files.sort_by_cached_key(|file| (file.place, file.name.to_lowercase(), file.path.clone()));
        files
    }

    pub(super) fn is_project_audio_outdated(&self) -> bool {
        self.browser.project_audio.listed.as_ref().is_none_or(|(revision, files, located, path)| {
            *revision != self.history.revision()
                || *located != self.located_audio.changes
                || *path != self.project_path
                || *files != self.project.audio_files
        })
    }

    /// List the files again if the project changed. Called before the browser is drawn.
    pub(super) fn sync_project_audio(&mut self) {
        if !self.is_project_audio_outdated() {
            return;
        }
        self.browser.project_audio = ProjectAudioList {
            files: self.project_audio(),
            listed: Some((
                self.history.revision(),
                self.project.audio_files.clone(),
                self.located_audio.changes,
                self.project_path.clone(),
            )),
        };
        if self.browser.view == BrowserView::ProjectAudio {
            self.relist_browser_rows();
        }
    }

    /// Show the file `id` among those of the project.
    pub fn show_project_audio(&mut self, id: AudioFileId, cx: &mut Context<Self>) {
        if !self.settings.browser.visible {
            self.toggle_browser(cx);
        }
        self.clear_browser_search();
        self.sync_project_audio();
        self.show_browser_view(BrowserView::ProjectAudio, cx);
        let files = &self.browser.project_audio.files;
        let is_file = |row: &BrowserRow| {
            matches!(row, BrowserRow::ProjectAudio(ix) if files.get(*ix).is_some_and(|f| f.id == id))
        };
        if let Some(ix) = self.browser.rows.iter().position(is_file) {
            self.select_browser_row(ix, cx);
        }
        cx.notify();
    }

    /// Copy every external file into the project folder.
    pub fn collect_audio_files(&mut self, cx: &mut Context<Self>) {
        let files = self.project_audio();
        let external = files.iter().filter(|file| file.place == AudioPlace::External);
        let ids: Vec<AudioFileId> = external.map(|file| file.id).collect();
        if ids.is_empty() {
            self.status_message = Some("No external audio files to collect".into());
            cx.notify();
        } else {
            self.copy_into_project(ids, cx);
        }
    }

    /// Copy files into the project folder and use the copies from now on. Not an undo step, as
    /// the clips stay the same.
    pub fn copy_into_project(&mut self, ids: Vec<AudioFileId>, cx: &mut Context<Self>) {
        let Some(project_path) = self.project_path.clone() else {
            self.status_message = Some("Save the project to give it a folder".into());
            cx.notify();
            return;
        };
        let files = ids.into_iter();
        let files: Vec<(AudioFileId, AudioFile)> = files
            .filter_map(|id| Some((id, self.project.audio_files.get(id)?.clone())))
            .collect();
        self.status_message = Some("Collecting audio files…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let dir = media_dir(Some(&project_path));
            let copy = async move {
                let copied = files.into_iter().map(|(id, file)| {
                    let copy = copy_to(&file.path, &dir);
                    (id, file, copy)
                });
                copied.collect::<Vec<_>>()
            };
            let copied = cx.background_executor().spawn(copy).await;
            let _ = this.update(cx, |app, cx| {
                if app.project_path.as_ref() == Some(&project_path) {
                    app.use_copies(copied, cx);
                }
            });
        })
        .detach();
    }

    fn use_copies(
        &mut self,
        copied: Vec<(AudioFileId, AudioFile, Result<PathBuf, String>)>,
        cx: &mut Context<Self>,
    ) {
        let mut problem = None;
        let mut count = 0;
        for (id, file, copy) in copied {
            match copy {
                // Unless it was found in another place meanwhile.
                Ok(path) if self.project.audio_files.get(id) == Some(&file) => {
                    self.project.audio_files.insert(id, AudioFile { path, ..file });
                    count += 1;
                }
                Ok(_) => {}
                Err(err) => problem = Some(err),
            }
        }
        if count > 0 {
            self.located_audio.changes += 1;
        }
        let done = format!("Collected {}", count_files(count, "audio file"));
        self.status_message = Some(match problem {
            Some(problem) => format!("{done} · {problem}"),
            None => done,
        });
        self.notify_all(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use daw_core::{AudioClip, ClipKind, TrackKind};
    use daw_engine::{load_audio_file, write_wav_f32};
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Entity, TestAppContext, px, test::TestWindowExt as _,
    };

    use super::AudioPlace;
    use crate::app::test_support::TestPluginHost;
    use crate::app::tests::open_test_daw;
    use crate::app::{BrowserItem, BrowserRow, BrowserView, DawApp, DragState};

    type Daw = Entity<DawApp<TestPluginHost>>;

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A saved project with one file of its own, two external ones, and one that is missing.
    fn open(test: &str, cx: &mut TestAppContext) -> (AnyWindowHandle, Daw, Folder) {
        let (handle, app) = open_test_daw(cx);
        let folder = Folder(std::env::temp_dir().join(format!("daw-{test}-{}", std::process::id())));
        let song = folder.0.join("song/song.daw");
        app.update(cx, |a, cx| {
            let track = a.project.add_track(TrackKind::Audio, None);
            let files = ["song/Media/take.wav", "loops/b.wav", "loops/a.wav", "gone/kick.wav"];
            for (i, name) in files.into_iter().enumerate() {
                let path = folder.0.join(name);
                let sound = vec![0.25; 4_800 * (i + 1)];
                write_wav_f32(&path, 48_000, &sound, &sound).unwrap();
                let audio = Arc::new(load_audio_file(&path).unwrap());
                let id = a.project.audio_files.add(path, &audio);
                let clip = AudioClip::new(audio, name.into(), Some(id));
                a.project.add_clip(track, name, i as f64, 1.0, ClipKind::Audio(clip)).unwrap();
            }
            a.save_to(song.clone(), None, None, cx);
        });
        cx.run_until_parked();
        std::fs::remove_dir_all(folder.0.join("gone")).unwrap();
        app.update(cx, |a, cx| {
            a.open_project_at_launch(song.clone(), cx);
            if !a.settings.browser.visible {
                a.toggle_browser(cx);
            }
        });
        cx.run_until_parked();
        draw(handle, cx);
        (handle, app, folder)
    }

    fn draw(handle: AnyWindowHandle, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
            cx.run_until_parked();
        }
    }

    fn rows(app: &Daw, cx: &mut TestAppContext) -> Vec<String> {
        app.update(cx, |a, _| {
            let rows = a.browser.rows.iter().map(|row| match row {
                BrowserRow::AudioPlace { place, count } => format!("{place:?} {count}"),
                BrowserRow::ProjectAudio(ix) => a.browser.project_audio.files[*ix].name.to_string(),
                row => format!("{row:?}"),
            });
            rows.collect()
        })
    }

    #[gpui_kit::test]
    fn the_browser_lists_the_files_and_collects_external_ones(cx: &mut TestAppContext) {
        let (handle, app, folder) = open("project-audio", cx);
        app.update(cx, |a, cx| {
            a.close_missing_audio_dialog(cx);
            a.show_browser_view(BrowserView::ProjectAudio, cx);
        });
        draw(handle, cx);
        let listed = ["Missing 1", "kick.wav", "External 2", "a.wav", "b.wav", "ProjectFolder 1", "take.wav"];
        assert_eq!(rows(&app, cx), listed);
        app.update(cx, |a, _| {
            let item = |row: usize| a.browser_item(a.browser.rows[row]);
            assert_eq!(item(1), None, "nothing to drag");
            assert_eq!(item(3), Some(BrowserItem::File(folder.0.join("loops/a.wav"))));
        });

        cx.update_window(handle, |_, w, cx| w.click("browser-collect-audio", cx)).unwrap();
        cx.run_until_parked();
        draw(handle, cx);
        let listed = ["Missing 1", "kick.wav", "ProjectFolder 3", "a.wav", "b.wav", "take.wav"];
        assert_eq!(rows(&app, cx), listed);
        app.update(cx, |a, cx| {
            assert_eq!(a.status_message.as_deref(), Some("Collected 2 audio files"));
            assert!(a.has_unsaved_changes() && !a.history.can_undo());
            let song = a.project_path.clone().unwrap();
            a.save_to(song, None, None, cx);
        });
        cx.run_until_parked();
        assert!(folder.0.join("loops/a.wav").exists(), "originals are not touched");

        // Now the project has all it needs.
        std::fs::remove_dir_all(folder.0.join("loops")).unwrap();
        app.update(cx, |a, cx| {
            let song = a.project_path.clone().unwrap();
            a.open_project_at_launch(song, cx);
        });
        cx.run_until_parked();
        app.update(cx, |a, _| assert_eq!(a.project.missing_audio().len(), 1));
    }

    #[gpui_kit::test]
    fn the_list_follows_edits(cx: &mut TestAppContext) {
        let (handle, app, _folder) = open("project-audio-edits", cx);
        app.update(cx, |a, cx| {
            a.show_browser_view(BrowserView::ProjectAudio, cx);
            let track = a.project.tracks.iter().find(|t| !t.clips.is_empty()).unwrap();
            let own = (track.id, track.clips[0].id);
            a.project.selected_clips = [own].into();
            a.project.selected_clip = Some(own);
            a.delete_selection(cx);
        });
        draw(handle, cx);
        assert!(!rows(&app, cx).contains(&"take.wav".to_string()));
        app.update(cx, |a, cx| a.undo(cx));
        draw(handle, cx);
        assert!(rows(&app, cx).contains(&"take.wav".to_string()));
    }

    #[gpui_kit::test]
    fn the_name_of_a_clip_leads_to_its_missing_file(cx: &mut TestAppContext) {
        let (handle, app, _folder) = open("project-audio-click", cx);
        // Not Now.
        cx.update_window(handle, |_, w, cx| w.click("btn-missing-later", cx)).unwrap();
        cx.run_until_parked();
        let click = |ix: usize, cx: &mut TestAppContext| {
            app.update(cx, |a, cx| {
                let track = a.project.tracks.iter().find(|t| !t.clips.is_empty()).unwrap();
                let (track_id, clip_id) = (track.id, track.clips[ix].id);
                a.drag.state = Some(DragState::MoveClip {
                    track_id,
                    clip_id,
                    start_beat: 0.0,
                    start_x: px(0.0),
                    start_scroll_x: 0.0,
                    current_x: px(0.0),
                    has_dragged: false,
                });
                a.handle_mouse_up(cx);
            });
        };
        app.update(cx, |a, _| assert!(a.missing_audio_dialog.is_none()));
        click(0, cx);
        app.update(cx, |a, _| assert_eq!(a.browser.view, BrowserView::All));
        click(3, cx);
        draw(handle, cx);
        app.update(cx, |a, _| {
            assert_eq!(a.browser.view, BrowserView::ProjectAudio);
            let row = a.browser.rows[a.browser.selected.unwrap()];
            let BrowserRow::ProjectAudio(ix) = row else { panic!("expected a file") };
            let file = &a.browser.project_audio.files[ix];
            assert_eq!(file.place, AudioPlace::Missing);
        });
    }
}
