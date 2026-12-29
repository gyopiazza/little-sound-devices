//! Versioned `.daw` project file format (JSON) for saving and loading projects,
//! including tracks, clips, MIDI notes, audio file references, mixer state, and
//! base64-encoded third-party plugin state blobs.

use std::collections::{BTreeSet, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use crate::audio::AudioBuffer;
use crate::audio_files::{AudioFile, AudioFileId, AudioFiles, relative_path};
use crate::automation::AutomationLane;
use crate::device_controls::DeviceControl;
use crate::model::{
    AudioClip, Clip, ClipId, ClipKind, DeviceId, DeviceSlot, MidiClip, Project, SendLevel, Track,
    TrackColor, TrackId, TrackKind, TrackRouting,
};
use crate::plugin::{PluginDescriptor, PluginFormat};
use crate::warp::{
    WarpSettings, default_clip_gain, sanitize_clip_gain, sanitize_transpose_semitones,
};

/// Current `.daw` project file schema version. Since 2, clips refer to `audio_files`; before, each
/// had the absolute path of its audio.
pub const PROJECT_FORMAT_VERSION: u32 = 2;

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_files: Vec<SavedAudioFile>,
    #[serde(default, skip_serializing_if = "ShownMidiLanes::is_default")]
    pub midi_lanes: ShownMidiLanes,
}

/// Which values and envelopes of the notes the Piano Roll shows. Like all of the view, that is not
/// subject to undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShownMidiLanes {
    pub velocity: bool,
    pub probability: bool,
    pub release_velocity: bool,
    pub pitch_bend: bool,
    pub slide: bool,
    pub pressure: bool,
}

