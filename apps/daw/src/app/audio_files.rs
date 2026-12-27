//! Audio files that belong to the project: recorded takes, and audio that so far exists only in
//! memory. They are in the folder of the project and move with it. All others stay where they are.
//!
//! Joining clips makes new audio without a file. It gets one when the project is saved.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use daw_core::{APP_ID, AudioFile, AudioFileId, Project, app_config_dir};
use daw_engine::write_wav_f32;

/// Folder beside the project file for audio of the project.
const MEDIA_DIR: &str = "Media";

/// All folders beside a project file that hold its audio. The last two are from older projects.
const OWN_DIRS: [&str; 3] = [MEDIA_DIR, "Recordings", "Consolidated"];

/// Where a project without a folder keeps its takes.
fn unsaved_takes_dir() -> PathBuf {
    app_config_dir()
        .unwrap_or_else(|| std::env::temp_dir().join(APP_ID))
        .join("Recordings")
}

/// Folder for new audio of the project at `project_path`.
pub(super) fn media_dir(project_path: Option<&Path>) -> PathBuf {
    project_path
        .and_then(Path::parent)
        .map_or_else(unsaved_takes_dir, |dir| dir.join(MEDIA_DIR))
}

fn is_in_project_dir(path: &Path, project_dir: &Path) -> bool {
    OWN_DIRS.iter().any(|own| path.starts_with(project_dir.join(own)))
}

/// Whether the file at `path` belongs to the project at `project_path`.
pub(super) fn is_own(path: &Path, project_path: Option<&Path>) -> bool {
    path.starts_with(unsaved_takes_dir())
        || project_path
            .and_then(Path::parent)
            .is_some_and(|dir| is_in_project_dir(path, dir))
}

