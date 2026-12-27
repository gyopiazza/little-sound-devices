//! Versioned `.daw` project file format (JSON) for saving and loading projects,
//! including tracks, clips, MIDI notes, audio file references, mixer state, and
//! base64-encoded third-party plugin state blobs.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use crate::audio::AudioBuffer;
use crate::automation::AutomationLane;
use crate::model::{
    AudioClip, Clip, ClipId, ClipKind, DeviceId, DeviceSlot, MidiClip, Project, SendLevel, Track,
    TrackColor, TrackId, TrackKind, TrackRouting,
};
use crate::plugin::{PluginDescriptor, PluginFormat};
use crate::warp::{
    WarpSettings, default_clip_gain, sanitize_clip_gain, sanitize_transpose_semitones,
};

/// Current `.daw` project file schema version.
pub const PROJECT_FORMAT_VERSION: u32 = 1;

/// File extension used for DAW projects.
pub const PROJECT_FILE_EXTENSION: &str = "daw";

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

fn default_loop_length_beats() -> f64 {
    Project::DEFAULT_LOOP_LENGTH_BEATS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFile {
    pub format_version: u32,
    pub name: String,
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub sample_rate: u32,
    #[serde(default)]
    pub loop_enabled: bool,
    #[serde(default)]
    pub loop_start_beat: f64,
    #[serde(default = "default_loop_length_beats")]
    pub loop_length_beats: f64,
    pub next_id: u64,
    pub selected_track: TrackId,
    pub selected_clip: Option<(TrackId, ClipId)>,
    pub tracks: Vec<SavedTrack>,
    pub returns: Vec<SavedTrack>,
    pub master: SavedTrack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTrack {
    pub id: TrackId,
    pub name: String,
    pub kind: TrackKind,
    pub color: TrackColor,
    pub volume: f32,
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
    #[serde(default)]
    pub armed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<TrackRouting>,
    pub clips: Vec<SavedClip>,
    pub sends: Vec<SendLevel>,
    pub devices: Vec<SavedDevice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<AutomationLane>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automation_expanded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedClip {
    pub id: ClipId,
    pub name: String,
    pub start_beat: f64,
    pub length_beats: f64,
    pub loop_length_beats: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cut_beats: f64,
    pub color: TrackColor,
    pub kind: SavedClipKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SavedClipKind {
    Audio {
        file_name: String,
        source_path: Option<PathBuf>,
        offset_secs: f64,
        #[serde(default)]
        offset_beats: f64,
        sample_rate: u32,
        #[serde(default = "default_clip_gain")]
        gain: f32,
        #[serde(default)]
        transpose_semitones: f32,
        #[serde(default, skip_serializing_if = "WarpSettings::is_default")]
        warp: WarpSettings,
    },
    Midi(MidiClip),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedDevice {
    pub id: DeviceId,
    pub name: String,
    pub format: PluginFormat,
    pub descriptor: PluginDescriptor,
    pub bypassed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_base64: Option<String>,
}

/// Output of loading a [`ProjectFile`] into a live [`Project`].
pub struct LoadedProject {
    pub project: Project,
    /// Decoded per-device plugin state blobs to restore after instantiation.
    pub device_states: HashMap<DeviceId, Vec<u8>>,
    /// Non-fatal warnings (e.g., missing external audio files).
    pub warnings: Vec<String>,
}

impl From<Project> for LoadedProject {
    fn from(project: Project) -> Self {
        Self {
            project,
            device_states: HashMap::new(),
            warnings: Vec::new(),
        }
    }
}

impl ProjectFile {
    /// Snapshot a [`Project`] + optional live plugin state blobs into a serializable [`ProjectFile`].
    pub fn from_project(project: &Project, device_states: &HashMap<DeviceId, Vec<u8>>) -> Self {
        Self {
            format_version: PROJECT_FORMAT_VERSION,
            name: project.name.clone(),
            bpm: project.bpm,
            beats_per_bar: project.beats_per_bar,
            sample_rate: project.sample_rate,
            loop_enabled: project.loop_enabled,
            loop_start_beat: project.loop_start_beat,
            loop_length_beats: project.loop_length_beats,
            next_id: project.next_id_value(),
            selected_track: project.selected_track,
            selected_clip: project.selected_clip,
            tracks: project
                .tracks
                .iter()
                .map(|t| SavedTrack::from_track(t, device_states))
                .collect(),
            returns: project
                .returns
                .iter()
                .map(|t| SavedTrack::from_track(t, device_states))
                .collect(),
            master: SavedTrack::from_track(&project.master, device_states),
        }
    }

    /// Serialize and write this project file to disk as pretty-printed JSON. If that fails, a
    /// project already at `path` stays as it was.
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize project: {e}"))?;
        crate::write_atomic(path, |w| w.write_all(json.as_bytes()))
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))
    }

    /// Read and parse a `.daw` project file from disk.
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
        let file: Self = serde_json::from_str(&text)
            .map_err(|e| format!("invalid project file '{}': {e}", path.display()))?;
        if file.format_version > PROJECT_FORMAT_VERSION {
            return Err(format!(
                "project file version {} is newer than supported version {}",
                file.format_version, PROJECT_FORMAT_VERSION
            ));
        }
        Ok(file)
    }

    /// Reconstruct a live [`Project`] using `audio_loader` to decode referenced audio files.
    pub fn into_project<F>(self, mut audio_loader: F) -> LoadedProject
    where
        F: FnMut(&Path) -> Result<AudioBuffer, String>,
    {
        let mut device_states = HashMap::new();
        let mut warnings = Vec::new();
        let mut audio_cache: HashMap<PathBuf, Arc<AudioBuffer>> = HashMap::new();
        let fallback_sr = self.sample_rate.max(1);

        let tracks = self
            .tracks
            .into_iter()
            .map(|t| {
                t.into_track(
                    fallback_sr,
                    &mut audio_loader,
                    &mut audio_cache,
                    &mut device_states,
                    &mut warnings,
                )
            })
            .collect();
        let returns = self
            .returns
            .into_iter()
            .map(|t| {
                t.into_track(
                    fallback_sr,
                    &mut audio_loader,
                    &mut audio_cache,
                    &mut device_states,
                    &mut warnings,
                )
            })
            .collect();
        let master = self.master.into_track(
            fallback_sr,
            &mut audio_loader,
            &mut audio_cache,
            &mut device_states,
            &mut warnings,
        );

        let mut project = Project::new_default(fallback_sr);
        project.name = self.name;
        project.bpm = self.bpm.clamp(Project::MIN_BPM, Project::MAX_BPM);
        project.beats_per_bar = self.beats_per_bar.max(1);
        project.sample_rate = fallback_sr;
        project.loop_enabled = self.loop_enabled;
        project.set_loop_region(self.loop_start_beat, self.loop_length_beats);
        project.tracks = tracks;
        project.returns = returns;
        project.master = master;
        project.selected_track = self.selected_track;
        project.selected_clip = self.selected_clip;
        project.selected_clips = self.selected_clip.into_iter().collect();
        project.set_next_id(self.next_id);

        // Ensure selected_track is valid
        if project.track(project.selected_track).is_none() {
            project.selected_track = project
                .tracks
                .first()
                .map(|t| t.id)
                .unwrap_or(Project::MASTER_ID);
        }

        LoadedProject {
            project,
            device_states,
            warnings,
        }
    }
}

impl SavedTrack {
    fn from_track(track: &Track, device_states: &HashMap<DeviceId, Vec<u8>>) -> Self {
        Self {
            id: track.id,
            name: track.name.clone(),
            kind: track.kind,
            color: track.color,
            volume: track.volume,
            pan: track.pan,
            muted: track.muted,
            soloed: track.soloed,
            armed: track.armed,
            routing: Some(track.routing.clone()),
            clips: track.clips.iter().map(SavedClip::from_clip).collect(),
            sends: track.sends.clone(),
            devices: track
                .devices
                .iter()
                .map(|d| SavedDevice {
                    id: d.id,
                    name: d.name.clone(),
                    format: d.format,
                    descriptor: d.descriptor.clone(),
                    bypassed: d.bypassed,
                    state_base64: device_states
                        .get(&d.id)
                        .filter(|b| !b.is_empty())
                        .map(|b| BASE64.encode(b)),
                })
                .collect(),
            automation: track.automation.clone(),
            automation_expanded: track.automation_expanded,
            height: track.height,
            collapsed: track.collapsed,
        }
    }

    fn into_track<F>(
        self,
        fallback_sr: u32,
        audio_loader: &mut F,
        audio_cache: &mut HashMap<PathBuf, Arc<AudioBuffer>>,
        device_states: &mut HashMap<DeviceId, Vec<u8>>,
        warnings: &mut Vec<String>,
    ) -> Track
    where
        F: FnMut(&Path) -> Result<AudioBuffer, String>,
    {
        let clips = self
            .clips
            .into_iter()
            .map(|c| c.into_clip(fallback_sr, audio_loader, audio_cache, warnings))
            .collect();

        let devices = self
            .devices
            .into_iter()
            .map(|d| {
                if let Some(b64) = d.state_base64 {
                    match BASE64.decode(b64) {
                        Ok(bytes) => {
                            device_states.insert(d.id, bytes);
                        }
                        Err(err) => {
                            warnings.push(format!("Invalid plugin state for '{}': {err}", d.name));
                        }
                    }
                }
                DeviceSlot {
                    id: d.id,
                    name: d.name,
                    format: d.format,
                    descriptor: d.descriptor,
                    bypassed: d.bypassed,
                    editor_open: false,
                }
            })
            .collect();

        Track {
            id: self.id,
            name: self.name,
            kind: self.kind,
            color: self.color,
            volume: self.volume,
            pan: self.pan,
            muted: self.muted,
            soloed: self.soloed,
            armed: self.armed,
            routing: self
                .routing
                .unwrap_or_else(|| TrackRouting::default_for(self.kind)),
            clips,
            sends: self.sends,
            devices,
            automation: self.automation,
            automation_expanded: self.automation_expanded,
            height: self.height,
            collapsed: self.collapsed,
        }
    }
}

impl SavedClip {
    fn from_clip(clip: &Clip) -> Self {
        let kind = match &clip.kind {
            ClipKind::Audio(audio) => SavedClipKind::Audio {
                file_name: audio.file_name.clone(),
                source_path: audio.source_path.clone(),
                offset_secs: audio.offset_secs,
                offset_beats: audio.offset_beats,
                sample_rate: audio.source.sample_rate,
                gain: audio.effective_gain(),
                transpose_semitones: audio.transpose_semitones,
                warp: audio.warp.clone(),
            },
            ClipKind::Midi(midi) => SavedClipKind::Midi(midi.clone()),
        };
        Self {
            id: clip.id,
            name: clip.name.clone(),
            start_beat: clip.start_beat,
            length_beats: clip.length_beats,
            loop_length_beats: clip.loop_length_beats,
            cut_beats: clip.cut_beats,
            color: clip.color,
            kind,
        }
    }

    fn into_clip<F>(
        self,
        fallback_sr: u32,
        audio_loader: &mut F,
        audio_cache: &mut HashMap<PathBuf, Arc<AudioBuffer>>,
        warnings: &mut Vec<String>,
    ) -> Clip
    where
        F: FnMut(&Path) -> Result<AudioBuffer, String>,
    {
        let kind = match self.kind {
            SavedClipKind::Midi(midi) => ClipKind::Midi(midi),
            SavedClipKind::Audio {
                file_name,
                source_path,
                offset_secs,
                offset_beats,
                sample_rate,
                gain,
                transpose_semitones,
                mut warp,
            } => {
                let source = match &source_path {
                    Some(path) => {
                        if let Some(cached) = audio_cache.get(path) {
                            Arc::clone(cached)
                        } else {
                            match audio_loader(path) {
                                Ok(buf) => {
                                    let arc = Arc::new(buf);
                                    audio_cache.insert(path.clone(), Arc::clone(&arc));
                                    arc
                                }
                                Err(err) => {
                                    warnings.push(format!(
                                        "Missing audio file '{}': {err}",
                                        path.display()
                                    ));
                                    Arc::new(AudioBuffer::from_stereo(
                                        sample_rate.max(fallback_sr),
                                        Vec::new(),
                                        Vec::new(),
                                    ))
                                }
                            }
                        }
                    }
                    None => {
                        warnings.push(format!(
                            "The audio of clip '{file_name}' was never saved with the project"
                        ));
                        Arc::new(AudioBuffer::from_stereo(
                            sample_rate.max(fallback_sr),
                            Vec::new(),
                            Vec::new(),
                        ))
                    }
                };
                warp.sanitize(source.duration_secs());
                if warp.enabled {
                    warp.ensure_default_markers(source.duration_secs());
                }
                ClipKind::Audio(AudioClip {
                    buffer: Arc::clone(&source),
                    source,
                    file_name,
                    source_path,
                    offset_secs,
                    offset_beats,
                    gain: sanitize_clip_gain(gain),
                    transpose_semitones: sanitize_transpose_semitones(transpose_semitones),
                    warp,
                })
            }
        };

        Clip {
            id: self.id,
            name: self.name,
            start_beat: self.start_beat,
            length_beats: self.length_beats,
            loop_length_beats: self.loop_length_beats,
            cut_beats: self.cut_beats,
            color: self.color,
            kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MidiNote;
    use crate::plugin::PluginKind;

    #[test]
    fn project_file_roundtrip_preserves_automation_lanes() {
        use crate::automation::{AutomationLane, AutomationTarget, MixerParam};
        let mut p = Project::new_default(48_000);
        let tid = p.tracks[0].id;
        let target = AutomationTarget::Mixer(MixerParam::Volume);
        let mut lane = AutomationLane::new(target, "Volume", MixerParam::Volume.value_kind(), 0.6);
        lane.insert_point(0.0, 0.2);
        lane.insert_point(4.0, 0.9);
        lane.set_curve(0, 0.4);
        assert!(p.add_automation_lane(tid, lane.clone()));
        p.track_mut(tid).unwrap().automation_expanded = true;

        let json = serde_json::to_string(&ProjectFile::from_project(&p, &HashMap::new())).unwrap();
        let parsed: ProjectFile = serde_json::from_str(&json).unwrap();
        let loaded = parsed.into_project(|_| Err("unused".into())).project;
        let t = loaded.track(tid).unwrap();
        assert!(t.automation_expanded);
        assert_eq!(t.automation_lane(target), Some(&lane));
        // Tracks without automation keep the file compact.
        assert!(!json.contains("\"automation\":[]"));
    }

    #[test]
    fn project_file_roundtrip_preserves_track_height_and_collapse() {
        let mut p = Project::new_default(48_000);
        let (resized, collapsed) = (p.tracks[0].id, p.tracks[1].id);
        p.track_mut(resized).unwrap().height = Some(132.0);
        p.track_mut(collapsed).unwrap().collapsed = true;

        let json = serde_json::to_string(&ProjectFile::from_project(&p, &HashMap::new())).unwrap();
        let parsed: ProjectFile = serde_json::from_str(&json).unwrap();
        let loaded = parsed.into_project(|_| Err("unused".into())).project;
        assert_eq!(loaded.track(resized).unwrap().height, Some(132.0));
        assert!(!loaded.track(resized).unwrap().collapsed);
        assert_eq!(loaded.track(collapsed).unwrap().height, None);
        assert!(loaded.track(collapsed).unwrap().collapsed);
    }

    #[test]
    fn project_file_extension_is_daw() {
        assert_eq!(PROJECT_FILE_EXTENSION, "daw");
    }

    #[test]
    fn project_file_roundtrip_preserves_clips_notes_and_device_state() {
        let mut p = Project::new_default(48_000);
        p.name = "Neon Groove".into();
        p.bpm = 128.5;

        let midi_tid = p.tracks[0].id;
        let cid = p
            .add_clip(
                midi_tid,
                "Bassline",
                4.0,
                8.0,
                ClipKind::Midi(MidiClip::new(vec![MidiNote {
                    pitch: 36,
                    velocity: 110,
                    start_beat: 0.0,
                    duration_beats: 1.0,
                    probability: 1.0,
                }])),
            )
            .unwrap();

        p.clip_mut(midi_tid, cid).unwrap().cut_to(2.0, 5.0);

        let dev_id = p
            .add_device(
                midi_tid,
                PluginDescriptor {
                    id: "clap:test.synth".into(),
                    name: "Test Synth".into(),
                    vendor: "Acme".into(),
                    format: PluginFormat::Clap,
                    kind: PluginKind::Instrument,
                    uri: "/plugins/test.clap".into(),
                },
            )
            .unwrap();

        let mut states = HashMap::new();
        states.insert(dev_id, vec![1, 2, 3, 4, 42]);

        let pf = ProjectFile::from_project(&p, &states);
        let json = serde_json::to_string_pretty(&pf).unwrap();
        let parsed: ProjectFile = serde_json::from_str(&json).unwrap();
        let loaded = parsed.into_project(|_| Err("unused".into()));

        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.project.name, "Neon Groove");
        assert!((loaded.project.bpm - 128.5).abs() < 1e-6);
        assert_eq!(loaded.project.selected_clip, Some((midi_tid, cid)));
        assert_eq!(loaded.device_states.get(&dev_id).unwrap(), &vec![1, 2, 3, 4, 42]);
        let restored_clip = loaded.project.clip(midi_tid, cid).unwrap();
        let (start, length) = (restored_clip.start_beat, restored_clip.length_beats);
        assert_eq!((start, length), (6.0, 3.0));
        assert_eq!((restored_clip.cut_beats, restored_clip.loop_length_beats), (2.0, 8.0));
        match &restored_clip.kind {
            ClipKind::Midi(m) => assert_eq!(m.notes.len(), 1),
            _ => panic!("expected midi clip"),
        }
    }

    #[test]
    fn project_file_deduplicates_shared_audio_buffers_across_split_clips() {
        let mut p = Project::new_default(48_000);
        let audio_tid = p.tracks[1].id;
        let path = PathBuf::from("/tmp/shared_loop.wav");
        let buf = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.5; 48_000 * 4],
            vec![0.5; 48_000 * 4],
        ));
        let cid = p
            .add_clip(
                audio_tid,
                "Loop",
                0.0,
                8.0,
                ClipKind::Audio(AudioClip::new(
                    buf,
                    "shared_loop.wav".into(),
                    Some(path.clone()),
                )),
            )
            .unwrap();
        let (left_id, right_id) = p.split_clip(audio_tid, cid, 4.0).unwrap();

        let pf = ProjectFile::from_project(&p, &HashMap::new());
        let mut load_calls = 0usize;
        let loaded = pf.into_project(|p_in| {
            assert_eq!(p_in, path.as_path());
            load_calls += 1;
            Ok(AudioBuffer::from_stereo(
                48_000,
                vec![0.5; 48_000 * 4],
                vec![0.5; 48_000 * 4],
            ))
        });

        assert_eq!(load_calls, 1, "shared audio file must only be decoded once");
        let c1 = loaded.project.clip(audio_tid, left_id).unwrap();
        let c2 = loaded.project.clip(audio_tid, right_id).unwrap();
        let (ClipKind::Audio(a1), ClipKind::Audio(a2)) = (&c1.kind, &c2.kind) else {
            panic!("expected audio clips");
        };
        assert!(
            Arc::ptr_eq(&a1.buffer, &a2.buffer),
            "split clips loaded from disk must share one Arc<AudioBuffer>"
        );
    }

    #[test]
    fn project_file_roundtrips_arrangement_loop_and_defaults_legacy_files() {
        let mut p = Project::new_default(48_000);
        assert!(!p.loop_enabled);
        assert!((p.loop_start_beat - 0.0).abs() < 1e-9);
        assert!((p.loop_length_beats - Project::DEFAULT_LOOP_LENGTH_BEATS).abs() < 1e-9);

        p.loop_enabled = true;
        assert!(p.set_loop_bounds(8.0, 24.0));
        assert!((p.loop_start_beat - 8.0).abs() < 1e-9);
        assert!((p.loop_length_beats - 16.0).abs() < 1e-9);
        assert!((p.loop_end_beat() - 24.0).abs() < 1e-9);

        let pf = ProjectFile::from_project(&p, &HashMap::new());
        let json = serde_json::to_string_pretty(&pf).unwrap();
        let parsed: ProjectFile = serde_json::from_str(&json).unwrap();
        let loaded = parsed.into_project(|_| Err("unused".into()));
        assert!(loaded.project.loop_enabled);
        assert!((loaded.project.loop_start_beat - 8.0).abs() < 1e-9);
        assert!((loaded.project.loop_length_beats - 16.0).abs() < 1e-9);

        // Legacy JSON missing loop_* fields must deserialize with safe defaults.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("loop_enabled");
        obj.remove("loop_start_beat");
        obj.remove("loop_length_beats");
        let legacy: ProjectFile = serde_json::from_value(value).unwrap();
        let legacy_loaded = legacy.into_project(|_| Err("unused".into()));
        assert!(!legacy_loaded.project.loop_enabled);
        assert!((legacy_loaded.project.loop_start_beat - 0.0).abs() < 1e-9);
        assert!(
            (legacy_loaded.project.loop_length_beats - Project::DEFAULT_LOOP_LENGTH_BEATS).abs()
                < 1e-9
        );
    }

    #[test]
    fn project_file_roundtrips_audio_warp_pitch_and_gain() {
        use crate::warp::{WarpMarker, WarpMode, WarpSettings};

        let mut p = Project::new_default(48_000);
        let audio_tid = p.tracks[1].id;
        let path = PathBuf::from("/tmp/warped_loop.wav");
        let buf = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.4; 48_000 * 4],
            vec![0.4; 48_000 * 4],
        ));
        let mut clip = AudioClip::new(buf, "warped_loop.wav".into(), Some(path.clone()));
        clip.gain = 0.5;
        clip.transpose_semitones = -3.5;
        clip.offset_beats = 2.0;
        clip.warp = WarpSettings {
            enabled: true,
            seg_bpm: 128.0,
            lead_bpm: None,
            mode: WarpMode::ComplexPro {
                formants: 0.75,
                envelope: 96.0,
            },
            markers: vec![WarpMarker::new(0.0, 0.0), WarpMarker::new(2.0, 4.0)],
        };
        let cid = p
            .add_clip(audio_tid, "Warped", 0.0, 8.0, ClipKind::Audio(clip))
            .unwrap();

        let pf = ProjectFile::from_project(&p, &HashMap::new());
        let json = serde_json::to_string(&pf).expect("serialize");
        let parsed: ProjectFile = serde_json::from_str(&json).expect("deserialize");
        let loaded = parsed.into_project(|_| {
            Ok(AudioBuffer::from_stereo(
                48_000,
                vec![0.4; 48_000 * 4],
                vec![0.4; 48_000 * 4],
            ))
        });

        let c = loaded.project.clip(audio_tid, cid).unwrap();
        let ClipKind::Audio(a) = &c.kind else {
            panic!("expected audio clip");
        };
        assert!(a.warp.enabled);
        assert!((a.warp.seg_bpm - 128.0).abs() < 1e-6);
        assert_eq!(a.warp.markers.len(), 2);
        assert_eq!(
            a.warp.mode,
            WarpMode::ComplexPro {
                formants: 0.75,
                envelope: 96.0,
            }
        );
        assert!((a.gain - 0.5).abs() < 1e-5);
        assert!((a.transpose_semitones - (-3.5)).abs() < 1e-4);
        assert!((a.offset_beats - 2.0).abs() < 1e-6);
    }
}