impl ShownMidiLanes {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for ShownMidiLanes {
    fn default() -> Self {
        Self {
            velocity: true,
            probability: false,
            release_velocity: false,
            pitch_bend: false,
            slide: false,
            pressure: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedAudioFile {
    pub id: AudioFileId,
    pub path: PathBuf,
    /// Way from the folder of the project file, which leads to audio that moved along with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub sample_rate: u32,
    pub frames: u64,
    /// Where `relative_path` leads now.
    #[serde(skip)]
    nearby: Option<PathBuf>,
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
    /// That of the track, for versions of the app in which a clip had its own.
    #[serde(skip_deserializing)]
    pub color: TrackColor,
    pub kind: SavedClipKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SavedClipKind {
    Audio {
        file_name: String,
        #[serde(default)]
        file: Option<AudioFileId>,
        /// Instead of `file` in version 1.
        #[serde(default, skip_serializing)]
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
    pub controls: Option<Vec<DeviceControl>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_scope: bool,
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
    pub midi_lanes: ShownMidiLanes,
}

impl From<Project> for LoadedProject {
    fn from(project: Project) -> Self {
        Self {
            project,
            device_states: HashMap::new(),
            warnings: Vec::new(),
            midi_lanes: ShownMidiLanes::default(),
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
            audio_files: {
                let used: BTreeSet<AudioFileId> = project.audio_clips().map(|a| a.file).collect();
                let files = used.into_iter().filter_map(|id| {
                    let file = project.audio_files.get(id)?;
                    Some(SavedAudioFile {
                        id,
                        path: file.path.clone(),
                        relative_path: None,
                        sample_rate: file.sample_rate,
                        frames: file.frames,
                        nearby: None,
                    })
                });
                files.collect()
            },
            midi_lanes: ShownMidiLanes::default(),
        }
    }

    /// Serialize and write this project file to disk as JSON. If that fails, a project already at
    /// `path` stays as it was.
    pub fn save_to_path(mut self, path: &Path) -> Result<(), String> {
        if let Some(dir) = std::path::absolute(path).ok().as_deref().and_then(Path::parent) {
            for file in &mut self.audio_files {
                file.relative_path = relative_path(dir, &file.path);
            }
        }
        let json =
            serde_json::to_vec(&self).map_err(|e| format!("failed to serialize project: {e}"))?;
        crate::write_atomic(path, |w| w.write_all(&json))
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))
    }

    /// Read and parse a `.daw` project file from disk.
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
        let mut file: Self = serde_json::from_str(&text)
            .map_err(|e| format!("invalid project file '{}': {e}", path.display()))?;
        if file.format_version > PROJECT_FORMAT_VERSION {
            return Err(format!(
                "project file version {} is newer than supported version {}",
                file.format_version, PROJECT_FORMAT_VERSION
            ));
        }
        if let Some(dir) = std::path::absolute(path).ok().as_deref().and_then(Path::parent) {
            for audio in &mut file.audio_files {
                audio.nearby = audio.relative_path.as_ref().map(|way| join_relative(dir, way));
            }
        }
        Ok(file)
    }

    /// Reconstruct a live [`Project`] using `audio_loader` to decode referenced audio files,
    /// several at a time.
    pub fn into_project<F>(mut self, audio_loader: F) -> LoadedProject
    where
        F: Fn(&Path) -> Result<AudioBuffer, String> + Sync,
    {
        self.give_ids_to_paths();
        let mut device_states = HashMap::new();
        let mut warnings = Vec::new();
        let fallback_sr = self.sample_rate.max(1);
        let mut audio = SavedAudio::load(self.audio_files, &audio_loader);

        let tracks = self
            .tracks
            .into_iter()
            .map(|t| {
                t.into_track(
                    fallback_sr,
                    &mut audio,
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
                    &mut audio,
                    &mut device_states,
                    &mut warnings,
                )
            })
            .collect();
        let master = self.master.into_track(
            fallback_sr,
            &mut audio,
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
        project.audio_files = audio.files;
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
            midi_lanes: self.midi_lanes,
        }
    }
}

impl ProjectFile {
    /// Clips of version 1 have the path of their file instead of its ID.
    fn give_ids_to_paths(&mut self) {
        let mut ids: HashMap<PathBuf, AudioFileId> = HashMap::new();
        let tracks = self.tracks.iter_mut().chain(&mut self.returns).chain([&mut self.master]);
        for clip in tracks.flat_map(|track| &mut track.clips) {
            let SavedClipKind::Audio { file: file @ None, source_path, sample_rate, .. } =
                &mut clip.kind
            else {
                continue;
            };
            let Some(path) = source_path.take() else {
                continue;
            };
            *file = Some(*ids.entry(path.clone()).or_insert_with(|| {
                let id = AudioFileId::random();
                self.audio_files.push(SavedAudioFile {
                    id,
                    path,
                    relative_path: None,
                    sample_rate: *sample_rate,
                    frames: 0,
                    nearby: None,
                });
                id
            }));
        }
    }
}

fn join_relative(dir: &Path, way: &str) -> PathBuf {
    let mut path = dir.to_path_buf();
    for step in way.split('/') {
        if step == ".." {
            path.pop();
        } else {
            path.push(step);
        }
    }
    path
}

/// Reading files is mostly work for the processor, but more threads than this wait for memory.
const MAX_LOAD_THREADS: usize = 8;

/// The audio of a project file, each file read once.
struct SavedAudio {
    files: AudioFiles,
    loaded: HashMap<AudioFileId, Arc<AudioBuffer>>,
}

impl SavedAudio {
    fn load<F>(saved: Vec<SavedAudioFile>, load: &F) -> Self
    where
        F: Fn(&Path) -> Result<AudioBuffer, String> + Sync,
    {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = cores.min(MAX_LOAD_THREADS).min(saved.len());
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            while let Some(file) = saved.get(next.fetch_add(1, Ordering::Relaxed)) {
                done.push((file, file.find(load)));
            }
            done
        };
        let found = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            let done = threads.into_iter().flat_map(|thread| {
                thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            });
            done.collect::<Vec<_>>()
        });

        let mut audio = Self { files: AudioFiles::default(), loaded: HashMap::new() };
        for (saved, found) in found {
            let file = match found {
                Some((path, buffer)) => {
                    let file = AudioFile::new(path, &buffer);
                    audio.loaded.insert(saved.id, Arc::new(buffer));
                    file
                }
                None => saved.expected(),
            };
            audio.files.insert(saved.id, file);
        }
        audio
    }

