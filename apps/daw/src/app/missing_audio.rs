//! Finding audio files that are no longer where the project left them.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use daw_core::{AudioBuffer, AudioClip, AudioFile, AudioFileId, DawHost, Project};
use daw_engine::{AUDIO_EXTENSIONS, load_audio_file};
use gpui_kit::*;

use super::DawApp;
use super::browser::{EntryKind, FolderIndex};

/// Audio that was missing when the project was opened and has been found since.
#[derive(Default)]
pub(super) struct LocatedAudio {
    /// For undo steps and copied clips from before.
    audio: HashMap<AudioFileId, Arc<AudioBuffer>>,
    /// Counts how often files were found, or copied into the project folder.
    pub changes: u64,
    /// `changes` as of the last save.
    pub saved: u64,
    /// Stops when dropped.
    search: Option<Task<()>>,
}

impl LocatedAudio {
    pub fn is_unsaved(&self) -> bool {
        self.changes != self.saved
    }

    pub fn fill(&self, clip: &mut AudioClip) {
        if clip.is_missing()
            && let Some(audio) = self.audio.get(&clip.file)
        {
            clip.locate(Arc::clone(audio));
        }
    }

    fn fill_project(&self, project: &mut Project) {
        if !self.audio.is_empty() {
            project.audio_clips_mut().for_each(|(_, _, clip)| self.fill(clip));
        }
    }
}

struct Found {
    id: AudioFileId,
    path: PathBuf,
    audio: AudioBuffer,
}

/// The audio files in `dirs` whose names `wanted` contains, in lowercase, by that name.
fn files_named(wanted: &HashSet<String>, dirs: &[PathBuf]) -> HashMap<String, Vec<PathBuf>> {
    let mut found: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut seen = HashSet::new();
    for index in dirs.iter().filter_map(|dir| FolderIndex::scan(dir).ok()) {
        for entry in index.entries.into_iter().filter(|e| e.kind == EntryKind::Audio) {
            let name = entry.name.to_lowercase();
            // One folder may contain another.
            if wanted.contains(&name)
                && seen.insert(entry.path.canonicalize().unwrap_or_else(|_| entry.path.clone()))
            {
                found.entry(name).or_default().push(entry.path);
            }
        }
    }
    found
}

fn lower_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Folders to look in together.
struct Search {
    dirs: Vec<PathBuf>,
    /// Whether a name is enough for a file whose length was never saved. Elsewhere it may be any
    /// other file with that name.
    trusts_names: bool,
}

/// Look for `missing` by name, in one place after the other. Only takes a file that is the only
/// one to match: a guess could go unnoticed.
fn search(mut missing: Vec<(AudioFileId, AudioFile)>, places: &[Search]) -> Vec<Found> {
    let mut found = Vec::new();
    for place in places {
        if missing.is_empty() {
            break;
        }
        let wanted = missing.iter().map(|(_, file)| lower_name(&file.path)).collect();
        let candidates = files_named(&wanted, &place.dirs);
        missing.retain(|(id, file)| {
            if file.frames == 0 && !place.trusts_names {
                return true;
            }
            let paths = candidates.get(&lower_name(&file.path)).into_iter().flatten();
            let mut matches = paths.filter_map(|path| {
                let audio = load_audio_file(path).ok()?;
                let same = audio.sample_rate == file.sample_rate && file.matches(&audio);
                same.then(|| Found { id: *id, path: path.clone(), audio })
            });
            match (matches.next(), matches.next()) {
                (Some(only), None) => {
                    found.push(only);
                    false
                }
                (None, _) => true,
                // Not looked for any further either.
                (Some(_), Some(_)) => false,
            }
        });
    }
    found
}

/// The last folders of `dir`, which tell more than the first ones where there is little room.
fn short_folder(dir: &Path) -> String {
    const SHOWN: usize = 3;
    let names: Vec<_> = dir
        .components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    if names.len() <= SHOWN {
        return dir.display().to_string();
    }
    let last = names[names.len() - SHOWN..].join(std::path::MAIN_SEPARATOR_STR);
    format!("…{}{last}", std::path::MAIN_SEPARATOR)
}

