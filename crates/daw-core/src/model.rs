//! Arrangement-only DAW domain model (Tracks, Returns, Master, Clips, Devices).

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::audio::AudioBuffer;
use crate::plugin::{PluginDescriptor, PluginFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrackId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClipId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub u64);

/// Track kind in our Ableton-inspired DAW.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackKind {
    Audio,
    Midi,
    Return,
    /// Singleton master bus — cannot be added or deleted.
    Master,
}

/// Ableton-inspired pastel/vibrant track header colors (0xRRGGBB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackColor(pub u32);

impl TrackColor {
    pub const PALETTE: [Self; 8] = [
        Self(0xE8A85A), // warm amber
        Self(0x6BB5D8), // sky blue
        Self(0x7CC576), // sage green
        Self(0xD97B93), // rose
        Self(0xA78BFA), // lavender
        Self(0xE07A5F), // coral
        Self(0x52B788), // mint
        Self(0xD4B85A), // mustard
    ];

    pub const RETURN: Self = Self(0x7D8590);
    pub const MASTER: Self = Self(0x4E545C);

    #[inline]
    pub const fn for_index(idx: usize) -> Self {
        Self::PALETTE[idx % Self::PALETTE.len()]
    }
}

/// A single MIDI note inside a `MidiClip`, positioned relative to the clip start (in beats).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MidiNote {
    pub pitch: u8,
    pub velocity: u8,
    pub start_beat: f64,
    pub duration_beats: f64,
}

/// An audio clip on an Audio track.
#[derive(Debug, Clone)]
pub struct AudioClip {
    pub buffer: Arc<AudioBuffer>,
    pub file_name: String,
    /// Original on-disk path of the audio file (used for project save/load).
    pub source_path: Option<PathBuf>,
    /// Trim offset into `buffer` in seconds.
    pub offset_secs: f64,
}

/// A MIDI clip on a MIDI track.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiClip {
    pub notes: Vec<MidiNote>,
}

#[derive(Debug, Clone)]
pub enum ClipKind {
    Audio(AudioClip),
    Midi(MidiClip),
}

/// A clip placed on a track's main arrangement lane.
#[derive(Debug, Clone)]
pub struct Clip {
    pub id: ClipId,
    pub name: String,
    /// Position on the arrangement timeline in beats.
    pub start_beat: f64,
    /// Total duration on the arrangement timeline in beats (may exceed `loop_length_beats` when looped).
    pub length_beats: f64,
    /// Duration of one loop iteration in beats. When `length_beats > loop_length_beats`,
    /// playback and visuals repeat every `loop_length_beats`.
    pub loop_length_beats: f64,
    pub color: TrackColor,
    pub kind: ClipKind,
}

/// Post-fader send amount from a track to a specific Return track.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SendLevel {
    pub return_id: TrackId,
    /// Linear send gain in `0.0..=1.0`.
    pub amount: f32,
}

/// A device/plugin inserted in a track's device chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSlot {
    pub id: DeviceId,
    pub name: String,
    pub format: PluginFormat,
    pub descriptor: PluginDescriptor,
    pub bypassed: bool,
    #[serde(default)]
    pub editor_open: bool,
}

/// A track (Audio, MIDI, Return, or Master).
#[derive(Debug, Clone)]
pub struct Track {
    pub id: TrackId,
    pub name: String,
    pub kind: TrackKind,
    pub color: TrackColor,
    /// Linear gain (`0.0..=2.0`, default `0.85` ≈ -1.4 dB, unity `1.0` = 0 dB).
    pub volume: f32,
    /// Stereo pan (`-1.0` = hard left, `0.0` = center, `1.0` = hard right).
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
    pub clips: Vec<Clip>,
    pub sends: Vec<SendLevel>,
    pub devices: Vec<DeviceSlot>,
}

impl Track {
    pub fn new(id: TrackId, name: impl Into<String>, kind: TrackKind, color: TrackColor) -> Self {
        Self {
            id,
            name: name.into(),
            kind,
            color,
            volume: 0.85,
            pan: 0.0,
            muted: false,
            soloed: false,
            clips: Vec::new(),
            sends: Vec::new(),
            devices: Vec::new(),
        }
    }

    #[inline]
    pub fn is_deletable(&self) -> bool {
        self.kind != TrackKind::Master
    }
}