/// `dir/<name>_<milliseconds>_<index>.wav`, with `name` made safe for a file name.
pub(super) fn new_wav_path(dir: &Path, name: &str, index: usize) -> PathBuf {
    let mut name: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(80)
        .collect();
    if name.is_empty() {
        name.push_str("Audio");
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    dir.join(format!("{name}_{stamp}_{index}.wav"))
}

/// `dir/name`, or with a number if that is taken.
fn free_path(dir: &Path, name: &OsStr) -> PathBuf {
    let name = Path::new(name);
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let extension = name.extension().map(|e| format!(".{}", e.to_string_lossy()));
    let extension = extension.unwrap_or_default();
    let numbered = (2..).map(|n| dir.join(format!("{stem} {n}{extension}")));
    std::iter::once(dir.join(name))
        .chain(numbered)
        .find(|path| !path.exists())
        .expect("some number is free")
}

/// Copy a file into `dir`, under a name that is free there.
pub(super) fn copy_to(from: &Path, dir: &Path) -> Result<PathBuf, String> {
    let to = free_path(dir, from.file_name().unwrap_or_default());
    let copy = || {
        fs::create_dir_all(dir)?;
        // Takes no time or space where the disk can share the contents.
        fs::copy(from, &to)?;
        match fs::OpenOptions::new().write(true).open(&to) {
            Ok(file) => file.sync_all(),
            // The copy of a file that must not be changed.
            Err(_) => Ok(()),
        }
    };
    copy().map_err(|e: std::io::Error| format!("failed to copy '{}': {e}", from.display()))?;
    Ok(to)
}

/// Make sure that all audio belonging to `project`, last saved at `old_path`, is in the folder of
/// `new_path`. Returns the files that were not there before.
pub(super) fn bring_audio(
    project: &mut Project,
    old_path: Option<&Path>,
    new_path: &Path,
) -> Result<Vec<(AudioFileId, AudioFile)>, String> {
    let absolute = |path: &Path| {
        std::path::absolute(path).map_err(|e| format!("invalid path '{}': {e}", path.display()))
    };
    let new_path = absolute(new_path)?;
    let old_path = old_path.map(absolute).transpose()?;
    let new_dir = new_path.parent().unwrap_or(Path::new(""));
    let media = media_dir(Some(&new_path));
    let is_own =
        |path: &Path| is_own(path, Some(&new_path)) || is_own(path, old_path.as_deref());

    let mut brought = Vec::new();
    // Also what only undone steps use, because the place it is in now may not last.
    for (id, file) in project.audio_files.iter() {
        if is_own(&file.path) && !is_in_project_dir(&file.path, new_dir) && file.path.exists() {
            let path = copy_to(&file.path, &media)?;
            brought.push((id, AudioFile { path, ..file.clone() }));
        }
    }
    project.audio_files.extend(brought.iter().cloned());

    let mut seen = HashSet::new();
    let mut written = Vec::new();
    for clip in project.tracks.iter().flat_map(|t| &t.clips) {
        let daw_core::ClipKind::Audio(audio) = &clip.kind else {
            continue;
        };
        if audio.is_missing() || !seen.insert(audio.file) {
            continue;
        }
        // One of our own that was deleted is written again.
        let file = project.audio_files.get(audio.file);
        if file.is_some_and(|file| !is_own(&file.path) || file.path.exists()) {
            continue;
        }
        let path = new_wav_path(&media, &clip.name, written.len());
        let source = &audio.source;
        write_wav_f32(&path, source.sample_rate, &source.left, &source.right)?;
        written.push((audio.file, AudioFile::new(path, source)));
    }
    project.audio_files.extend(written.iter().cloned());
    brought.extend(written);
    Ok(brought)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use daw_core::{
        AudioBuffer, AudioClip, ClipId, ClipKind, Project, ProjectFile, TrackId, TrackKind,
    };
    use daw_engine::{load_audio_file, write_wav_f32};
    use gpui_kit::{Entity, TestAppContext};

    use crate::app::DawApp;
    use crate::app::test_support::TestPluginHost;
    use crate::app::tests::open_test_daw;

    type Daw = Entity<DawApp<TestPluginHost>>;

    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("daw-{test}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn project(&self) -> PathBuf {
            self.0.join("song.daw")
        }

        fn wavs(&self) -> usize {
            std::fs::read_dir(self.0.join("Media")).map_or(0, |files| files.count())
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One second (two beats at 120 BPM) of a ramp between two levels, different per channel.
    fn ramp(from: f32, to: f32) -> AudioClip {
        let left: Vec<f32> = (0..48_000)
            .map(|i| from + (to - from) * i as f32 / 48_000.0)
            .collect();
        let right = left.iter().map(|s| -s * 0.5).collect();
        let buffer = Arc::new(AudioBuffer::from_stereo(48_000, left, right));
        AudioClip::new(buffer, "ramp.wav".into(), None)
    }

    fn add_audio_track(app: &Daw, clips: Vec<(f64, f64, AudioClip)>, cx: &mut TestAppContext) -> (TrackId, Vec<ClipId>) {
        app.update(cx, |a, _| {
            a.project.bpm = 120.0;
            a.project.sample_rate = 48_000;
            let track = a.project.add_track(TrackKind::Audio, None);
            let ids = clips
                .into_iter()
                .map(|(start, length, audio)| {
                    a.project
                        .add_clip(track, "Take 1/2", start, length, ClipKind::Audio(audio))
                        .unwrap()
                })
                .collect();
            (track, ids)
        })
    }

    /// Two clips joined through the app, so the step can be undone.
    fn joined(app: &Daw, cx: &mut TestAppContext) -> (TrackId, ClipId) {
        let (track, clips) = add_audio_track(
            app,
            vec![(0.0, 2.0, ramp(0.1, 0.4)), (2.0, 2.0, ramp(0.9, 0.5))],
            cx,
        );
        app.update(cx, |a, cx| {
            a.project.selected_clips = clips.iter().map(|id| (track, *id)).collect();
            a.join_selection(cx);
            let clips = &a.project.track(track).unwrap().clips;
            assert_eq!(clips.len(), 1);
            (track, clips[0].id)
        })
    }

    fn audio(project: &Project, track: TrackId, clip: ClipId) -> &AudioClip {
        match &project.clip(track, clip).unwrap().kind {
            ClipKind::Audio(audio) => audio,
            ClipKind::Midi(_) => panic!("expected audio"),
        }
    }

    fn save(app: &Daw, path: &Path, cx: &mut TestAppContext) -> bool {
        app.update(cx, |a, cx| a.save_to(path.to_path_buf(), None, None, cx));
        cx.run_until_parked();
        app.update(cx, |a, _| !a.has_unsaved_changes())
    }

    fn reopen(path: &Path) -> Project {
        let loaded = ProjectFile::load_from_path(path)
            .unwrap()
            .into_project(load_audio_file);
        assert_eq!(loaded.warnings, Vec::<String>::new());
        loaded.project
    }

    fn assert_same_sound(before: &AudioClip, after: &AudioClip) {
        assert_eq!(before.source.sample_rate, after.source.sample_rate);
        assert!(before.source.left.iter().any(|s| *s != 0.0));
        assert!(before.source.left == after.source.left, "left differs");
        assert!(before.source.right == after.source.right, "right differs");
    }

    #[gpui_kit::test]
    fn joined_audio_survives_saving_and_reopening(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("join-save");
        let (track, clip) = joined(&app, cx);

        assert!(save(&app, &folder.project(), cx));

        let project = reopen(&folder.project());
        app.update(cx, |a, _| {
            assert_same_sound(audio(&a.project, track, clip), audio(&project, track, clip));
        });
    }

    #[gpui_kit::test]
    fn split_loops_survive_saving_and_reopening(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("split-save");
        let (track, clips) = add_audio_track(&app, vec![(0.0, 6.0, ramp(0.1, 0.8))], cx);
        let right = app.update(cx, |a, _| {
            let clip = a.project.track_mut(track).unwrap().clips.first_mut().unwrap();
            clip.loop_length_beats = 2.0;
            // Neither half fits in one pass of the loop.
            a.project.split_clip(track, clips[0], 3.0).unwrap().1
        });

        assert!(save(&app, &folder.project(), cx));

        let project = reopen(&folder.project());
        app.update(cx, |a, _| {
            for clip in [clips[0], right] {
                assert_same_sound(audio(&a.project, track, clip), audio(&project, track, clip));
            }
        });
    }

    #[gpui_kit::test]
    fn the_same_audio_is_written_once(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("join-once");
        let (track, clip) = joined(&app, cx);
        // Two clips sharing the joined audio.
        app.update(cx, |a, _| {
            let shared = audio(&a.project, track, clip).clone();
            a.project
                .add_clip(track, "Copy", 8.0, 4.0, ClipKind::Audio(shared))
                .unwrap();
        });
        assert!(save(&app, &folder.project(), cx));
        assert_eq!(folder.wavs(), 1);

        // The two clips that were joined have no file yet. The joined one keeps its own.
        app.update(cx, |a, cx| a.undo(cx));
        assert!(save(&app, &folder.project(), cx));
        assert_eq!(folder.wavs(), 3);
        app.update(cx, |a, cx| {
            a.redo(cx);
            assert!(!audio(&a.project, track, clip).is_missing());
        });
        assert!(save(&app, &folder.project(), cx));
        assert_eq!(folder.wavs(), 3);

        // A file deleted in the meantime is written again.
        std::fs::remove_dir_all(folder.0.join("Media")).unwrap();
        app.update(cx, |a, cx| {
            a.undo(cx);
            a.redo(cx);
        });
        assert!(save(&app, &folder.project(), cx));
        reopen(&folder.project());
    }

    #[gpui_kit::test]
    fn a_project_is_not_saved_without_its_audio(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("join-fail");
        assert!(save(&app, &folder.project(), cx));
        let before = std::fs::read(folder.project()).unwrap();
        let (track, clip) = joined(&app, cx);
        // A file where the folder should go makes writing fail, whoever runs the test.
        std::fs::write(folder.0.join("Media"), "").unwrap();

        assert!(!save(&app, &folder.project(), cx));

        assert_eq!(std::fs::read(folder.project()).unwrap(), before);
        app.update(cx, |a, _| {
            assert!(a.has_unsaved_changes());
            assert_eq!(a.project.audio_files.iter().count(), 0);
            assert!(!audio(&a.project, track, clip).is_missing());
            let status = a.status_message.clone().unwrap();
            assert!(status.starts_with("Save failed"), "{status}");
        });
    }

    fn write_wav(path: &Path, frames: usize, level: f32) {
        write_wav_f32(path, 48_000, &vec![level; frames], &vec![level; frames]).unwrap();
    }

    /// Clips playing the files at `paths`.
    fn add_files(app: &Daw, paths: &[PathBuf], cx: &mut TestAppContext) -> TrackId {
        let clips = paths.iter().enumerate().map(|(i, path)| {
            let sound = Arc::new(load_audio_file(path).unwrap());
            let id = app.update(cx, |a, _| a.project.audio_files.add(path.clone(), &sound));
            (i as f64, 1.0, AudioClip::new(sound, "a.wav".into(), Some(id)))
        });
        let clips = clips.collect();
        add_audio_track(app, clips, cx).0
    }

    fn paths(app: &Daw, track: TrackId, cx: &mut TestAppContext) -> Vec<PathBuf> {
        app.update(cx, |a, _| {
            let clips = &a.project.track(track).unwrap().clips;
            let ids = clips.iter().map(|clip| audio(&a.project, track, clip.id).file);
            ids.map(|id| a.project.audio_files.get(id).unwrap().path.clone()).collect()
        })
    }

    #[gpui_kit::test]
    fn saving_elsewhere_takes_the_projects_own_audio_along(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("save-as");
        let (first, second) = (folder.0.join("A/A.daw"), folder.0.join("B/B.daw"));
        // Two files with the same name, from an older project, and one that is not the project's.
        let files = [
            folder.0.join("A/Recordings/take.wav"),
            folder.0.join("A/Consolidated/take.wav"),
            folder.0.join("samples/take.wav"),
        ];
        for (i, path) in files.iter().enumerate() {
            write_wav(path, 100 + i, 0.1);
        }
        app.update(cx, |a, _| a.project_path = Some(first.clone()));
        let track = add_files(&app, &files, cx);

        assert!(save(&app, &first, cx));
        assert_eq!(paths(&app, track, cx), files, "nothing to move");

        assert!(save(&app, &second, cx));
        let mut now = paths(&app, track, cx);
        assert_eq!(now.pop().unwrap(), files[2]);
        now.sort();
        let media = folder.0.join("B/Media");
        assert_eq!(now, [media.join("take 2.wav"), media.join("take.wav")]);
        assert!(files.iter().all(|path| path.exists()), "still part of the first project");

        // The new one stands on its own.
        std::fs::remove_dir_all(folder.0.join("A")).unwrap();
        std::fs::rename(folder.0.join("B"), folder.0.join("Moved")).unwrap();
        let moved = reopen(&folder.0.join("Moved/B.daw"));
        let lengths: Vec<_> = moved.audio_clips().map(|a| a.source.frame_count()).collect();
        assert_eq!(lengths, [100, 101, 102]);
    }

    #[gpui_kit::test]
    fn takes_of_a_new_project_move_into_its_folder(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("first-save");
        let name = format!("test_take_{}", std::process::id());
        let [take, other] =
            ["", "_other"].map(|s| super::unsaved_takes_dir().join(format!("{name}{s}.wav")));
        write_wav(&take, 100, 0.1);
        write_wav(&other, 100, 0.1);
        let track = add_files(&app, &[take.clone(), other.clone()], cx);
        app.update(cx, |a, _| {
            a.unsaved_takes.insert(take.clone());
        });

        assert!(save(&app, &folder.project(), cx));
        for path in paths(&app, track, cx) {
            assert!(path.starts_with(folder.0.join("Media")) && path.exists());
        }
        assert!(!take.exists());
        assert!(other.exists(), "another project may use it");
        std::fs::remove_file(other).unwrap();
        reopen(&folder.project());
    }

    #[gpui_kit::test]
    fn audio_pasted_into_another_project_keeps_its_file(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let folder = Folder::new("paste");
        let sample = folder.0.join("samples/a.wav");
        write_wav(&sample, 48_000, 0.1);
        let track = add_files(&app, std::slice::from_ref(&sample), cx);
        app.update(cx, |a, cx| {
            let clip = a.project.track(track).unwrap().clips[0].id;
            a.project.selected_clips = [(track, clip)].into();
            a.copy_selection(cx);
            a.reset_to_new_project_state(cx);
            a.project.selected_track = a.project.add_track(TrackKind::Audio, None);
            a.paste_selection(cx);
        });
        let track = app.update(cx, |a, _| a.project.selected_track);
        assert_eq!(paths(&app, track, cx), [sample]);
        assert!(save(&app, &folder.project(), cx));
        assert_eq!(folder.wavs(), 0);
    }
}
