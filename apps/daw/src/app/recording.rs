//! Recording audio and MIDI takes from armed tracks.

use std::sync::Arc;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use daw_core::{
    APP_ID, AudioBuffer, AudioClip, AudioInputSource, AudioOutputDest, ClipId, ClipKind, DawHost,
    Edit, EngineCommand, FocusTarget, MIN_LENGTH_BEATS, MidiClip, MidiEventKind, MidiNote,
    MonitorMode, PEAK_BLOCK_SIZE, Project, TrackId, TrackKind, app_config_dir, samples_to_beats,
};
use daw_engine::write_wav_f32;
use gpui_kit::*;

use super::audio_files;
use super::DawApp;

/// Live in-progress audio recording buffer for one armed Audio track.
pub struct ActiveAudioRecording {
    pub track_id: TrackId,
    pub start_sample: u64,
    pub start_beat: f64,
    pub sample_rate: u32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    /// Live peak buckets (every `PEAK_BLOCK_SIZE` frames) for real-time Arrangement waveform preview.
    pub peaks: Vec<(f32, f32)>,
    pending_min: f32,
    pending_max: f32,
    pending_count: usize,
}

impl ActiveAudioRecording {
    pub fn new(track_id: TrackId, start_sample: u64, start_beat: f64, sample_rate: u32) -> Self {
        Self {
            track_id,
            start_sample,
            start_beat,
            sample_rate: sample_rate.max(1),
            left: Vec::with_capacity(sample_rate as usize * 4),
            right: Vec::with_capacity(sample_rate as usize * 4),
            peaks: Vec::with_capacity(1024),
            pending_min: 0.0,
            pending_max: 0.0,
            pending_count: 0,
        }
    }