/// Root project model owning all user tracks, return tracks, and the singleton Master track.
#[derive(Debug, Clone)]
pub struct Project {
    pub name: String,
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub sample_rate: u32,
    /// Ordered Audio and MIDI tracks (stacked vertically in Arrangement, left-to-right in Mixer).
    pub tracks: Vec<Track>,
    /// Ordered Return tracks (anchored at bottom of Arrangement, right of Mixer before Master).
    pub returns: Vec<Track>,
    /// Singleton Master track (always present, cannot be added or deleted).
    pub master: Track,
    pub selected_track: TrackId,
    /// Currently selected clip `(track_id, clip_id)` displayed in the Clip Detail panel.
    pub selected_clip: Option<(TrackId, ClipId)>,
    next_id: u64,
}

impl Project {
    pub const MASTER_ID: TrackId = TrackId(1);

    pub fn new_default(sample_rate: u32) -> Self {
        let mut project = Self {
            name: "Untitled Set".to_string(),
            bpm: 120.0,
            beats_per_bar: 4,
            sample_rate,
            tracks: Vec::new(),
            returns: Vec::new(),
            master: Track::new(Self::MASTER_ID, "Master", TrackKind::Master, TrackColor::MASTER),
            selected_track: Self::MASTER_ID,
            selected_clip: None,
            next_id: 2,
        };

        // Start with 1 MIDI track, 1 Audio track, and 2 Return tracks (A Reverb, B Delay)
        // just like Ableton Live's default set.
        let t1 = project.add_track(TrackKind::Midi, Some("1 MIDI".to_string()));
        project.add_track(TrackKind::Audio, Some("2 Audio".to_string()));
        project.add_return(Some("A Reverb".to_string()));
        project.add_return(Some("B Delay".to_string()));
        project.selected_track = t1;
        project
    }

    #[inline]
    pub fn next_id_value(&self) -> u64 {
        self.next_id
    }

    #[inline]
    pub fn set_next_id(&mut self, next_id: u64) {
        self.next_id = next_id.max(2);
    }

    #[inline]
    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Add a new Audio or MIDI track. Panics/ignores if `TrackKind::Master` is passed.
    pub fn add_track(&mut self, kind: TrackKind, name: Option<String>) -> TrackId {
        match kind {
            TrackKind::Audio | TrackKind::Midi => {
                let id = TrackId(self.alloc_id());
                let idx = self.tracks.len();
                let default_name = match kind {
                    TrackKind::Audio => format!("{} Audio", idx + 1),
                    TrackKind::Midi => format!("{} MIDI", idx + 1),
                    _ => unreachable!(),
                };
                let mut track = Track::new(
                    id,
                    name.unwrap_or(default_name),
                    kind,
                    TrackColor::for_index(idx),
                );
                // Initialize send slots for all existing return tracks.
                track.sends = self
                    .returns
                    .iter()
                    .map(|r| SendLevel {
                        return_id: r.id,
                        amount: 0.0,
                    })
                    .collect();
                self.tracks.push(track);
                self.selected_track = id;
                id
            }
            TrackKind::Return => self.add_return(name),
            TrackKind::Master => Self::MASTER_ID,
        }
    }

    /// Add a new Return track and append a send slot to every existing Audio/MIDI track.
    pub fn add_return(&mut self, name: Option<String>) -> TrackId {
        let id = TrackId(self.alloc_id());
        let letter = (b'A' + (self.returns.len() % 26) as u8) as char;
        let label = name.unwrap_or_else(|| format!("{letter} Return"));
        let ret = Track::new(id, label, TrackKind::Return, TrackColor::RETURN);
        self.returns.push(ret);
        for t in &mut self.tracks {
            t.sends.push(SendLevel {
                return_id: id,
                amount: 0.0,
            });
        }
        self.selected_track = id;
        id
    }