pub(super) fn count_files(count: usize, what: &str) -> String {
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}

pub fn missing_files_title(count: usize) -> String {
    let verb = if count == 1 { "is" } else { "are" };
    format!("{} {verb} missing", count_files(count, "audio file"))
}

/// The dialog about files that were not found when the project was opened.
pub struct MissingAudioDialog {
    pub files: Vec<MissingAudioRow>,
    /// What is going on, or came of the last try.
    pub message: Option<SharedString>,
}

pub struct MissingAudioRow {
    pub id: AudioFileId,
    pub name: SharedString,
    /// Where the file was.
    pub folder: SharedString,
    pub clips: usize,
    pub is_found: bool,
    pub note: Option<SharedString>,
}

impl<H: DawHost> DawApp<H> {
    fn missing_audio(&self) -> Vec<(AudioFileId, AudioFile)> {
        let missing = self.project.missing_audio().into_iter();
        missing
            .filter_map(|id| Some((id, self.project.audio_files.get(id)?.clone())))
            .collect()
    }

    /// Look for the missing audio of the project just opened from `path`, while it can be used.
    pub(super) fn search_missing_audio(&mut self, path: &Path, cx: &mut Context<Self>) {
        let missing = self.missing_audio();
        let Some(project_dir) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        if missing.is_empty() {
            return;
        }
        let places = [
            Search { dirs: vec![project_dir], trusts_names: true },
            Search { dirs: self.settings.browser.folders.clone(), trusts_names: false },
        ];
        self.located_audio.search = Some(cx.spawn(async move |this, cx| {
            let find = async move { search(missing, &places) };
            let found = cx.background_executor().spawn(find).await;
            let _ = this.update(cx, |app, cx| {
                let count = found.len();
                app.locate_audio(found, cx);
                app.open_missing_audio_dialog();
                let still_missing = app.project.missing_audio().len();
                let parts = [
                    (count > 0).then(|| format!("Found {}", count_files(count, "moved file"))),
                    (still_missing > 0).then(|| missing_files_title(still_missing)),
                ];
                app.status_message =
                    Some(parts.into_iter().flatten().collect::<Vec<_>>().join(" · "));
                cx.notify();
            });
        }));
    }

    /// Ask about all missing files at once, if there are any.
    fn open_missing_audio_dialog(&mut self) {
        let rows = self.missing_audio().into_iter().map(|(id, file)| {
            let name = file.path.file_name().unwrap_or_default().to_string_lossy();
            MissingAudioRow {
                id,
                name: name.into_owned().into(),
                folder: file.path.parent().map(short_folder).unwrap_or_default().into(),
                clips: self.project.audio_clips().filter(|clip| clip.file == id).count(),
                is_found: false,
                note: None,
            }
        });
        let mut files: Vec<MissingAudioRow> = rows.collect();
        files.sort_by_cached_key(|file| file.name.to_lowercase());
        self.missing_audio_dialog =
            (!files.is_empty()).then_some(MissingAudioDialog { files, message: None });
    }

    pub fn close_missing_audio_dialog(&mut self, cx: &mut Context<Self>) {
        self.missing_audio_dialog = None;
        cx.notify();
    }

    /// Let the user pick a folder that has missing files in it.
    pub fn choose_folder_of_missing_audio(&mut self, cx: &mut Context<Self>) {
        self.choose_files(
            |dialog| dialog.pick_folder(),
            |app, folder, cx| app.find_missing_audio(None, folder, cx),
            cx,
        );
    }

    /// Let the user pick the missing file `id`.
    pub fn choose_missing_audio(&mut self, id: AudioFileId, cx: &mut Context<Self>) {
        self.choose_files(
            |dialog| dialog.add_filter("Audio", AUDIO_EXTENSIONS).pick_file(),
            move |app, path, cx| {
                let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
                app.find_missing_audio(Some((id, path)), folder, cx);
            },
            cx,
        );
    }

