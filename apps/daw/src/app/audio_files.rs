//! Audio files the DAW itself creates: recorded takes, and audio that so far exists only in memory.
//!
//! Joining clips or slicing a looped one makes new audio without a file. It gets one when the
//! project is saved, because the project file only refers to audio by path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use daw_core::PluginHost;
use daw_engine::write_wav_f32;

use super::DawApp;

/// Folder beside the project file for audio written when saving.
const CONSOLIDATED_DIR: &str = "Consolidated";

/// Files written for audio that had none, by `AudioBuffer::id`. Undo steps and copied clips keep
/// referring to audio without its path, so saving them again finds the file here.
#[derive(Default)]
pub(super) struct WrittenAudio(HashMap<u64, PathBuf>);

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

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    /// Give every clip whose audio is only in memory a file next to `project_path`.
    ///
    /// Must succeed before the project file is written, or that audio would be lost.
    pub(super) fn write_unsaved_audio(&mut self, project_path: &Path) -> Result<(), String> {
        let project_path = std::path::absolute(project_path)
            .map_err(|e| format!("invalid path '{}': {e}", project_path.display()))?;
        let dir = project_path.with_file_name(CONSOLIDATED_DIR);
        let mut index = 0;
        for clip in self.project.tracks.iter_mut().flat_map(|t| &mut t.clips) {
            let daw_core::ClipKind::Audio(audio) = &mut clip.kind else {
                continue;
            };
            // Empty audio is a file that was missing when the project was opened.
            if audio.source_path.is_some() || audio.source.frame_count() == 0 {
                continue;
            }
            let source = &audio.source;
            let written = self.written_audio.0.get(&source.id);
            let path = match written.filter(|path| path.exists()) {
                Some(path) => path.clone(),
                None => {
                    let path = new_wav_path(&dir, &clip.name, index);
                    index += 1;
                    write_wav_f32(&path, source.sample_rate, &source.left, &source.right)?;
                    self.written_audio.0.insert(source.id, path.clone());
                    path
                }
            };
            audio.source_path = Some(path);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use daw_core::{AudioBuffer, AudioClip, ClipId, ClipKind, Project, ProjectFile, TrackId, TrackKind};
    use daw_engine::load_audio_file;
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
            std::fs::read_dir(self.0.join("Consolidated")).map_or(0, |files| files.count())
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
            a.selected_clips = clips.iter().map(|id| (track, *id)).collect();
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
        app.update(cx, |a, cx| a.write_project_to_path(path.to_path_buf(), cx))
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

        // Undoing and redoing the join brings back a clip that never knew its file. The two
        // original clips had none either.
        app.update(cx, |a, cx| a.undo(cx));
        assert!(save(&app, &folder.project(), cx));
        assert_eq!(folder.wavs(), 3);
        app.update(cx, |a, cx| {
            a.redo(cx);
            assert_eq!(audio(&a.project, track, clip).source_path, None);
        });
        assert!(save(&app, &folder.project(), cx));
        assert_eq!(folder.wavs(), 3);

        // A file deleted in the meantime is written again.
        std::fs::remove_dir_all(folder.0.join("Consolidated")).unwrap();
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
        std::fs::write(folder.0.join("Consolidated"), "").unwrap();

        assert!(!save(&app, &folder.project(), cx));

        assert_eq!(std::fs::read(folder.project()).unwrap(), before);
        app.update(cx, |a, _| {
            assert!(a.has_unsaved_changes());
            assert_eq!(audio(&a.project, track, clip).source_path, None);
            let status = a.status_message.clone().unwrap();
            assert!(status.starts_with("Save failed"), "{status}");
        });
    }
}