    /// Delete a track or return track by ID. Returns `false` for Master (cannot be deleted).
    pub fn remove_track(&mut self, id: TrackId) -> bool {
        if id == Self::MASTER_ID {
            return false;
        }
        if let Some(pos) = self.tracks.iter().position(|t| t.id == id) {
            self.tracks.remove(pos);
            if self.selected_clip.is_some_and(|(tid, _)| tid == id) {
                self.selected_clip = None;
            }
            if self.selected_track == id {
                self.selected_track = self
                    .tracks
                    .first()
                    .map(|t| t.id)
                    .unwrap_or(Self::MASTER_ID);
            }
            return true;
        }
        if let Some(pos) = self.returns.iter().position(|r| r.id == id) {
            self.returns.remove(pos);
            for t in &mut self.tracks {
                t.sends.retain(|s| s.return_id != id);
            }
            if self.selected_track == id {
                self.selected_track = self
                    .returns
                    .first()
                    .map(|r| r.id)
                    .or_else(|| self.tracks.first().map(|t| t.id))
                    .unwrap_or(Self::MASTER_ID);
            }
            return true;
        }
        false
    }

    /// Reorder a user track (Audio/MIDI) from `from_idx` to `to_idx`.
    pub fn reorder_track(&mut self, from_idx: usize, to_idx: usize) -> bool {
        if from_idx >= self.tracks.len() || to_idx >= self.tracks.len() || from_idx == to_idx {
            return false;
        }
        let track = self.tracks.remove(from_idx);
        self.tracks.insert(to_idx, track);
        true
    }

    /// Lookup any track (Audio, MIDI, Return, or Master) by ID.
    pub fn track(&self, id: TrackId) -> Option<&Track> {
        if id == Self::MASTER_ID {
            return Some(&self.master);
        }
        self.tracks
            .iter()
            .find(|t| t.id == id)
            .or_else(|| self.returns.iter().find(|r| r.id == id))
    }