    pub fn push_samples(&mut self, left: &[f32], right: &[f32]) {
        let n = left.len().min(right.len());
        self.left.extend_from_slice(&left[..n]);
        self.right.extend_from_slice(&right[..n]);
        for i in 0..n {
            let s = 0.5 * (left[i] + right[i]);
            if self.pending_count == 0 {
                self.pending_min = s.min(0.0);
                self.pending_max = s.max(0.0);
            } else {
                if s < self.pending_min {
                    self.pending_min = s;
                }
                if s > self.pending_max {
                    self.pending_max = s;
                }
            }
            self.pending_count += 1;
            if self.pending_count >= PEAK_BLOCK_SIZE {
                self.peaks.push((self.pending_min, self.pending_max));
                self.pending_count = 0;
            }
        }
    }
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
        let base_dir = self
            .project_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("Recordings")))
            .or_else(|| app_config_dir().map(|d| d.join("Recordings")))
            .unwrap_or_else(|| std::env::temp_dir().join(APP_ID).join("Recordings"));
        audio_files::new_wav_path(&base_dir, track_name, take_index)
    }

    pub(super) fn start_track_take(
        project: &Project,
        track: &daw_core::Track,
        start_sample: u64,
        start_beat: f64,
        sample_rate: u32,
    ) -> Option<ActiveTrackRecording> {
        if !track.armed {
            return None;
        }
        match track.kind {
            TrackKind::Audio => {
                let receives_track_audio_out = project.tracks.iter().any(|t| {
                    t.id != track.id && t.routing.audio_out == AudioOutputDest::Track(track.id)
                });
                if track.routing.audio_in == AudioInputSource::NoInput && !receives_track_audio_out
                {
                    None
                } else {
                    Some(ActiveTrackRecording::Audio(ActiveAudioRecording::new(
                        track.id,
                        start_sample,
                        start_beat,
                        sample_rate,
                    )))
                }
            }
            TrackKind::Midi => Some(ActiveTrackRecording::Midi(ActiveMidiRecording::new(
                track.id, start_beat,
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

        let mut tracks = HashMap::new();
        for track in &self.project.tracks {
            if let Some(take) =
                Self::start_track_take(&self.project, track, start_sample, start_beat, sr)
            {
                tracks.insert(track.id, take);
            }
        }

        self.recording = Some(RecordingSession {
            before_project: self.project.clone(),
            tracks,
            committed_any: false,
            take_counter: 0,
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

        self.status_message = Some("Recording...".to_string());
        self.wake_overlay();
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Drain lock-free recorded audio chunks and MIDI events from the RT thread into the active session.
    pub fn drain_recording_buffers(&mut self) {
        let Some(ref mut session) = self.recording else {
            return;
        };
        let Some(ref mut eng) = self.engine else {
            return;
        };
        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);

        eng.drain_recorded_audio(|chunk| {
            if let Some(ActiveTrackRecording::Audio(rec)) = session.tracks.get_mut(&chunk.track_id)
            {
                let n = (chunk.frames as usize).min(chunk.left.len());
                if n == 0 {
                    return;
                }
                if rec.left.is_empty() {
                    rec.start_sample = chunk.start_sample;
                    rec.start_beat = samples_to_beats(chunk.start_sample, sr, bpm);
                }
                rec.push_samples(&chunk.left[..n], &chunk.right[..n]);
            }
        });

        eng.drain_recorded_midi(|ev| {
            if let Some(ActiveTrackRecording::Midi(rec)) = session.tracks.get_mut(&ev.track_id) {
                let ev_beat = samples_to_beats(ev.sample_position, sr, bpm);
                let rel_beat = (ev_beat - rec.start_beat).max(0.0);
                rec.push_event(ev.event, rel_beat);
            }
        });
    }

    pub(super) fn commit_track_take(
        &mut self,
        take: ActiveTrackRecording,
        end_beat: f64,
        take_index: usize,
    ) -> Option<(TrackId, ClipId, f64)> {
        let bpm = self.project.bpm.max(1.0);
        match take {
            ActiveTrackRecording::Audio(rec) => {
                if rec.left.is_empty() {
                    return None;
                }
                let track_name = self
                    .project
                    .track(rec.track_id)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| "Audio".to_string());
                let wav_path = self.recording_wav_path(&track_name, take_index);
                let saved_path =
                    match write_wav_f32(&wav_path, rec.sample_rate, &rec.left, &rec.right) {
                        Ok(()) => Some(wav_path),
                        Err(err) => {
                            eprintln!("[daw] warning: failed to save recorded wav: {err}");
                            None
                        }
                    };
                let duration_secs = rec.left.len() as f64 / rec.sample_rate.max(1) as f64;
                let length_beats = (duration_secs * bpm / 60.0).max(0.05);
                let file_name = saved_path
                    .as_ref()
                    .and_then(|p| p.file_name().and_then(|s| s.to_str()))
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{track_name} Rec"));
                let buffer = Arc::new(AudioBuffer::from_stereo(
                    rec.sample_rate,
                    rec.left,
                    rec.right,
                ));
                let clip_name = format!("{track_name} Rec");
                let clip_id = self.project.commit_recorded_clip(
                    rec.track_id,
                    clip_name,
                    rec.start_beat,
                    length_beats,
                    ClipKind::Audio(AudioClip::new(buffer, file_name, saved_path)),
                )?;
                Some((rec.track_id, clip_id, rec.start_beat))
            }
            ActiveTrackRecording::Midi(rec) => {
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
        }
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

        let mut last_committed: Option<(TrackId, ClipId, f64)> = None;
        let mut committed_count = 0usize;
        let takes: Vec<ActiveTrackRecording> = session.tracks.drain().map(|(_, t)| t).collect();
        for take in takes {
            session.take_counter += 1;
            let idx = session.take_counter;
            if let Some(info) = self.commit_track_take(take, end_beat, idx) {
                last_committed = Some(info);
                committed_count += 1;
                session.committed_any = true;
            }
        }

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
            self.status_message = Some(if committed_count == 1 {
                "Recorded 1 clip".to_string()
            } else {
                format!("Recorded {committed_count} clips")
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
