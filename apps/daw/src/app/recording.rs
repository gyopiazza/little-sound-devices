//! Recording audio and MIDI takes from armed tracks.

use std::sync::Arc;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use daw_core::{
    AudioClip, AudioInputSource, AudioOutputDest, ClipId, ClipKind, DawHost, Edit,
    EngineCommand, FocusTarget, MIN_LENGTH_BEATS, MidiClip, MidiEventKind, MidiNote, MonitorMode,
    Project, TrackId, TrackKind, samples_to_beats,
};
use daw_engine::{RecordedTake, TakeProgress};
use gpui_kit::*;

use super::audio_files;
use super::DawApp;

/// An audio take that the engine is writing to disk.
pub struct ActiveAudioRecording {
    pub track_id: TrackId,
    pub start_beat: f64,
    pub sample_rate: u32,
    /// Peak buckets (every `PEAK_BLOCK_SIZE` frames) for the waveform shown while recording.
    pub peaks: Vec<(f32, f32)>,
    progress: TakeProgress,
}

/// Live in-progress MIDI recording buffer for one armed MIDI track.
pub struct ActiveMidiRecording {
    pub track_id: TrackId,
    pub start_beat: f64,
    pub completed_notes: Vec<MidiNote>,
    /// Currently held notes: `(pitch, velocity, start_beat_rel)`.
    pub open_notes: Vec<(u8, u8, f64)>,
}

impl ActiveMidiRecording {
    pub fn new(track_id: TrackId, start_beat: f64) -> Self {
        Self {
            track_id,
            start_beat,
            completed_notes: Vec::new(),
            open_notes: Vec::new(),
        }
    }

    pub fn push_event(&mut self, event: MidiEventKind, rel_beat: f64) {
        let rel = rel_beat.max(0.0);
        match event {
            MidiEventKind::NoteOn { note, velocity, .. } if velocity > 0 => {
                // Close any already-open note of the same pitch first.
                if let Some(pos) = self.open_notes.iter().position(|&(p, _, _)| p == note) {
                    let (pitch, vel, start_b) = self.open_notes.remove(pos);
                    self.completed_notes.push(MidiNote {
                        pitch,
                        velocity: vel,
                        start_beat: start_b,
                        duration_beats: (rel - start_b).max(1.0 / 32.0),
                        probability: 1.0,
                    });
                }
                self.open_notes.push((note, velocity, rel));
            }
            MidiEventKind::NoteOff { note, .. }
            | MidiEventKind::NoteOn {
                note, velocity: 0, ..
            } => {
                if let Some(pos) = self.open_notes.iter().position(|&(p, _, _)| p == note) {
                    let (pitch, vel, start_b) = self.open_notes.remove(pos);
                    self.completed_notes.push(MidiNote {
                        pitch,
                        velocity: vel,
                        start_beat: start_b,
                        duration_beats: (rel - start_b).max(1.0 / 32.0),
                        probability: 1.0,
                    });
                }
            }
            _ => {}
        }
    }

    /// Close all still-held notes at `end_rel_beat` and return sorted notes.
    pub fn finalize_notes(mut self, end_rel_beat: f64) -> Vec<MidiNote> {
        let end = end_rel_beat.max(0.0);
        for (pitch, vel, start_b) in self.open_notes.drain(..) {
            self.completed_notes.push(MidiNote {
                pitch,
                velocity: vel,
                start_beat: start_b,
                duration_beats: (end - start_b).max(1.0 / 32.0),
                probability: 1.0,
            });
        }
        self.completed_notes.sort_by(|a, b| {
            a.start_beat
                .total_cmp(&b.start_beat)
                .then(a.pitch.cmp(&b.pitch))
        });
        self.completed_notes
    }
}

/// Per-track live recording take.
pub enum ActiveTrackRecording {
    Audio(ActiveAudioRecording),
    Midi(ActiveMidiRecording),
}

impl ActiveTrackRecording {
    #[inline]
    pub fn start_beat(&self) -> f64 {
        match self {
            Self::Audio(r) => r.start_beat,
            Self::Midi(r) => r.start_beat,
        }
    }
}

/// Active Arrangement recording session (supports simultaneous multi-track Audio + MIDI
/// recording, punch-in/punch-out, and single-step Undo/Redo).
pub struct RecordingSession {
    pub before_project: Project,
    pub tracks: HashMap<TrackId, ActiveTrackRecording>,
    pub committed_any: bool,
    /// How many takes have been started, or could have been.
    pub take_counter: usize,
}