    /// Mutable lookup for any track (Audio, MIDI, Return, or Master) by ID.
    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        if id == Self::MASTER_ID {
            return Some(&mut self.master);
        }
        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
            return Some(t);
        }
        self.returns.iter_mut().find(|r| r.id == id)
    }

    pub fn add_clip(
        &mut self,
        track_id: TrackId,
        name: impl Into<String>,
        start_beat: f64,
        length_beats: f64,
        kind: ClipKind,
    ) -> Option<ClipId> {
        let clip_id = ClipId(self.alloc_id());
        let track = self.tracks.iter_mut().find(|t| t.id == track_id)?;
        let color = track.color;
        let len = length_beats.max(0.25);
        track.clips.push(Clip {
            id: clip_id,
            name: name.into(),
            start_beat: start_beat.max(0.0),
            length_beats: len,
            loop_length_beats: len,
            color,
            kind,
        });
        self.selected_track = track_id;
        self.selected_clip = Some((track_id, clip_id));
        Some(clip_id)
    }

    pub fn clip(&self, track_id: TrackId, clip_id: ClipId) -> Option<&Clip> {
        self.tracks
            .iter()
            .find(|t| t.id == track_id)?
            .clips
            .iter()
            .find(|c| c.id == clip_id)
    }

    pub fn clip_mut(&mut self, track_id: TrackId, clip_id: ClipId) -> Option<&mut Clip> {
        self.tracks
            .iter_mut()
            .find(|t| t.id == track_id)?
            .clips
            .iter_mut()
            .find(|c| c.id == clip_id)
    }

    pub fn remove_clip(&mut self, track_id: TrackId, clip_id: ClipId) -> bool {
        if let Some(track) = self.tracks.iter_mut().find(|t| t.id == track_id) {
            let before = track.clips.len();
            track.clips.retain(|c| c.id != clip_id);
            if track.clips.len() != before {
                if self.selected_clip == Some((track_id, clip_id)) {
                    self.selected_clip = None;
                }
                return true;
            }
        }
        false
    }

    pub fn move_clip(&mut self, track_id: TrackId, clip_id: ClipId, new_start_beat: f64) -> bool {
        if let Some(clip) = self.clip_mut(track_id, clip_id) {
            clip.start_beat = new_start_beat.max(0.0);
            return true;
        }
        false
    }

    /// Resize a clip's arrangement start and/or length (preserves `loop_length_beats` so
    /// extending `length_beats` past `loop_length_beats` loops the clip).
    pub fn resize_clip(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        new_start_beat: f64,
        new_length_beats: f64,
    ) -> bool {
        if let Some(clip) = self.clip_mut(track_id, clip_id) {
            clip.start_beat = new_start_beat.max(0.0);
            clip.length_beats = new_length_beats.max(0.25);
            return true;
        }
        false
    }

    pub fn add_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note: MidiNote,
    ) -> Option<usize> {
        let clip = self.clip_mut(track_id, clip_id)?;
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return None;
        };
        let sanitized = MidiNote {
            pitch: note.pitch.min(127),
            velocity: note.velocity.clamp(1, 127),
            start_beat: note.start_beat.max(0.0),
            duration_beats: note.duration_beats.max(0.0625),
        };
        midi.notes.push(sanitized);
        Some(midi.notes.len() - 1)
    }

    pub fn remove_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
    ) -> bool {
        let Some(clip) = self.clip_mut(track_id, clip_id) else {
            return false;
        };
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return false;
        };
        if note_idx < midi.notes.len() {
            midi.notes.remove(note_idx);
            return true;
        }
        false
    }

    pub fn update_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        pitch: u8,
        start_beat: f64,
        duration_beats: f64,
    ) -> bool {
        let Some(clip) = self.clip_mut(track_id, clip_id) else {
            return false;
        };
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return false;
        };
        let Some(note) = midi.notes.get_mut(note_idx) else {
            return false;
        };
        note.pitch = pitch.min(127);
        note.start_beat = start_beat.max(0.0);
        note.duration_beats = duration_beats.max(0.0625);
        true
    }

    pub fn add_device(&mut self, track_id: TrackId, descriptor: PluginDescriptor) -> Option<DeviceId> {
        let device_id = DeviceId(self.alloc_id());
        let track = self.track_mut(track_id)?;
        track.devices.push(DeviceSlot {
            id: device_id,
            name: descriptor.name.clone(),
            format: descriptor.format,
            descriptor,
            bypassed: false,
            editor_open: false,
        });
        Some(device_id)
    }

    pub fn remove_device(&mut self, track_id: TrackId, device_id: DeviceId) -> bool {
        if let Some(track) = self.track_mut(track_id) {
            let before = track.devices.len();
            track.devices.retain(|d| d.id != device_id);
            return track.devices.len() != before;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_cannot_be_deleted() {
        let mut p = Project::new_default(48_000);
        assert!(!p.remove_track(Project::MASTER_ID));
        assert_eq!(p.master.kind, TrackKind::Master);
    }

    #[test]
    fn return_add_and_remove_syncs_track_sends() {
        let mut p = Project::new_default(48_000);
        assert_eq!(p.returns.len(), 2);
        assert_eq!(p.tracks[0].sends.len(), 2);

        let r3 = p.add_return(Some("C Chorus".into()));
        assert_eq!(p.tracks[0].sends.len(), 3);

        assert!(p.remove_track(r3));
        assert_eq!(p.returns.len(), 2);
        assert_eq!(p.tracks[0].sends.len(), 2);
    }

    #[test]
    fn reorder_tracks_preserves_order() {
        let mut p = Project::new_default(48_000);
        let first = p.tracks[0].id;
        let second = p.tracks[1].id;
        assert!(p.reorder_track(0, 1));
        assert_eq!(p.tracks[0].id, second);
        assert_eq!(p.tracks[1].id, first);
    }

    #[test]
    fn clip_selection_resize_and_midi_edits() {
        let mut p = Project::new_default(48_000);
        let midi_tid = p.tracks[0].id;
        let cid = p
            .add_clip(
                midi_tid,
                "Pattern",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip { notes: Vec::new() }),
            )
            .unwrap();
        assert_eq!(p.selected_clip, Some((midi_tid, cid)));
        assert_eq!(p.clip(midi_tid, cid).unwrap().loop_length_beats, 4.0);

        // Extending length_beats preserves loop_length_beats for looping.
        assert!(p.resize_clip(midi_tid, cid, 0.0, 12.0));
        let clip = p.clip(midi_tid, cid).unwrap();
        assert_eq!(clip.length_beats, 12.0);
        assert_eq!(clip.loop_length_beats, 4.0);

        // MIDI note CRUD.
        let idx = p
            .add_midi_note(
                midi_tid,
                cid,
                MidiNote {
                    pitch: 60,
                    velocity: 100,
                    start_beat: 0.5,
                    duration_beats: 1.0,
                },
            )
            .unwrap();
        assert_eq!(idx, 0);
        assert!(p.update_midi_note(midi_tid, cid, 0, 64, 1.0, 1.5));
        assert!(p.remove_midi_note(midi_tid, cid, 0));

        // Removing clip clears selected_clip.
        assert!(p.remove_clip(midi_tid, cid));
        assert_eq!(p.selected_clip, None);
    }
}