    /// Use the file that was `picked` for one that is missing, and look for the others in `folder`.
    fn find_missing_audio(
        &mut self,
        picked: Option<(AudioFileId, PathBuf)>,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let mut missing = self.missing_audio();
        let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy();
        let not_found = format!("None of the missing files are in “{name}”.");
        let picked = picked.and_then(|(id, path)| {
            let ix = missing.iter().position(|(other, _)| *other == id)?;
            Some((id, path, missing.remove(ix).1))
        });
        if missing.is_empty() && picked.is_none() {
            return;
        }
        self.report_missing_audio(format!("Looking in “{name}”…"), cx);
        self.located_audio.search = Some(cx.spawn(async move |this, cx| {
            let find = async move {
                let mut note = None;
                let mut found = Vec::new();
                if let Some((id, path, file)) = picked {
                    let audio = load_audio_file(&path)?;
                    note = (!file.matches(&audio)).then_some(id);
                    found.push(Found { id, path, audio });
                }
                let place = Search { dirs: vec![folder], trusts_names: true };
                found.extend(search(missing, &[place]));
                Ok((found, note))
            };
            let result: Result<_, String> = cx.background_executor().spawn(find).await;
            let _ = this.update(cx, |app, cx| match result {
                Ok((found, _)) if found.is_empty() => app.report_missing_audio(not_found, cx),
                Ok((found, other_length)) => {
                    let message = format!("Found {}", count_files(found.len(), "missing file"));
                    app.locate_audio(found, cx);
                    app.tick_off_missing_audio(other_length);
                    app.report_missing_audio(message, cx);
                }
                Err(err) => app.report_missing_audio(err, cx),
            });
        }));
    }

    fn report_missing_audio(&mut self, message: String, cx: &mut Context<Self>) {
        match &mut self.missing_audio_dialog {
            Some(dialog) => dialog.message = Some(message.into()),
            None => self.status_message = Some(message),
        }
        cx.notify();
    }

    /// Show in the dialog what has been found, and close it if that is everything.
    fn tick_off_missing_audio(&mut self, other_length: Option<AudioFileId>) {
        let missing = self.project.missing_audio();
        if let Some(dialog) = &mut self.missing_audio_dialog {
            for row in &mut dialog.files {
                row.is_found = !missing.contains(&row.id);
                if other_length == Some(row.id) {
                    row.note = Some("Has another length".into());
                }
            }
            if missing.is_empty() {
                self.missing_audio_dialog = None;
            }
        }
    }

    /// Use `found` for the clips that miss their audio. Not an undo step, and undo leaves it.
    fn locate_audio(&mut self, found: Vec<Found>, cx: &mut Context<Self>) {
        if found.is_empty() {
            return;
        }
        for Found { id, path, audio } in found {
            self.project.audio_files.insert(id, AudioFile::new(path, &audio));
            self.located_audio.audio.insert(id, Arc::new(audio));
        }
        self.located_audio.changes += 1;
        self.located_audio.fill_project(&mut self.project);
        self.sync_engine(cx);
        self.schedule_all_audio_clip_renders(false);
        self.notify_all(cx);
    }

    /// An undo step leaves the files where they are now.
    pub(super) fn keep_audio_files(&self, next: &mut Project) {
        next.audio_files = self.project.audio_files.clone();
        self.located_audio.fill_project(next);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use daw_core::{BrowserConfig, ClipKind, Project, ProjectFile, TrackKind};
    use daw_engine::{load_audio_file, write_wav_f32};
    use crate::app::project_files::load_project;
    use gpui_kit::{Entity, TestAppContext};

    use crate::app::DawApp;
    use crate::app::test_support::TestPluginHost;
    use crate::app::tests::open_test_daw;

    type Daw = Entity<DawApp<TestPluginHost>>;

    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            Self(std::env::temp_dir().join(format!("daw-{test}-{}", std::process::id())))
        }

        fn wav(&self, name: &str, frames: usize) -> PathBuf {
            let path = self.0.join(name);
            let sound: Vec<f32> = (0..frames).map(|i| i as f32 / frames as f32).collect();
            write_wav_f32(&path, 48_000, &sound, &sound).unwrap();
            path
        }