    /// Audio of the file `id`, which is empty if it is missing.
    fn source(&mut self, id: AudioFileId, missing_rate: u32) -> Arc<AudioBuffer> {
        let missing = || Arc::new(AudioBuffer::from_stereo(missing_rate, Vec::new(), Vec::new()));
        Arc::clone(self.loaded.entry(id).or_insert_with(missing))
    }
}

impl SavedAudioFile {
    fn expected(&self) -> AudioFile {
        AudioFile {
            path: self.path.clone(),
            sample_rate: self.sample_rate,
            frames: self.frames,
        }
    }

    /// The file beside the project comes first: the one at the old place may belong to the
    /// original of a copied project. Another file may have taken either place, and one that
    /// matches is always better. A file that was replaced where it is still counts.
    fn find<F>(&self, load: &F) -> Option<(PathBuf, AudioBuffer)>
    where
        F: Fn(&Path) -> Result<AudioBuffer, String>,
    {
        let expected = self.expected();
        let in_project = self.relative_path.as_ref().is_some_and(|way| !way.starts_with(".."));
        let nearby = self.nearby.as_ref().filter(|path| **path != self.path);
        let mut replaced = None;
        for (path, counts) in
            nearby.map(|path| (path, in_project)).into_iter().chain([(&self.path, true)])
        {
            match load(path) {
                Ok(audio) if expected.matches(&audio) => return Some((path.clone(), audio)),
                Ok(audio) if counts && replaced.is_none() => replaced = Some((path.clone(), audio)),
                _ => {}
            }
        }
        replaced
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
            clips: track.clips.iter().map(|clip| SavedClip::from_clip(clip, track.color)).collect(),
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
                    controls: d.controls.clone(),
                    has_scope: d.has_scope,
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

    fn into_track(
        self,
        fallback_sr: u32,
        audio: &mut SavedAudio,
        device_states: &mut HashMap<DeviceId, Vec<u8>>,
        warnings: &mut Vec<String>,
    ) -> Track {
        let clips = self
            .clips
            .into_iter()
            .map(|c| c.into_clip(fallback_sr, audio, warnings))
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
                    controls: d.controls,
                    has_scope: d.has_scope,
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
    fn from_clip(clip: &Clip, color: TrackColor) -> Self {
        let kind = match &clip.kind {
            ClipKind::Audio(audio) => SavedClipKind::Audio {
                file_name: audio.file_name.clone(),
                file: Some(audio.file),
                source_path: None,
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
            color,
            kind,
        }
    }

    fn into_clip(
        self,
        fallback_sr: u32,
        audio: &mut SavedAudio,
        warnings: &mut Vec<String>,
    ) -> Clip {
        let kind = match self.kind {
            SavedClipKind::Midi(midi) => ClipKind::Midi(midi),
            SavedClipKind::Audio {
                file_name,
                file,
                source_path: _,
                offset_secs,
                offset_beats,
                sample_rate,
                gain,
                transpose_semitones,
                mut warp,
            } => {
                let file = file.unwrap_or_else(AudioFileId::random);
                let source = audio.source(file, sample_rate.max(fallback_sr));
                if source.frame_count() == 0 && audio.files.get(file).is_none() {
                    warnings.push(format!(
                        "The audio of clip '{file_name}' was never saved with the project"
                    ));
                }
                warp.sanitize(source.duration_secs());
                if warp.enabled {
                    warp.ensure_default_markers(source.duration_secs());
                }
                ClipKind::Audio(AudioClip {
                    buffer: Arc::clone(&source),
                    source,
                    file_name,
                    file,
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
            kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_controls::ControlKind;
    use crate::expression::ExpressionKind;
    use crate::model::{MidiNote, NoteKey};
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
    fn project_file_roundtrip_preserves_the_order_of_moved_tracks() {
        let mut p = Project::new_default(48_000);
        let order = |p: &Project| p.all_tracks().map(|t| t.id).collect::<Vec<_>>();
        let added = order(&p);
        assert!(p.move_track(p.tracks[0].id, 2) && p.move_track(p.returns[1].id, 0));
        let json = serde_json::to_string(&ProjectFile::from_project(&p, &HashMap::new())).unwrap();
        let parsed: ProjectFile = serde_json::from_str(&json).unwrap();
        let loaded = parsed.into_project(|_| Err("unused".into())).project;
        assert_eq!(order(&loaded), order(&p));
        assert_ne!(order(&loaded), added);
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

    /// Files of older versions have clips with other colours than their track.
    #[test]
    fn clips_are_saved_in_the_color_of_their_track_whatever_a_file_says() {
        let mut p = Project::new_default(48_000);
        let track = p.tracks[0].id;
        let midi = ClipKind::Midi(crate::model::MidiClip::new(vec![]));
        p.add_clip(track, "Clip", 0.0, 4.0, midi).unwrap();
        let color = |json: &serde_json::Value| json["tracks"][0]["clips"][0]["color"].clone();
        let saved =
            |p: &Project| serde_json::to_value(ProjectFile::from_project(p, &HashMap::new())).unwrap();

        let mut json = saved(&p);
        let track_color = serde_json::to_value(p.tracks[0].color).unwrap();
        assert_eq!(color(&json), track_color);
        let clip = &mut json["tracks"][0]["clips"][0];
        clip["color"] = 0x123456.into();
        let mut without = json.clone();
        without["tracks"][0]["clips"][0].as_object_mut().unwrap().remove("color");
        for json in [json, without] {
            let parsed: ProjectFile = serde_json::from_value(json).unwrap();
            let loaded = parsed.into_project(|_| Err("unused".into())).project;
            assert_eq!(color(&saved(&loaded)), track_color);
        }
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
                    ..Default::default()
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
                None,
            )
            .unwrap();

        let controls = Some(vec![DeviceControl {
            param_id: 7,
            name: "Cutoff".into(),
            kind: Some(ControlKind::Fader),
        }]);
        p.device_mut(midi_tid, dev_id).unwrap().controls = controls.clone();
        p.device_mut(midi_tid, dev_id).unwrap().has_scope = true;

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
        assert_eq!(loaded.project.track(midi_tid).unwrap().devices[0].controls, controls);
        assert!(loaded.project.track(midi_tid).unwrap().devices[0].has_scope);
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
    fn project_file_roundtrip_preserves_expression_and_only_saves_what_there_is() {
        let mut p = Project::new_default(48_000);
        let track_id = p.tracks[0].id;
        let notes = vec![MidiNote::new(60, 100, 0.0, 1.0), MidiNote::new(64, 100, 1.0, 1.0)];
        let clip_id =
            p.add_clip(track_id, "Lead", 0.0, 4.0, ClipKind::Midi(MidiClip::new(notes))).unwrap();
        let save = |p: &Project| {
            serde_json::to_string(&ProjectFile::from_project(p, &HashMap::new())).unwrap()
        };
        let plain = save(&p);
        for name in ["mpe", "expression", "release_velocity"] {
            assert!(!plain.contains(name), "{name}");
        }

        let key = NoteKey { track_id, clip_id, index: 1 };
        let mut note = MidiNote { release_velocity: 20, ..p.midi_note(key).unwrap().clone() };
        note.edit_expression(|e| {
            e.insert_point(ExpressionKind::PitchBend, 0.5, -2.0);
            e.insert_point(ExpressionKind::Pressure, 0.25, 0.75);
        });
        p.set_midi_note(key, note.clone());
        p.track_mut(track_id).unwrap().routing.mpe = true;
        let parsed: ProjectFile = serde_json::from_str(&save(&p)).unwrap();
        let loaded = parsed.into_project(|_| Err("unused".into())).project;
        assert_eq!(loaded.midi_note(key), Some(&note));
        assert_eq!(loaded.midi_note(NoteKey { index: 0, ..key }).unwrap().expression, None);
        assert!(loaded.track(track_id).unwrap().routing.mpe);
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
        let file = p.audio_files.add(path.clone(), &buf);
        let cid = p
            .add_clip(
                audio_tid,
                "Loop",
                0.0,
                8.0,
                ClipKind::Audio(AudioClip::new(
                    buf,
                    "shared_loop.wav".into(),
                    Some(file),
                )),
            )
            .unwrap();
        let (left_id, right_id) = p.split_clip(audio_tid, cid, 4.0).unwrap();

        let pf = ProjectFile::from_project(&p, &HashMap::new());
        let load_calls = AtomicUsize::new(0);
        let loaded = pf.into_project(|p_in| {
            assert_eq!(p_in, path.as_path());
            load_calls.fetch_add(1, Ordering::Relaxed);
            Ok(AudioBuffer::from_stereo(
                48_000,
                vec![0.5; 48_000 * 4],
                vec![0.5; 48_000 * 4],
            ))
        });

        assert_eq!(load_calls.into_inner(), 1, "shared audio file must only be decoded once");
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
        let file = p.audio_files.add(path, &buf);
        let mut clip = AudioClip::new(buf, "warped_loop.wav".into(), Some(file));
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

    fn sound(frames: usize, level: f32) -> AudioBuffer {
        AudioBuffer::from_stereo(48_000, vec![level; frames], vec![level; frames])
    }

    /// A project with one clip per file. Returns the levels its clips have when it is opened at
    /// `opened_at` with only `disk` there, where a missing file is 0.
    fn reopen(files: &[(&str, usize)], opened_at: &str, disk: &[(&str, usize, f32)]) -> Vec<f32> {
        let mut p = Project::new_default(48_000);
        let track = p.tracks[1].id;
        for (i, (path, frames)) in files.iter().enumerate() {
            let audio = Arc::new(sound(*frames, 1.0));
            let id = p.audio_files.add(path.into(), &audio);
            let clip = ClipKind::Audio(AudioClip::new(audio, "a".into(), Some(id)));
            p.add_clip(track, "a", i as f64, 1.0, clip).unwrap();
        }
        let mut file = ProjectFile::from_project(&p, &HashMap::new());
        for audio in &mut file.audio_files {
            audio.relative_path = relative_path(Path::new("/song"), &audio.path);
            let way = audio.relative_path.as_ref().unwrap();
            audio.nearby = Some(join_relative(Path::new(opened_at), way));
        }
        let loaded = file.into_project(|path| {
            let found = disk.iter().find(|(at, ..)| Path::new(at) == path);
            found.map(|(_, frames, level)| sound(*frames, *level)).ok_or("missing".into())
        });
        let level = |a: &AudioClip| a.source.left.first().copied().unwrap_or(0.0);
        let levels = loaded.project.audio_clips().map(level).collect();
        let missing = loaded.project.audio_clips().filter(|a| a.is_missing()).count();
        assert_eq!(loaded.project.missing_audio().len(), missing);
        levels
    }

    #[cfg(unix)]
    #[test]
    fn audio_is_found_after_moving_a_project() {
        let files = [("/song/Media/a.wav", 100), ("/loops/b.wav", 50)];
        // Moved with its folder, while the other file stayed.
        let moved = [("/new/song/Media/a.wav", 100, 0.1), ("/loops/b.wav", 50, 0.2)];
        assert_eq!(reopen(&files, "/new/song", &moved), [0.1, 0.2]);
        // A copy uses its own files, not those of the original.
        let copied = [
            ("/song/Media/a.wav", 100, 0.1),
            ("/copy/Media/a.wav", 100, 0.3),
            ("/loops/b.wav", 50, 0.2),
        ];
        assert_eq!(reopen(&files, "/copy", &copied), [0.3, 0.2]);
        // Everything moved together, and something else has the old name.
        let together = [
            ("/new/song/Media/a.wav", 100, 0.1),
            ("/new/loops/b.wav", 50, 0.2),
            ("/loops/b.wav", 7, 0.9),
        ];
        assert_eq!(reopen(&files, "/new/song", &together), [0.1, 0.2]);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_with_another_length_is_not_taken_for_the_missing_one() {
        let files = [("/loops/b.wav", 50)];
        assert_eq!(reopen(&files, "/new/song", &[("/new/loops/b.wav", 7, 0.9)]), [0.0]);
        // Edited in another program, in its place.
        assert_eq!(reopen(&files, "/song", &[("/loops/b.wav", 7, 0.9)]), [0.9]);
        let own = [("/song/Media/a.wav", 100)];
        assert_eq!(reopen(&own, "/new", &[("/new/Media/a.wav", 7, 0.9)]), [0.9]);
    }

    #[test]
    fn shown_midi_lanes_are_saved_and_older_files_have_the_default() {
        let project = Project::new_default(48_000);
        let mut file = ProjectFile::from_project(&project, &HashMap::new());
        let shown = ShownMidiLanes { velocity: false, pitch_bend: true, ..Default::default() };
        file.midi_lanes = shown;
        let mut json = serde_json::to_value(file).unwrap();
        let open = |json: &serde_json::Value| {
            let file: ProjectFile = serde_json::from_value(json.clone()).unwrap();
            file.into_project(|_| Err("missing".into())).midi_lanes
        };
        assert_eq!(open(&json), shown);
        json.as_object_mut().unwrap().remove("midi_lanes");
        assert_eq!(open(&json), ShownMidiLanes::default());
    }

    #[test]
    fn version_1_projects_open_and_get_ids() {
        let mut p = Project::new_default(48_000);
        let track = p.tracks[1].id;
        for (i, name) in ["a", "a", "b"].into_iter().enumerate() {
            let clip = AudioClip::new(Arc::new(sound(8, 0.5)), name.into(), None);
            p.add_clip(track, name, i as f64, 1.0, ClipKind::Audio(clip)).unwrap();
        }
        let file = ProjectFile::from_project(&p, &HashMap::new());
        let mut json = serde_json::to_value(file).unwrap();
        json["format_version"] = 1.into();
        for clip in json["tracks"][1]["clips"].as_array_mut().unwrap() {
            let path = format!("/{}.wav", clip["name"].as_str().unwrap());
            let kind = clip["kind"].as_object_mut().unwrap();
            kind.remove("file");
            kind.insert("source_path".into(), path.into());
        }
        let old: ProjectFile = serde_json::from_value(json).unwrap();
        let loads = AtomicUsize::new(0);
        let loaded = old.into_project(|path| {
            loads.fetch_add(1, Ordering::Relaxed);
            if path == Path::new("/a.wav") { Ok(sound(8, 0.5)) } else { Err("missing".into()) }
        });
        assert_eq!(loads.into_inner(), 2);
        let project = loaded.project;
        let ids: Vec<_> = project.audio_clips().map(|a| a.file).collect();
        assert_eq!(ids[0], ids[1]);
        assert_ne!(ids[0], ids[2]);
        assert_eq!(project.audio_files.get(ids[0]).unwrap().frames, 8);
        assert_eq!(project.audio_files.get(ids[2]).unwrap().path, Path::new("/b.wav"));
        assert_eq!(project.missing_audio().into_iter().collect::<Vec<_>>(), [ids[2]]);
    }

    #[test]
    fn many_files_each_reach_their_own_clip() {
        let mut p = Project::new_default(48_000);
        let track = p.tracks[1].id;
        let frames = |i: usize| 10 + (i * 37) % 50;
        for i in 0..50 {
            let audio = Arc::new(sound(frames(i), 1.0));
            let id = p.audio_files.add(format!("/{i}.wav").into(), &audio);
            let clip = ClipKind::Audio(AudioClip::new(audio, i.to_string(), Some(id)));
            p.add_clip(track, "a", i as f64, 1.0, clip).unwrap();
        }
        let file = ProjectFile::from_project(&p, &HashMap::new());
        let loaded = file.into_project(|path| {
            let i: usize = path.file_stem().unwrap().to_str().unwrap().parse().unwrap();
            if i == 7 { Err("missing".into()) } else { Ok(sound(frames(i), i as f32)) }
        });
        for clip in loaded.project.audio_clips() {
            let i: usize = clip.file_name.parse().unwrap();
            assert_eq!(clip.is_missing(), i == 7);
            assert!(clip.source.left.iter().all(|s| *s == i as f32));
        }
        assert_eq!(loaded.project.audio_files, p.audio_files);
    }
}