impl<H: DawHost> DawApp<H> {
    #[inline]
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    #[inline]
    pub fn has_any_monitoring_track(&self) -> bool {
        self.project.tracks.iter().any(|t| {
            t.routing.has_input(t.kind)
                && match t.routing.monitor {
                    MonitorMode::In => true,
                    MonitorMode::Auto => t.armed,
                    MonitorMode::Off => false,
                }
        })
    }

    pub(super) fn recording_wav_path(&self, track_name: &str, take_index: usize) -> PathBuf {
        let dir = audio_files::media_dir(self.project_path.as_deref());
        audio_files::new_wav_path(&dir, track_name, take_index)
    }

    /// Start recording `track_id` if it is armed and has an input. `take_index` sets the files of
    /// takes apart that start together.
    pub(super) fn start_track_take(
        &self,
        track_id: TrackId,
        start_beat: f64,
        take_index: usize,
    ) -> Option<ActiveTrackRecording> {
        let track = self.project.track(track_id).filter(|t| t.armed)?;
        match track.kind {
            TrackKind::Audio => {
                let receives_track_audio_out = self.project.tracks.iter().any(|t| {
                    t.id != track.id && t.routing.audio_out == AudioOutputDest::Track(track.id)
                });
                if track.routing.audio_in == AudioInputSource::NoInput && !receives_track_audio_out
                {
                    return None;
                }
                let engine = self.engine.as_ref()?;
                let path = self.recording_wav_path(&track.name, take_index);
                Some(ActiveTrackRecording::Audio(ActiveAudioRecording {
                    track_id,
                    start_beat,
                    sample_rate: engine.sample_rate(),
                    peaks: Vec::with_capacity(1024),
                    progress: engine.start_take(track_id, path),
                }))
            }
            TrackKind::Midi => Some(ActiveTrackRecording::Midi(ActiveMidiRecording::new(
                track_id, start_beat,
            ))),
            TrackKind::Return | TrackKind::Master => None,
        }
    }

    /// Toggle Ableton-style Arrangement Record (`F9` or transport Record button).
    ///
    /// - If stopped: starts playback and records on all armed Audio/MIDI tracks.
    /// - If already playing: punches in recording at the current playhead position.
    /// - If currently recording: punches out (commits clips and keeps playback running).
    pub fn toggle_record(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.stop_recording(cx);
            return;
        }

        let now = Instant::now();
        if let Some(ref mut eng) = self.engine {
            eng.clear_recorded_buffers();
            let snap = eng.transport();
            self.transport.sample_position = snap.sample_position;
            self.transport.sample_rate = snap.sample_rate;
        }

        let sr = self.transport.sample_rate.max(1);
        let bpm = self.project.bpm.max(1.0);
        let start_sample = self.transport.sample_position;
        let start_beat = samples_to_beats(start_sample, sr as f64, bpm);

        let track_ids = self.project.tracks.iter().map(|t| t.id).enumerate();
        let tracks: HashMap<_, _> = track_ids
            .filter_map(|(i, id)| Some((id, self.start_track_take(id, start_beat, i)?)))
            .collect();

        self.recording = Some(RecordingSession {
            before_project: self.project.clone(),
            take_counter: self.project.tracks.len(),
            tracks,
            committed_any: false,
        });
        self.transport.is_recording = true;