        /// Move a file or folder, creating the folder it goes to.
        fn rename(&self, from: &str, to: &str) {
            let to = self.0.join(to);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::rename(self.0.join(from), to).unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn save(app: &Daw, path: &Path, cx: &mut TestAppContext) {
        app.update(cx, |a, cx| a.save_to(path.to_path_buf(), None, None, cx));
        cx.run_until_parked();
        app.update(cx, |a, _| assert!(!a.has_unsaved_changes(), "{:?}", a.status_message));
    }

    /// Save a project at `path` with a clip for each of the files.
    fn save_project(app: &Daw, path: &Path, files: &[PathBuf], cx: &mut TestAppContext) {
        app.update(cx, |a, cx| {
            a.reset_to_new_project_state(cx);
            let track = a.project.add_track(TrackKind::Audio, None);
            for (i, file) in files.iter().enumerate() {
                let audio = std::sync::Arc::new(load_audio_file(file).unwrap());
                let id = a.project.audio_files.add(file.clone(), &audio);
                let clip = daw_core::AudioClip::new(audio, "a".into(), Some(id));
                a.project.add_clip(track, "a", i as f64, 1.0, ClipKind::Audio(clip)).unwrap();
            }
        });
        save(app, path, cx);
    }

    /// Open the project, with `places` in the browser.
    fn open(app: &Daw, path: &Path, places: &[&Path], cx: &mut TestAppContext) {
        app.update(cx, |a, cx| {
            a.settings.browser = BrowserConfig {
                folders: places.iter().map(|p| p.to_path_buf()).collect(),
                ..a.settings.browser.clone()
            };
            a.show_project(load_project(path).unwrap(), Some(path.to_path_buf()), cx);
        });
        cx.run_until_parked();
    }

    /// Lengths of the audio of all clips, 0 where it is missing.
    fn lengths(project: &Project) -> Vec<usize> {
        project.audio_clips().map(|a| a.source.frame_count()).collect()
    }

    fn status(app: &Daw, cx: &mut TestAppContext) -> String {
        app.update(cx, |a, _| a.status_message.clone().unwrap_or_default())
    }

    #[gpui_kit::test]
    fn moved_files_are_found_by_name_and_length(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("find-moved");
        let song = folder.0.join("song/song.daw");
        // Two files with the same name.
        let files = [folder.wav("old/a/kick.wav", 100), folder.wav("old/b/kick.wav", 200)];
        save_project(&app, &song, &files, cx);
        folder.rename("old/a/kick.wav", "library/deep/Kick.wav");
        folder.rename("old/b/kick.wav", "library/kick.wav");
        folder.wav("library/other/kick.wav", 300);

        // The same place twice must not make two matches.
        let library = folder.0.join("library");
        open(&app, &song, &[&library, &library.join("deep")], cx);
        assert_eq!(status(&app, cx), "Found 2 moved files");
        app.update(cx, |a, _| {
            assert_eq!(lengths(&a.project), [100, 200]);
            assert!(a.has_unsaved_changes());
            assert!(!a.history.can_undo());
        });

        save(&app, &song, cx);
        open(&app, &song, &[], cx);
        app.update(cx, |a, _| {
            assert_eq!(lengths(&a.project), [100, 200]);
            assert!(!a.has_unsaved_changes());
        });
    }

    #[gpui_kit::test]
    fn files_are_never_guessed(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("find-guess");
        let song = folder.0.join("song/song.daw");
        let files = [folder.wav("old/kick.wav", 100), folder.wav("old/snare.wav", 100)];
        save_project(&app, &song, &files, cx);
        folder.rename("old", "gone");
        // Two that match, and one that does not.
        folder.wav("library/a/kick.wav", 100);
        folder.wav("library/b/kick.wav", 100);
        folder.wav("library/snare.wav", 50);

        open(&app, &song, &[&folder.0.join("library")], cx);
        assert_eq!(status(&app, cx), "2 audio files are missing");
        app.update(cx, |a, _| {
            assert_eq!(lengths(&a.project), [0, 0]);
            assert!(!a.has_unsaved_changes());
        });
    }

    #[gpui_kit::test]
    fn saving_with_missing_files_forgets_nothing(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("find-save");
        let song = folder.0.join("song/song.daw");
        let files = [folder.wav("old/kick.wav", 100), folder.wav("old/snare.wav", 200)];
        save_project(&app, &song, &files, cx);
        app.update(cx, |a, _| {
            for (_, _, clip) in a.project.audio_clips_mut() {
                clip.set_warp_enabled(true, 97.0);
            }
        });
        let markers = |project: &Project| -> Vec<_> {
            project.audio_clips().map(|a| a.warp.markers.clone()).collect()
        };
        let before = app.update(cx, |a, _| markers(&a.project));
        save(&app, &song, cx);
        folder.rename("old", "gone");

        open(&app, &song, &[], cx);
        save(&app, &folder.0.join("other/other.daw"), cx);
        folder.rename("gone", "old");
        let file = ProjectFile::load_from_path(&folder.0.join("other/other.daw")).unwrap();
        let project = file.into_project(load_audio_file).project;
        assert_eq!(lengths(&project), [100, 200]);
        assert_eq!(markers(&project), before);
    }

    #[gpui_kit::test]
    fn undo_does_not_lose_a_file_that_was_found(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("find-undo");
        let song = folder.0.join("song/song.daw");
        let files = [folder.wav("old/kick.wav", 100)];
        save_project(&app, &song, &files, cx);
        folder.rename("old", "library");
        app.update(cx, |a, cx| {
            a.settings.browser.folders = vec![folder.0.join("library")];
            a.show_project(load_project(&song).unwrap(), Some(song.clone()), cx);
            // While the search is running.
            assert_eq!(lengths(&a.project), [0]);
            let (track, clip) = {
                let track = a.project.tracks.last().unwrap();
                (track.id, track.clips[0].id)
            };
            a.project.selected_clips = [(track, clip)].into();
            a.copy_selection(cx);
            a.duplicate_selection(cx);
        });
        cx.run_until_parked();
        app.update(cx, |a, cx| {
            assert_eq!(lengths(&a.project), [100, 100]);
            a.undo(cx);
            assert_eq!(lengths(&a.project), [100]);
            a.redo(cx);
            assert_eq!(lengths(&a.project), [100, 100]);
            a.paste_selection(cx);
            assert!(lengths(&a.project).iter().all(|n| *n == 100));
            assert!(a.project.missing_audio().is_empty());
        });
    }

    #[gpui_kit::test]
    fn a_search_ends_with_its_project(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("find-gone");
        let song = folder.0.join("song/song.daw");
        let files = [folder.wav("old/kick.wav", 100)];
        save_project(&app, &song, &files, cx);
        folder.rename("old", "song/samples");
        app.update(cx, |a, cx| {
            a.show_project(load_project(&song).unwrap(), Some(song), cx);
            a.reset_to_new_project_state(cx);
        });
        cx.run_until_parked();
        assert_eq!(status(&app, cx), "Created new project");
        app.update(cx, |a, _| assert!(!a.has_unsaved_changes()));
    }

    /// Three files of a project that are gone when it is opened again.
    fn open_with_missing_files(folder: &Folder, cx: &mut TestAppContext) -> Daw {
        let (_, app) = open_test_daw(cx);
        let song = folder.0.join("song/song.daw");
        let files = [("a", 100), ("b", 200), ("c", 300)]
            .map(|(name, frames)| folder.wav(&format!("old/{name}.wav"), frames));
        save_project(&app, &song, &files, cx);
        folder.rename("old", "elsewhere/new");
        open(&app, &song, &[], cx);
        app
    }

    /// Name, whether found, and note of each row in the dialog.
    fn rows(app: &Daw, cx: &mut TestAppContext) -> Option<Vec<(String, bool, bool)>> {
        app.update(cx, |a, _| {
            let dialog = a.missing_audio_dialog.as_ref()?;
            let row = |r: &super::MissingAudioRow| (r.name.to_string(), r.is_found, r.note.is_some());
            Some(dialog.files.iter().map(row).collect())
        })
    }

    #[gpui_kit::test]
    fn one_folder_finds_all_missing_files(cx: &mut TestAppContext) {
        let folder = Folder::new("dialog-folder");
        let app = open_with_missing_files(&folder, cx);
        assert_eq!(rows(&app, cx).unwrap().len(), 3);
        app.update(cx, |a, _| {
            let row = &a.missing_audio_dialog.as_ref().unwrap().files[0];
            assert!(row.folder.starts_with('…') && row.folder.ends_with("old"), "{}", row.folder);
            assert_eq!(row.clips, 1);
        });

        // A folder without them says so, and the dialog stays.
        app.update(cx, |a, cx| a.find_missing_audio(None, folder.0.join("song"), cx));
        cx.run_until_parked();
        app.update(cx, |a, _| {
            let message = a.missing_audio_dialog.as_ref().unwrap().message.clone().unwrap();
            assert_eq!(message.to_string(), "None of the missing files are in “song”.");
        });
        app.update(cx, |a, cx| a.find_missing_audio(None, folder.0.join("elsewhere"), cx));
        cx.run_until_parked();
        assert_eq!(rows(&app, cx), None);
        app.update(cx, |a, _| {
            assert_eq!(lengths(&a.project), [100, 200, 300]);
            assert!(a.has_unsaved_changes() && !a.history.can_undo());
        });
    }

    #[gpui_kit::test]
    fn a_picked_file_may_have_another_length(cx: &mut TestAppContext) {
        let folder = Folder::new("dialog-pick");
        let app = open_with_missing_files(&folder, cx);
        folder.rename("elsewhere/new/c.wav", "gone/c.wav");
        let other = folder.wav("elsewhere/new/other.wav", 50);
        let id = app.update(cx, |a, _| a.missing_audio_dialog.as_ref().unwrap().files[0].id);
        app.update(cx, |a, cx| {
            let dir = folder.0.join("elsewhere/new");
            a.find_missing_audio(Some((id, other)), dir, cx);
        });
        cx.run_until_parked();
        // The others are looked for beside it, and `a.wav` is not taken for the one picked.
        let row = |name: &str, found, note| (name.to_string(), found, note);
        let expected = [row("a.wav", true, true), row("b.wav", true, false), row("c.wav", false, false)];
        assert_eq!(rows(&app, cx).unwrap(), expected);
        app.update(cx, |a, _| assert_eq!(lengths(&a.project), [50, 200, 0]));

        // Not Now: it stays away, and the files can still be found later.
        app.update(cx, |a, cx| a.close_missing_audio_dialog(cx));
        app.update(cx, |a, cx| a.find_missing_audio(None, folder.0.join("gone"), cx));
        cx.run_until_parked();
        assert_eq!(status(&app, cx), "Found 1 missing file");
        assert_eq!(rows(&app, cx), None);
        app.update(cx, |a, _| assert_eq!(lengths(&a.project), [50, 200, 300]));
    }

    #[gpui_kit::test]
    fn a_picked_file_that_cannot_be_read_changes_nothing(cx: &mut TestAppContext) {
        let folder = Folder::new("dialog-broken");
        let app = open_with_missing_files(&folder, cx);
        let broken = folder.0.join("elsewhere/broken.wav");
        std::fs::write(&broken, "no audio").unwrap();
        let id = app.update(cx, |a, _| a.missing_audio_dialog.as_ref().unwrap().files[0].id);
        app.update(cx, |a, cx| {
            a.find_missing_audio(Some((id, broken)), folder.0.join("elsewhere"), cx);
        });
        cx.run_until_parked();
        assert!(rows(&app, cx).unwrap().iter().all(|(_, found, _)| !found));
        app.update(cx, |a, _| assert!(!a.has_unsaved_changes()));
    }
}