        if !self.transport.is_playing {
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetRecording(true));
            }
            self.start_engine_playback();
            self.playhead_clock.snap_to(start_sample, now);
            self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
        } else if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetRecording(true));
        }

        self.status_message = Some("Recording…".to_string());
        self.wake_overlay();
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Bring what is shown of the takes up to date, and collect recorded MIDI events.
    pub fn drain_recording_buffers(&mut self) {
        let Some(ref mut session) = self.recording else {
            return;
        };
        let Some(ref mut eng) = self.engine else {
            return;
        };
        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);

        for take in session.tracks.values_mut() {
            if let ActiveTrackRecording::Audio(rec) = take
                && let Some(start) = rec.progress.update(&mut rec.peaks)
            {
                rec.start_beat = samples_to_beats(start, sr, bpm);
            }
        }

        eng.drain_recorded_midi(|ev| {
            if let Some(ActiveTrackRecording::Midi(rec)) = session.tracks.get_mut(&ev.track_id) {
                let ev_beat = samples_to_beats(ev.sample_position, sr, bpm);
                let rel_beat = (ev_beat - rec.start_beat).max(0.0);
                rec.push_event(ev.event, rel_beat);
            }
        });
    }

    /// Turn finished takes into clips. Returns those clips with their start beats.
    pub(super) fn commit_takes(
        &mut self,
        takes: Vec<ActiveTrackRecording>,
        end_beat: f64,
    ) -> Vec<(TrackId, ClipId, f64)> {
        let audio_tracks: Vec<TrackId> = takes
            .iter()
            .filter_map(|take| match take {
                ActiveTrackRecording::Audio(rec) => Some(rec.track_id),
                ActiveTrackRecording::Midi(_) => None,
            })
            .collect();
        let mut finished = match &self.engine {
            Some(engine) if !audio_tracks.is_empty() => engine.finish_takes(audio_tracks),
            _ => Vec::new(),
        };
        takes
            .into_iter()
            .filter_map(|take| match take {
                ActiveTrackRecording::Audio(rec) => {
                    let ix = finished.iter().position(|take| take.track_id == rec.track_id)?;
                    self.commit_audio_take(finished.swap_remove(ix))
                }
                ActiveTrackRecording::Midi(rec) => self.commit_midi_take(rec, end_beat),
            })
            .collect()
    }

    fn commit_audio_take(&mut self, take: RecordedTake) -> Option<(TrackId, ClipId, f64)> {
        let bpm = self.project.bpm.max(1.0);
        let track_name = self.project.track(take.track_id)?.name.clone();
        // Without a file, the audio gets one when the project is saved.
        let path = take.file.map_err(|err| self.recording_issue = Some(err)).ok();
        let file_name = path
            .as_ref()
            .and_then(|p| p.file_name()?.to_str().map(str::to_string))
            .unwrap_or_else(|| format!("{track_name} Rec"));
        let file = path.map(|path| {
            if self.project_path.is_none() {
                self.unsaved_takes.insert(path.clone());
            }
            self.project.audio_files.add(path, &take.audio)
        });
        let start_beat = samples_to_beats(take.start_sample, take.audio.sample_rate as f64, bpm);
        let length_beats = (take.audio.duration_secs() * bpm / 60.0).max(0.05);
        let clip_id = self.project.commit_recorded_clip(
            take.track_id,
            format!("{track_name} Rec"),
            start_beat,
            length_beats,
            ClipKind::Audio(AudioClip::new(Arc::new(take.audio), file_name, file)),
        )?;
        Some((take.track_id, clip_id, start_beat))
    }

    fn commit_midi_take(
        &mut self,
        rec: ActiveMidiRecording,
        end_beat: f64,
    ) -> Option<(TrackId, ClipId, f64)> {
        let track_id = rec.track_id;
        let start_beat = rec.start_beat;
        let length_beats = (end_beat - start_beat).max(0.0);
        if length_beats < 0.05
            && rec.completed_notes.is_empty()
            && rec.open_notes.is_empty()
        {
            return None;
        }
        let clip_len = length_beats.max(MIN_LENGTH_BEATS);
        let notes = rec.finalize_notes(clip_len);
        let track_name = self
            .project
            .track(track_id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "MIDI".to_string());
        let clip_id = self.project.commit_recorded_clip(
            track_id,
            format!("{track_name} Rec"),
            start_beat,
            clip_len,
            ClipKind::Midi(MidiClip::new(notes)),
        )?;
        Some((track_id, clip_id, start_beat))
    }

    /// Stop global recording, commit all in-progress takes to the project with Undo support,
    /// and sync the updated project to the audio engine. Does not stop playback.
    pub fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_none() {
            return;
        }
        self.transport.is_recording = false;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetRecording(false));
        }
        self.drain_recording_buffers();

        let Some(mut session) = self.recording.take() else {
            return;
        };

        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);
        let end_beat = samples_to_beats(self.transport.sample_position, sr, bpm)
            .max(self.current_playhead_beat());

        let takes: Vec<ActiveTrackRecording> = session.tracks.drain().map(|(_, t)| t).collect();
        let committed = self.commit_takes(takes, end_beat);
        let last_committed = committed.last().copied();
        let committed_count = committed.len();
        session.committed_any |= committed_count > 0;

        if session.committed_any {
            if let Some((tid, cid, start_beat)) = last_committed {
                self.project.selected_clips.clear();
                self.project.selected_clips.insert((tid, cid));
                self.project.selected_track = tid;
                self.project.selected_clip = Some((tid, cid));
                let focus_after = FocusTarget::Clip {
                    track_id: tid,
                    clip_id: cid,
                    start_beat,
                };
                self.record_background_undo(Edit::new(
                    "Record",
                    session.before_project,
                    FocusTarget::Track { track_id: tid },
                )
                .then_focus(focus_after));
            } else {
                self.record_background_undo(Edit::new("Record", session.before_project, FocusTarget::Global));
            }
            if let Some(ref mut eng) = self.engine {
                eng.sync_project(&self.project);
            }
            self.status_message = Some(match self.recording_issue.take() {
                Some(err) => format!("Recorded, but not to disk. Save the project to keep it: {err}"),
                None if committed_count == 1 => "Recorded 1 clip".to_string(),
                None => format!("Recorded {committed_count} clips"),
            });
        } else {
            self.status_message = None;
        }
        self.wake_overlay();
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_transport(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use daw_core::{
        AudioBuffer, AudioClip, AudioInputSource, AudioOutputDest, ClipKind, TrackId, TrackKind,
    };
    use daw_engine::{AudioEngine, load_audio_file};
    use gpui_kit::{Context, TestAppContext};

    use crate::app::DawApp;
    use crate::app::test_support::TestPluginHost;
    use crate::app::tests::open_test_daw;

    /// Starts recording what one track plays on two others. Returns their ids.
    fn record(app: &mut DawApp<TestPluginHost>, cx: &mut Context<DawApp<TestPluginHost>>) -> [TrackId; 2] {
        let project = &mut app.project;
        project.bpm = 120.0;
        project.sample_rate = 48_000;
        let source = project.add_track(TrackKind::Audio, None);
        let takes = [(); 2].map(|_| project.add_track(TrackKind::Audio, None));
        let sound: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.03).sin() * 0.5).collect();
        let sound = Arc::new(AudioBuffer::from_stereo(48_000, sound.clone(), sound));
        let clip = ClipKind::Audio(AudioClip::new(sound, "a.wav".into(), None));
        project.add_clip(source, "Sound", 0.0, 4.0, clip).unwrap();
        project.track_mut(source).unwrap().routing.audio_out = AudioOutputDest::Track(takes[0]);
        for take in takes {
            let track = project.track_mut(take).unwrap();
            track.armed = true;
            track.routing.audio_in = AudioInputSource::Track(source);
        }
        app.engine = Some(AudioEngine::start_offline(48_000, 512));
        app.sync_engine();
        app.toggle_record(cx);
        takes
    }

    fn play(app: &mut DawApp<TestPluginHost>, blocks: usize) {
        let mut out = vec![0.0; 1024];
        for _ in 0..blocks {
            app.engine.as_mut().unwrap().process_offline(&mut out, 2);
        }
        app.transport = app.engine.as_mut().unwrap().transport();
    }

    #[gpui_kit::test]
    fn takes_are_in_files_beside_the_project(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let dir = std::env::temp_dir().join(format!("daw-record-{}", std::process::id()));
        app.update(cx, |app, cx| {
            app.project_path = Some(dir.join("song.daw"));
            let tracks = record(app, cx);
            play(app, 40);
            // One stops early, while the other goes on.
            app.toggle_armed(tracks[0], true, cx);
            play(app, 40);
            app.stop_recording(cx);

            let mut clips = tracks.map(|id| app.project.track(id).unwrap().clips.clone());
            for (clips, blocks) in clips.iter_mut().zip([40, 80]) {
                assert_eq!(clips.len(), 1);
                let ClipKind::Audio(audio) = &clips[0].kind else { panic!("expected audio") };
                assert_eq!(audio.source.frame_count(), blocks * 512);
                assert_eq!(clips[0].start_beat, 0.0);
                assert!(audio.source.left.iter().any(|s| *s != 0.0));
                let path = &app.project.audio_files.get(audio.file).unwrap().path;
                assert!(path.starts_with(dir.join("Media")));
                assert!(load_audio_file(path).unwrap().left[..] == audio.source.left[..]);
            }
        });
        std::fs::remove_dir_all(dir).unwrap();
    }
}
