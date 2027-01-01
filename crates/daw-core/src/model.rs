//! Arrangement-only DAW domain model (Tracks, Returns, Master, Clips, Devices).

use std::collections::BTreeSet;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use crate::audio::AudioBuffer;
use crate::audio_files::{AudioFileId, AudioFiles};
use crate::automation::{AutomationLane, AutomationTarget, MixerParam, move_automation_ranges};
use crate::device_controls::DeviceControl;
use crate::expression::{ExpressionKind, ExpressionPoint, NoteExpression};
use crate::plugin::{PluginDescriptor, PluginFormat};
use crate::reorder::{moved_by_one, moved_into_gap, reorder};
use crate::time::{DEFAULT_BEATS_PER_BAR, DEFAULT_BPM, MIN_LENGTH_BEATS};
use crate::warp::{
    RenderCacheKey, WarpMap, WarpSettings, default_clip_gain, sanitize_clip_gain,
    sanitize_transpose_semitones,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TrackId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ClipId(pub u64);

/// Where a note is: its clip, and its index there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NoteKey {
    pub track_id: TrackId,
    pub clip_id: ClipId,
    pub index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub u64);

/// Track kind in our Ableton-inspired DAW.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackKind {
    Audio,
    Midi,
    Return,
    /// Singleton Master track — cannot be added or deleted.
    Master,
}

/// Ableton-inspired pastel/vibrant track header colors (0xRRGGBB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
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

#[inline]
pub const fn default_note_probability() -> f32 {
    1.0
}

#[inline]
pub fn sanitize_note_probability(p: f32) -> f32 {
    if p.is_finite() {
        p.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

pub const DEFAULT_RELEASE_VELOCITY: u8 = 64;

fn default_release_velocity() -> u8 {
    DEFAULT_RELEASE_VELOCITY
}

fn is_default_release_velocity(velocity: &u8) -> bool {
    *velocity == DEFAULT_RELEASE_VELOCITY
}

/// A single MIDI note inside a `MidiClip`, positioned relative to the clip start (in beats).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiNote {
    pub pitch: u8,
    pub velocity: u8,
    pub start_beat: f64,
    pub duration_beats: f64,
    /// Trigger probability in `0.0..=1.0` (default `1.0` = 100%).
    #[serde(default = "default_note_probability")]
    pub probability: f32,
    /// How fast the key is let go, `0..=127`. Like `expression`, only sent by tracks with MPE.
    #[serde(
        default = "default_release_velocity",
        skip_serializing_if = "is_default_release_velocity"
    )]
    pub release_velocity: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<Arc<NoteExpression>>,
}

impl Default for MidiNote {
    fn default() -> Self {
        Self::new(60, 100, 0.0, 1.0)
    }
}

impl MidiNote {
    #[inline]
    pub const fn new(pitch: u8, velocity: u8, start_beat: f64, duration_beats: f64) -> Self {
        Self {
            pitch,
            velocity,
            start_beat,
            duration_beats,
            probability: 1.0,
            release_velocity: DEFAULT_RELEASE_VELOCITY,
            expression: None,
        }
    }

    pub fn end_beat(&self) -> f64 {
        self.start_beat + self.duration_beats
    }

    pub fn expression_points(&self, kind: ExpressionKind) -> &[ExpressionPoint] {
        self.expression.as_deref().map_or(&[], |expression| expression.points(kind))
    }

    pub fn expression_at(&self, kind: ExpressionKind, beat: f64) -> f32 {
        self.expression.as_deref().map_or(kind.neutral(), |e| e.value_at(kind, beat))
    }

    /// Whether it sounds different with MPE.
    fn needs_mpe(&self) -> bool {
        self.expression.is_some() || !is_default_release_velocity(&self.release_velocity)
    }

    /// Change the expression with `edit`, starting from none if there is none.
    pub fn edit_expression<R>(&mut self, edit: impl FnOnce(&mut NoteExpression) -> R) -> R {
        let result = edit(Arc::make_mut(self.expression.get_or_insert_default()));
        self.expression.take_if(|expression| expression.is_empty());
        result
    }

    /// Move the start alone. Expression stays where it is in time.
    pub fn set_start(&mut self, start_beat: f64, duration_beats: f64) {
        let shift = self.start_beat - start_beat;
        if self.expression.is_some() && shift != 0.0 {
            self.edit_expression(|expression| expression.shift(shift));
        }
        (self.start_beat, self.duration_beats) = (start_beat, duration_beats);
    }

    /// Change the length, and stretch expression with it.
    pub fn stretch_to(&mut self, duration_beats: f64) {
        let factor = duration_beats / self.duration_beats;
        if self.expression.is_some() && factor != 1.0 && factor.is_finite() {
            self.edit_expression(|expression| expression.scale(factor));
        }
        self.duration_beats = duration_beats;
    }

    /// Expression of the part `from..to`, in beats from the start of the note. It is only cut
    /// where the note is.
    fn expression_between(&self, from: f64, to: f64) -> Option<Arc<NoteExpression>> {
        let mut part = self.clone();
        if part.expression.is_some() && (from > 0.0 || to < self.duration_beats - 1e-9) {
            part.edit_expression(|expression| {
                if to < self.duration_beats - 1e-9 {
                    expression.cut_end(to);
                }
                if from > 0.0 {
                    expression.cut_start(from);
                    expression.shift(-from);
                }
            });
        }
        part.expression
    }

    /// Grow by a note of the same pitch that starts where this one ends.
    fn append(&mut self, next: &Self) {
        if self.expression.is_some() || next.expression.is_some() {
            let neutral = NoteExpression::default();
            let end = self.duration_beats;
            self.edit_expression(|expression| {
                expression.append(end, next.expression.as_deref().unwrap_or(&neutral));
            });
        }
        self.duration_beats = next.end_beat().max(self.end_beat()) - self.start_beat;
        self.release_velocity = next.release_velocity;
    }

    fn sanitized(self) -> Self {
        Self {
            pitch: self.pitch.min(127),
            velocity: self.velocity.clamp(1, 127),
            start_beat: self.start_beat.max(0.0),
            duration_beats: self.duration_beats.max(MIN_LENGTH_BEATS),
            probability: sanitize_note_probability(self.probability),
            release_velocity: self.release_velocity.min(127),
            expression: self.expression,
        }
    }
}

static NEXT_NOTES_ID: AtomicU64 = AtomicU64::new(1);

fn alloc_notes_id() -> u64 {
    NEXT_NOTES_ID.fetch_add(1, Ordering::Relaxed)
}

/// Cached pitch bounds and start-beat-sorted slice for a `SharedNotes` buffer.
#[derive(Debug, Clone)]
pub struct MidiNoteStats {
    pub min_pitch: u8,
    pub max_pitch: u8,
    pub max_duration_beats: f64,
    /// Whether any note has expression, which only MPE sends.
    pub needs_mpe: bool,
    pub sorted: Arc<[MidiNote]>,
}

fn compute_note_stats(notes: &[MidiNote]) -> MidiNoteStats {
    if notes.is_empty() {
        return MidiNoteStats {
            min_pitch: 127,
            max_pitch: 0,
            max_duration_beats: 0.0,
            needs_mpe: false,
            sorted: Arc::from([]),
        };
    }
    let mut min_pitch = 127u8;
    let mut max_pitch = 0u8;
    let mut max_duration_beats = 0.0f64;
    for n in notes {
        min_pitch = min_pitch.min(n.pitch);
        max_pitch = max_pitch.max(n.pitch);
        max_duration_beats = max_duration_beats.max(n.duration_beats);
    }
    let mut sorted = notes.to_vec();
    sorted.sort_by(|a, b| {
        a.start_beat
            .total_cmp(&b.start_beat)
            .then_with(|| a.pitch.cmp(&b.pitch))
    });
    MidiNoteStats {
        min_pitch,
        max_pitch,
        max_duration_beats,
        needs_mpe: notes.iter().any(MidiNote::needs_mpe),
        sorted: Arc::from(sorted),
    }
}

#[derive(Debug)]
struct NotesInner {
    id: u64,
    notes: Vec<MidiNote>,
    stats: OnceLock<MidiNoteStats>,
}

/// Copy-on-write shared MIDI note collection (`O(1)` clone) with lazily computed
/// sorted index & pitch bounds (`OnceLock`). Transparently serializes as `Vec<MidiNote>`.
#[derive(Debug, Clone)]
pub struct SharedNotes(Arc<NotesInner>);

impl SharedNotes {
    pub fn new(notes: Vec<MidiNote>) -> Self {
        Self(Arc::new(NotesInner {
            id: alloc_notes_id(),
            notes,
            stats: OnceLock::new(),
        }))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn len(&self) -> usize {
        self.0.notes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.notes.is_empty()
    }

    pub fn as_slice(&self) -> &[MidiNote] {
        &self.0.notes
    }

    pub fn iter(&self) -> std::slice::Iter<'_, MidiNote> {
        self.0.notes.iter()
    }

    /// Copy-on-write mutable access; invalidates cached stats and bumps the buffer ID.
    pub fn make_mut(&mut self) -> &mut Vec<MidiNote> {
        if Arc::get_mut(&mut self.0).is_none() {
            self.0 = Arc::new(NotesInner {
                id: alloc_notes_id(),
                notes: self.0.notes.clone(),
                stats: OnceLock::new(),
            });
        }
        let inner = Arc::get_mut(&mut self.0).expect("unique SharedNotes");
        inner.id = alloc_notes_id();
        inner.stats = OnceLock::new();
        &mut inner.notes
    }

    pub fn push(&mut self, note: MidiNote) {
        self.make_mut().push(note);
    }

    pub fn remove(&mut self, idx: usize) -> MidiNote {
        self.make_mut().remove(idx)
    }

    pub fn get_mut(&mut self, idx: usize) -> Option<&mut MidiNote> {
        self.make_mut().get_mut(idx)
    }

    pub fn retain<F: FnMut(&MidiNote) -> bool>(&mut self, f: F) {
        self.make_mut().retain(f);
    }

    pub fn clear(&mut self) {
        self.make_mut().clear();
    }

    pub fn stats(&self) -> &MidiNoteStats {
        self.0.stats.get_or_init(|| compute_note_stats(&self.0.notes))
    }

    pub fn sorted(&self) -> &[MidiNote] {
        &self.stats().sorted
    }

    /// Pre-populate `OnceLock` stats on the UI thread before sending to the RT audio thread.
    pub fn ensure_stats(&self) {
        let _ = self.stats();
    }
}

impl Default for SharedNotes {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl From<Vec<MidiNote>> for SharedNotes {
    fn from(notes: Vec<MidiNote>) -> Self {
        Self::new(notes)
    }
}

impl PartialEq for SharedNotes {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.notes == other.0.notes
    }
}

impl Deref for SharedNotes {
    type Target = [MidiNote];

    fn deref(&self) -> &[MidiNote] {
        &self.0.notes
    }
}

impl<'a> IntoIterator for &'a SharedNotes {
    type Item = &'a MidiNote;
    type IntoIter = std::slice::Iter<'a, MidiNote>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.notes.iter()
    }
}

impl Serialize for SharedNotes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.notes.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SharedNotes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let notes = Vec::<MidiNote>::deserialize(deserializer)?;
        Ok(Self::new(notes))
    }
}

/// An audio clip on an Audio track.
#[derive(Debug, Clone)]
pub struct AudioClip {
    /// Immutable decoded source audio buffer.
    pub source: Arc<AudioBuffer>,
    /// Engine-rate, warped/transposed playback buffer read by the real-time audio thread.
    /// Identical (`Arc::ptr_eq`) to `source` when no offline processing is needed.
    pub buffer: Arc<AudioBuffer>,
    pub file_name: String,
    /// Identifies `source`. Its place on disk, if it has one, is in [`Project::audio_files`].
    pub file: AudioFileId,
    /// Trim offset into `source` in seconds (authoritative when `warp.enabled == false`).
    pub offset_secs: f64,
    /// Trim offset in clip-local beats (authoritative when `warp.enabled == true`).
    pub offset_beats: f64,
    /// Linear clip gain (`1.0` = `0.0 dB`, up to `+24 dB`), applied directly on the audio thread.
    pub gain: f32,
    /// Pitch transposition in semitones (`-48.0..=+48.0`, default `0.0`).
    pub transpose_semitones: f32,
    /// Ableton-modeled warping settings (toggle, mode, Seg. BPM, warp markers).
    pub warp: WarpSettings,
}

impl AudioClip {
    /// Create a new unwarped `AudioClip` at unity gain and zero pitch shift. Audio without a
    /// `file` gets one when the project is saved.
    pub fn new(
        source: Arc<AudioBuffer>,
        file_name: String,
        file: Option<AudioFileId>,
    ) -> Self {
        Self {
            buffer: Arc::clone(&source),
            source,
            file_name,
            file: file.unwrap_or_else(AudioFileId::random),
            offset_secs: 0.0,
            offset_beats: 0.0,
            gain: default_clip_gain(),
            transpose_semitones: 0.0,
            warp: WarpSettings::default(),
        }
    }

    /// Whether the file was missing when the project was opened.
    pub fn is_missing(&self) -> bool {
        self.source.frame_count() == 0
    }

    /// Give a clip whose file was missing its audio.
    pub fn locate(&mut self, source: Arc<AudioBuffer>) {
        self.source = source;
        self.drop_render();
        let duration = self.source.duration_secs();
        self.warp.sanitize(duration);
        if self.warp.enabled {
            self.warp.ensure_default_markers(duration);
        }
    }

    /// Let go of the rendered playback buffer, which can be rendered again from `source`.
    pub fn drop_render(&mut self) {
        self.buffer = Arc::clone(&self.source);
    }

    /// Build a [`WarpMap`] for this clip's immutable source duration.
    pub fn warp_map(&self) -> WarpMap {
        WarpMap::from_settings(&self.warp, self.source.duration_secs())
    }

    /// Playback trim offset in seconds into `self.buffer` at `project_bpm`.
    /// When `warp.enabled == true`, may be negative if `offset_beats < warp.start_beat`
    /// (indicating leading silence before the audio buffer begins).
    /// Allocation-free so it is safe to call from the real-time audio callback.
    #[inline]
    pub fn playback_offset_secs(&self, project_bpm: f64) -> f64 {
        if self.warp.enabled {
            let start_beat = self.warp.start_beat(self.source.duration_secs());
            let rel_beats = self.offset_beats - start_beat;
            rel_beats * 60.0 / project_bpm.max(1.0)
        } else {
            let st = self.effective_transpose_semitones();
            if st.abs() < 1e-6 {
                return self.offset_secs.max(0.0);
            }
            let pitch_factor = (st as f64 / 12.0).exp2();
            (self.offset_secs.max(0.0) / pitch_factor).max(0.0)
        }
    }

    /// Clip Region start position in Clip Detail timeline beats (from beat `0.0` = `1.1.1`).
    #[inline]
    pub fn region_start_beat(&self, project_bpm: f64) -> f64 {
        if self.warp.enabled {
            self.offset_beats.max(0.0)
        } else {
            let bpm = project_bpm.max(1.0);
            self.playback_offset_secs(bpm).max(0.0) * bpm / 60.0
        }
    }

    /// Clip Region start position in timeline seconds from beat `0.0`.
    #[inline]
    pub fn region_start_secs(&self, project_bpm: f64) -> f64 {
        if self.warp.enabled {
            self.offset_beats.max(0.0) * 60.0 / project_bpm.max(1.0)
        } else {
            self.playback_offset_secs(project_bpm).max(0.0)
        }
    }

    /// End of the audio waveform in Clip Detail timeline beats (from beat `0.0`).
    pub fn timeline_end_beat(&self, project_bpm: f64) -> f64 {
        if self.warp.enabled {
            self.warp_map().end_beat().max(0.0)
        } else {
            self.buffer.duration_secs() * project_bpm.max(1.0) / 60.0
        }
    }

    /// End of the audio waveform in timeline seconds from beat `0.0`.
    pub fn timeline_duration_secs(&self, project_bpm: f64) -> f64 {
        if self.warp.enabled {
            self.warp_map().end_beat().max(0.0) * 60.0 / project_bpm.max(1.0)
        } else {
            self.buffer.duration_secs()
        }
    }

    /// Expected duration in seconds of `self.buffer` at `project_bpm`.
    pub fn playback_duration_secs(&self, project_bpm: f64) -> f64 {
        if self.warp.enabled {
            self.warp_map().total_beats() * 60.0 / project_bpm.max(1.0)
        } else {
            self.buffer.duration_secs()
        }
    }

    /// True when offline rendering (SRC, warping, or pitch transposition) is required
    /// instead of playing `self.source` directly at 1:1.
    #[inline]
    pub fn needs_render(&self, engine_sr: u32) -> bool {
        if self.source.frame_count() == 0 {
            return false;
        }
        let sr_mismatch = engine_sr > 0 && self.source.sample_rate != engine_sr;
        let pitched = (!self.warp.enabled || !self.warp.mode.is_repitch())
            && self.transpose_semitones.abs() > 1e-3;
        self.warp.enabled || sr_mismatch || pitched
    }

    /// Identifies the audio that the current settings ask for.
    pub fn cache_key(&self, engine_sr: u32, project_bpm: f64) -> RenderCacheKey {
        RenderCacheKey::build(
            self.file,
            self.source.file_version,
            engine_sr,
            &self.warp,
            project_bpm,
            self.transpose_semitones,
        )
    }

    /// Toggle warping on/off, converting between `offset_secs` and `offset_beats` cleanly
    /// and preserving existing warp markers.
    pub fn set_warp_enabled(&mut self, enabled: bool, project_bpm: f64) -> bool {
        if self.warp.enabled == enabled {
            return false;
        }
        if enabled {
            if self.warp.markers.is_empty() {
                if (self.warp.seg_bpm - DEFAULT_BPM).abs() < 1e-6 {
                    self.warp.seg_bpm = project_bpm.clamp(
                        crate::warp::MIN_SEG_BPM,
                        crate::warp::MAX_SEG_BPM,
                    );
                }
                // Ableton Live default: anchor clip Start (0.0 -> 0.0) and End (dur -> total_beats).
                self.warp.ensure_default_markers(self.source.duration_secs());
            }
            let map = self.warp_map();
            self.offset_beats = map.source_sec_to_beat(self.offset_secs.max(0.0));
            self.warp.enabled = true;
        } else {
            let map = self.warp_map();
            self.offset_secs = map.beat_to_source_sec(self.offset_beats);
            self.warp.enabled = false;
        }
        true
    }

    /// Effective linear gain clamped to valid bounds.
    #[inline]
    pub fn effective_gain(&self) -> f32 {
        sanitize_clip_gain(self.gain)
    }

    /// Effective pitch shift in semitones (`0.0` in `Re-Pitch` mode).
    #[inline]
    pub fn effective_transpose_semitones(&self) -> f32 {
        if self.warp.enabled && self.warp.mode.is_repitch() {
            0.0
        } else {
            sanitize_transpose_semitones(self.transpose_semitones)
        }
    }
}

/// The name of a MIDI clip that got no other.
pub const MIDI_CLIP_NAME: &str = "MIDI Clip";

/// A MIDI clip on a MIDI track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiClip {
    pub notes: SharedNotes,
    /// Start offset of the active Clip Region into `notes` in beats.
    #[serde(default)]
    pub offset_beats: f64,
}

impl MidiClip {
    pub fn new(notes: impl Into<SharedNotes>) -> Self {
        Self {
            notes: notes.into(),
            offset_beats: 0.0,
        }
    }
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
    /// Length of the Clip Span: what the clip takes up of the arrangement, in beats. Independent of
    /// `loop_length_beats`, which it may exceed when looped.
    pub length_beats: f64,
    /// Length of the Clip Region in beats. Playback and visuals repeat every `loop_length_beats`.
    pub loop_length_beats: f64,
    /// Beats of the first pass that are cut off at the start of the clip, less than
    /// `loop_length_beats`. The region keeps them, so that the clip can be extended again.
    pub cut_beats: f64,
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
    /// Parameters on the card of the device, in order. `None` until the user picks some, which
    /// shows [`automatic_controls`](crate::automatic_controls).
    #[serde(default)]
    pub controls: Option<Vec<DeviceControl>>,
    /// Show the waveform of what the device puts out on its card.
    #[serde(default)]
    pub has_scope: bool,
}

/// Input monitoring mode for Audio and MIDI tracks (Ableton Live model).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MonitorMode {
    /// Always monitor incoming input (muting clip playback on this track).
    In,
    /// Monitor incoming input when the track is armed; plays back clips unless actively recording.
    #[default]
    Auto,
    /// Never monitor incoming input (plays back clips unless actively recording).
    Off,
}

/// Channels of a MIDI port, counted from 1.
pub const MIDI_CHANNELS: u8 = 16;

/// Hardware audio channel selection (1-based channel indices).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioChannel {
    /// Stereo pair starting at 1-based channel `first` (e.g. `Stereo(1)` => "1/2").
    Stereo(u16),
    /// Mono channel at 1-based index `ch` (e.g. `Mono(1)` => "1").
    Mono(u16),
}

impl Default for AudioChannel {
    fn default() -> Self {
        Self::Stereo(1)
    }
}

impl AudioChannel {
    pub fn label(self) -> String {
        match self {
            Self::Stereo(ch) => format!("{}/{}", ch, ch + 1),
            Self::Mono(ch) => format!("{ch}"),
        }
    }

    #[inline]
    pub fn is_stereo(self) -> bool {
        matches!(self, Self::Stereo(_))
    }
}

/// Tap point when an Audio track receives audio from another track (`AudioInputSource::Track`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TrackTapPoint {
    /// Before the source track's device chain and mixer (dry clip/input audio).
    PreFx,
    /// After the source track's device chain, before volume/pan/mute.
    PostFx,
    /// After the source track's device chain, volume fader, pan, and mute (Ableton Live default).
    #[default]
    PostMixer,
}

impl TrackTapPoint {
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PreFx => "Pre FX",
            Self::PostFx => "Post FX",
            Self::PostMixer => "Post Mixer",
        }
    }
}

/// Audio input source for an Audio track.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AudioInputSource {
    NoInput,
    #[default]
    ExtIn,
    /// A specific system audio input device by name (e.g. "MacBook Pro Microphone").
    Device(String),
    Track(TrackId),
}

/// Audio output destination for an Audio, MIDI (with instrument), Return, or Master track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AudioOutputDest {
    #[default]
    Master,
    SendsOnly,
    ExtOut,
    Track(TrackId),
}

/// MIDI input source for a MIDI track.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MidiInputSource {
    NoInput,
    #[default]
    AllIns,
    Device(String),
    Track(TrackId),
}

/// MIDI input channel filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MidiChannelFilter {
    #[default]
    All,
    /// 1-based MIDI channel (`1..=16`).
    Channel(u8),
}

impl MidiChannelFilter {
    pub fn label(self) -> String {
        match self {
            Self::All => "All Ch.".to_string(),
            Self::Channel(ch) => format!("Ch. {ch}"),
        }
    }

    /// Returns `true` if a 0-based MIDI event channel (`0..=15`) passes this filter.
    #[inline]
    pub fn matches_zero_based(self, zero_based_ch: u8) -> bool {
        match self {
            Self::All => true,
            Self::Channel(ch) => ch.saturating_sub(1) == zero_based_ch,
        }
    }
}

/// MIDI output destination for a MIDI track without an audio-generating instrument.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MidiOutputDest {
    #[default]
    NoOutput,
    Device(String),
    Track(TrackId),
}

/// Per-track routing & I/O configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackRouting {
    #[serde(default)]
    pub monitor: MonitorMode,
    #[serde(default)]
    pub audio_in: AudioInputSource,
    #[serde(default)]
    pub audio_in_channel: AudioChannel,
    #[serde(default)]
    pub audio_in_tap: TrackTapPoint,
    #[serde(default)]
    pub audio_out: AudioOutputDest,
    #[serde(default)]
    pub audio_out_channel: AudioChannel,
    #[serde(default)]
    pub midi_in: MidiInputSource,
    #[serde(default)]
    pub midi_in_channel: MidiChannelFilter,
    #[serde(default)]
    pub midi_out: MidiOutputDest,
    /// 1-based MIDI output channel (`1..=16`).
    #[serde(default = "default_midi_out_channel")]
    pub midi_out_channel: u8,
    /// Play notes on the member channels of the MPE lower zone, with their expression, and read
    /// input like that. Only of use to MIDI tracks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mpe: bool,
}

fn default_midi_out_channel() -> u8 {
    1
}

impl Default for TrackRouting {
    fn default() -> Self {
        Self::default_for(TrackKind::Audio)
    }
}

impl TrackRouting {
    pub fn default_for(kind: TrackKind) -> Self {
        match kind {
            TrackKind::Audio => Self {
                monitor: MonitorMode::Auto,
                audio_in: AudioInputSource::ExtIn,
                audio_in_channel: AudioChannel::Stereo(1),
                audio_in_tap: TrackTapPoint::PostMixer,
                audio_out: AudioOutputDest::Master,
                audio_out_channel: AudioChannel::Stereo(1),
                midi_in: MidiInputSource::NoInput,
                midi_in_channel: MidiChannelFilter::All,
                midi_out: MidiOutputDest::NoOutput,
                midi_out_channel: 1,
                mpe: false,
            },
            TrackKind::Midi => Self {
                monitor: MonitorMode::Auto,
                audio_in: AudioInputSource::NoInput,
                audio_in_channel: AudioChannel::Stereo(1),
                audio_in_tap: TrackTapPoint::PostMixer,
                audio_out: AudioOutputDest::Master,
                audio_out_channel: AudioChannel::Stereo(1),
                midi_in: MidiInputSource::AllIns,
                midi_in_channel: MidiChannelFilter::All,
                midi_out: MidiOutputDest::NoOutput,
                midi_out_channel: 1,
                mpe: false,
            },
            TrackKind::Return => Self {
                monitor: MonitorMode::Off,
                audio_in: AudioInputSource::NoInput,
                audio_in_channel: AudioChannel::Stereo(1),
                audio_in_tap: TrackTapPoint::PostMixer,
                audio_out: AudioOutputDest::Master,
                audio_out_channel: AudioChannel::Stereo(1),
                midi_in: MidiInputSource::NoInput,
                midi_in_channel: MidiChannelFilter::All,
                midi_out: MidiOutputDest::NoOutput,
                midi_out_channel: 1,
                mpe: false,
            },
            TrackKind::Master => Self {
                monitor: MonitorMode::Off,
                audio_in: AudioInputSource::NoInput,
                audio_in_channel: AudioChannel::Stereo(1),
                audio_in_tap: TrackTapPoint::PostMixer,
                audio_out: AudioOutputDest::ExtOut,
                audio_out_channel: AudioChannel::Stereo(1),
                midi_in: MidiInputSource::NoInput,
                midi_in_channel: MidiChannelFilter::All,
                midi_out: MidiOutputDest::NoOutput,
                midi_out_channel: 1,
                mpe: false,
            },
        }
    }

    /// Returns `true` if this track has an active input source (controls Monitor visibility).
    #[inline]
    pub fn has_input(&self, kind: TrackKind) -> bool {
        match kind {
            TrackKind::Audio => self.audio_in != AudioInputSource::NoInput,
            TrackKind::Midi => self.midi_in != MidiInputSource::NoInput,
            TrackKind::Return | TrackKind::Master => false,
        }
    }

    /// Clear any references to a deleted track ID.
    /// Whether it leads to or from a track.
    pub fn refers_to(&self, id: TrackId) -> bool {
        self.audio_in == AudioInputSource::Track(id)
            || self.audio_out == AudioOutputDest::Track(id)
            || self.midi_in == MidiInputSource::Track(id)
            || self.midi_out == MidiOutputDest::Track(id)
    }

    pub fn clear_references_to(&mut self, deleted_id: TrackId) {
        if self.audio_in == AudioInputSource::Track(deleted_id) {
            self.audio_in = AudioInputSource::NoInput;
        }
        if self.audio_out == AudioOutputDest::Track(deleted_id) {
            self.audio_out = AudioOutputDest::Master;
        }
        if self.midi_in == MidiInputSource::Track(deleted_id) {
            self.midi_in = MidiInputSource::NoInput;
        }
        if self.midi_out == MidiOutputDest::Track(deleted_id) {
            self.midi_out = MidiOutputDest::NoOutput;
        }
    }
}

/// Convert a zero-based Return track index into its letter label (`0 -> "A"`, `25 -> "Z"`, `26 -> "AA"`).
pub fn return_track_letter(mut index: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (index % 26) as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// A track (Audio, MIDI, Return, or Master).
#[derive(Debug, Clone)]
pub struct Track {
    pub id: TrackId,
    pub name: String,
    pub kind: TrackKind,
    pub color: TrackColor,
    /// Linear gain (`0.0..=1.5`, default `1.0` = 0.0 dB unity).
    pub volume: f32,
    /// Stereo pan (`-1.0` = hard left, `0.0` = center, `1.0` = hard right).
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
    pub armed: bool,
    pub routing: TrackRouting,
    pub clips: Vec<Clip>,
    pub sends: Vec<SendLevel>,
    pub devices: Vec<DeviceSlot>,
    /// Arrangement automation envelopes (one lane per automated parameter).
    pub automation: Vec<AutomationLane>,
    /// Whether the track is unfolded in the Arrangement to show its automation lanes.
    pub automation_expanded: bool,
    /// User-resized Arrangement main-row height in logical pixels (`None` = default height).
    pub height: Option<f32>,
    /// Whether the track is collapsed to a thin strip in the Arrangement.
    pub collapsed: bool,
}

impl Track {
    pub fn new(id: TrackId, name: impl Into<String>, kind: TrackKind, color: TrackColor) -> Self {
        Self {
            id,
            name: name.into(),
            kind,
            color,
            volume: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            armed: false,
            routing: TrackRouting::default_for(kind),
            clips: Vec::new(),
            sends: Vec::new(),
            devices: Vec::new(),
            automation: Vec::new(),
            automation_expanded: false,
            height: None,
            collapsed: false,
        }
    }

    /// Whether the track's automation lanes are shown below it in the Arrangement.
    #[inline]
    pub fn automation_lanes_visible(&self) -> bool {
        self.automation_expanded && !self.collapsed
    }

    /// Whether an envelope for `target` copied from elsewhere makes sense on this track.
    fn takes_automation(&self, target: AutomationTarget) -> bool {
        match target {
            AutomationTarget::Mixer(MixerParam::Send(to)) => {
                self.sends.iter().any(|s| s.return_id == to)
            }
            AutomationTarget::Mixer(MixerParam::Mute) => self.kind != TrackKind::Master,
            AutomationTarget::Mixer(_) => true,
            AutomationTarget::Device { .. } => false,
        }
    }

    /// Automation lane for `target`, if one exists on this track.
    #[inline]
    pub fn automation_lane(&self, target: AutomationTarget) -> Option<&AutomationLane> {
        self.automation.iter().find(|l| l.target == target)
    }

    /// Mutable automation lane for `target`, if one exists on this track.
    #[inline]
    pub fn automation_lane_mut(&mut self, target: AutomationTarget) -> Option<&mut AutomationLane> {
        self.automation.iter_mut().find(|l| l.target == target)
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
    /// Whether arrangement transport looping is enabled.
    pub loop_enabled: bool,
    /// Start position of the arrangement loop region in beats (`>= 0.0`).
    pub loop_start_beat: f64,
    /// Length of the arrangement loop region in beats (`>= MIN_LENGTH_BEATS`).
    pub loop_length_beats: f64,
    /// Ordered Audio and MIDI tracks (stacked vertically in Arrangement, left-to-right in Mixer).
    pub tracks: Vec<Track>,
    /// Ordered Return tracks (anchored at bottom of Arrangement, right of Mixer before Master).
    pub returns: Vec<Track>,
    /// Singleton Master track (always present, cannot be added or deleted).
    pub master: Track,
    /// The selected track that is shown where there is room for one, such as in the Devices Panel.
    /// Change it with [`Self::select_track`], or the others stay selected.
    pub selected_track: TrackId,
    /// Tracks selected together with that one. Part of the project so that undo selects them again.
    also_selected: BTreeSet<TrackId>,
    /// Currently selected clip `(track_id, clip_id)` displayed in the Clip Detail panel.
    pub selected_clip: Option<(TrackId, ClipId)>,
    /// Clips selected in the arrangement. Part of the project so that undo selects them again.
    pub selected_clips: BTreeSet<(TrackId, ClipId)>,
    /// Where the audio of the clips is.
    pub audio_files: AudioFiles,
    next_id: u64,
}

impl Project {
    pub const MASTER_ID: TrackId = TrackId(1);
    pub const DEFAULT_LOOP_LENGTH_BEATS: f64 = 16.0;
    pub const MIN_BPM: f64 = 30.0;
    pub const MAX_BPM: f64 = 300.0;

    pub fn new_default(sample_rate: u32) -> Self {
        let mut project = Self {
            name: "Untitled Project".to_string(),
            bpm: DEFAULT_BPM,
            beats_per_bar: DEFAULT_BEATS_PER_BAR,
            sample_rate,
            loop_enabled: false,
            loop_start_beat: 0.0,
            loop_length_beats: Self::DEFAULT_LOOP_LENGTH_BEATS,
            tracks: Vec::new(),
            returns: Vec::new(),
            master: Track::new(Self::MASTER_ID, "Master", TrackKind::Master, TrackColor::MASTER),
            selected_track: Self::MASTER_ID,
            also_selected: BTreeSet::new(),
            selected_clip: None,
            selected_clips: BTreeSet::new(),
            audio_files: AudioFiles::default(),
            next_id: 2,
        };

        // Start with 1 MIDI track, 1 Audio track, and 2 Return tracks (A Reverb, B Delay)
        // just like Ableton Live's default set.
        let t1 = project.add_track(TrackKind::Midi, Some("1 MIDI".to_string()));
        project.add_track(TrackKind::Audio, Some("2 Audio".to_string()));
        project.add_return(Some("A Reverb".to_string()));
        project.add_return(Some("B Delay".to_string()));
        project.select_track(t1);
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

    /// End position of the arrangement loop region in beats.
    #[inline]
    pub fn loop_end_beat(&self) -> f64 {
        self.loop_start_beat + self.loop_length_beats.max(MIN_LENGTH_BEATS)
    }

    /// Update the arrangement loop region by `(start_beat, length_beats)`.
    /// Returns `true` if either value changed.
    pub fn set_loop_region(&mut self, start_beat: f64, length_beats: f64) -> bool {
        if !start_beat.is_finite() || !length_beats.is_finite() {
            return false;
        }
        let next_start = start_beat.max(0.0);
        let next_len = length_beats.max(MIN_LENGTH_BEATS);
        if (next_start - self.loop_start_beat).abs() < 1e-9
            && (next_len - self.loop_length_beats).abs() < 1e-9
        {
            return false;
        }
        self.loop_start_beat = next_start;
        self.loop_length_beats = next_len;
        true
    }

    /// Update the arrangement loop region by `[start_beat, end_beat]`.
    /// Returns `true` if either value changed.
    pub fn set_loop_bounds(&mut self, start_beat: f64, end_beat: f64) -> bool {
        if !start_beat.is_finite() || !end_beat.is_finite() {
            return false;
        }
        let next_start = start_beat.max(0.0);
        let next_len = (end_beat - next_start).max(MIN_LENGTH_BEATS);
        self.set_loop_region(next_start, next_len)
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
                self.select_track(id);
                id
            }
            TrackKind::Return => self.add_return(name),
            TrackKind::Master => Self::MASTER_ID,
        }
    }

    /// Add a new Return track and append a send slot to every existing Audio/MIDI track.
    pub fn add_return(&mut self, name: Option<String>) -> TrackId {
        let id = TrackId(self.alloc_id());
        let letter = return_track_letter(self.returns.len());
        let label = name.unwrap_or_else(|| format!("{letter} Return"));
        let ret = Track::new(id, label, TrackKind::Return, TrackColor::RETURN);
        self.returns.push(ret);
        for t in &mut self.tracks {
            t.sends.push(SendLevel {
                return_id: id,
                amount: 0.0,
            });
        }
        self.select_track(id);
        id
    }

    /// Duplicate an Audio, MIDI, or Return track, placing the copy immediately after
    /// the source track with fresh track, clip, and device IDs.
    ///
    /// Returns `Some((new_track_id, device_id_map))` where `device_id_map` pairs each
    /// `(source_device_id, cloned_device_id)` so the host can clone plugin states.
    /// Returns `None` for Master or unknown track IDs.
    pub fn duplicate_track(
        &mut self,
        id: TrackId,
    ) -> Option<(TrackId, Vec<(DeviceId, DeviceId)>)> {
        if id == Self::MASTER_ID {
            return None;
        }
        if let Some(pos) = self.tracks.iter().position(|t| t.id == id) {
            let mut cloned = self.tracks[pos].clone();
            let new_id = TrackId(self.alloc_id());
            cloned.id = new_id;
            cloned.armed = false;
            for clip in &mut cloned.clips {
                clip.id = ClipId(self.alloc_id());
            }
            let mut device_map = Vec::with_capacity(cloned.devices.len());
            for dev in &mut cloned.devices {
                let old_dev_id = dev.id;
                let new_dev_id = DeviceId(self.alloc_id());
                dev.id = new_dev_id;
                device_map.push((old_dev_id, new_dev_id));
            }
            remap_automation_devices(&mut cloned.automation, &device_map);
            self.tracks.insert(pos + 1, cloned);
            self.select_track(new_id);
            self.selected_clip = None;
            return Some((new_id, device_map));
        }
        if let Some(pos) = self.returns.iter().position(|r| r.id == id) {
            let mut cloned = self.returns[pos].clone();
            let new_id = TrackId(self.alloc_id());
            cloned.id = new_id;
            cloned.armed = false;
            let mut device_map = Vec::with_capacity(cloned.devices.len());
            for dev in &mut cloned.devices {
                let old_dev_id = dev.id;
                let new_dev_id = DeviceId(self.alloc_id());
                dev.id = new_dev_id;
                device_map.push((old_dev_id, new_dev_id));
            }
            remap_automation_devices(&mut cloned.automation, &device_map);
            let insert_idx = pos + 1;
            self.returns.insert(insert_idx, cloned);
            for t in &mut self.tracks {
                let send_idx = insert_idx.min(t.sends.len());
                t.sends.insert(
                    send_idx,
                    SendLevel {
                        return_id: new_id,
                        amount: 0.0,
                    },
                );
            }
            self.select_track(new_id);
            self.selected_clip = None;
            return Some((new_id, device_map));
        }
        None
    }

    /// Delete a track or return track by ID. Returns `false` for Master (cannot be deleted).
    pub fn remove_track(&mut self, id: TrackId) -> bool {
        if id == Self::MASTER_ID {
            return false;
        }
        self.also_selected.remove(&id);
        if let Some(pos) = self.tracks.iter().position(|t| t.id == id) {
            self.tracks.remove(pos);
            for t in &mut self.tracks {
                t.routing.clear_references_to(id);
            }
            for r in &mut self.returns {
                r.routing.clear_references_to(id);
            }
            if self.selected_clip.is_some_and(|(tid, _)| tid == id) {
                self.selected_clip = None;
            }
            self.selected_clips.retain(|&(tid, _)| tid != id);
            if self.selected_track == id {
                let next = self.tracks.first().map(|t| t.id).unwrap_or(Self::MASTER_ID);
                self.select_track(next);
            }
            return true;
        }
        if let Some(pos) = self.returns.iter().position(|r| r.id == id) {
            self.returns.remove(pos);
            for t in &mut self.tracks {
                t.sends.retain(|s| s.return_id != id);
                t.automation
                    .retain(|l| l.target != AutomationTarget::Mixer(MixerParam::Send(id)));
                t.routing.clear_references_to(id);
            }
            for r in &mut self.returns {
                r.routing.clear_references_to(id);
            }
            if self.selected_track == id {
                let next = self
                    .returns
                    .first()
                    .map(|r| r.id)
                    .or_else(|| self.tracks.first().map(|t| t.id))
                    .unwrap_or(Self::MASTER_ID);
                self.select_track(next);
            }
            return true;
        }
        false
    }

    /// The tracks among which `id` can be moved, all user tracks or all Returns, and its index
    /// there. `None` for Master.
    pub fn section_of(&self, id: TrackId) -> Option<(&[Track], usize)> {
        [&self.tracks, &self.returns]
            .into_iter()
            .find_map(|section| Some((section.as_slice(), section.iter().position(|t| t.id == id)?)))
    }

    /// How much of a track goes to a return, or `None` if it has no such send.
    pub fn send_amount(&self, id: TrackId, return_id: TrackId) -> Option<f32> {
        let send = self.track(id)?.sends.iter().find(|s| s.return_id == return_id)?;
        Some(send.amount)
    }

    /// Whether [`Self::move_tracks`] would change anything.
    pub fn can_move_tracks(&self, ids: &[TrackId], gap: usize) -> bool {
        self.order_with_tracks_in_gap(ids, gap).is_some()
    }

    /// Move a track into a gap of its section, see [`Self::move_tracks`].
    pub fn move_track(&mut self, id: TrackId, gap: usize) -> bool {
        self.move_tracks(&[id], gap)
    }

    /// Move tracks into a gap of the section that the first of `ids` is in, next to each other: 0
    /// is before the first track, and the number of tracks, or more, after the last. Those of the
    /// other section stay. Returns `false` if nothing changes, and for Master.
    pub fn move_tracks(&mut self, ids: &[TrackId], gap: usize) -> bool {
        let Some((is_return, order)) = self.order_with_tracks_in_gap(ids, gap) else {
            return false;
        };
        self.reorder_section(is_return, &order);
        true
    }

    /// Move every one of `ids` one place up or down in its section, as far as there is room.
    /// Returns `false` if nothing changes.
    pub fn move_tracks_by_one(&mut self, ids: &[TrackId], up: bool) -> bool {
        let mut moved = false;
        for is_return in [false, true] {
            let section = if is_return { &self.returns } else { &self.tracks };
            let is_moved: Vec<bool> = section.iter().map(|t| ids.contains(&t.id)).collect();
            if let Some(order) = moved_by_one(&is_moved, up) {
                self.reorder_section(is_return, &order);
                moved = true;
            }
        }
        moved
    }

    /// Whether [`Self::move_tracks_by_one`] would change anything.
    pub fn can_move_tracks_by_one(&self, ids: &[TrackId], up: bool) -> bool {
        [&self.tracks, &self.returns].into_iter().any(|section| {
            let is_moved: Vec<bool> = section.iter().map(|t| ids.contains(&t.id)).collect();
            moved_by_one(&is_moved, up).is_some()
        })
    }

    fn order_with_tracks_in_gap(&self, ids: &[TrackId], gap: usize) -> Option<(bool, Vec<usize>)> {
        let (section, first) = self.section_of(*ids.first()?)?;
        let is_moved: Vec<bool> = section.iter().map(|t| ids.contains(&t.id)).collect();
        Some((section[first].kind == TrackKind::Return, moved_into_gap(&is_moved, gap)?))
    }

    fn reorder_section(&mut self, is_return: bool, order: &[usize]) {
        reorder(if is_return { &mut self.returns } else { &mut self.tracks }, order);
        if is_return {
            let place = |send: &SendLevel| self.returns.iter().position(|r| r.id == send.return_id);
            for track in &mut self.tracks {
                track.sends.sort_by_key(place);
            }
        }
    }

    /// Select one track and no other.
    pub fn select_track(&mut self, id: TrackId) {
        self.select_tracks(id, BTreeSet::new());
    }

    /// Select `shown`, which becomes [`Self::selected_track`], together with `others`.
    pub fn select_tracks(&mut self, shown: TrackId, others: BTreeSet<TrackId>) {
        self.selected_track = shown;
        self.also_selected = others;
        self.also_selected.remove(&shown);
    }

    /// Show a track, and leave the others selected if it is one of the selected ones.
    pub fn show_track(&mut self, id: TrackId) {
        let selected = self.selected_tracks().into_iter().collect();
        let others = if self.is_track_selected(id) { selected } else { BTreeSet::new() };
        self.select_tracks(id, others);
    }

    /// Select the tracks that are selected in `other`, except for those that are not here. Leaves
    /// the selection alone if the shown one is not.
    pub fn select_tracks_as_in(&mut self, other: &Self) {
        if self.track(other.selected_track).is_some() {
            let others = other.also_selected.iter().copied();
            let others = others.filter(|id| self.track(*id).is_some()).collect();
            self.select_tracks(other.selected_track, others);
        }
    }

    pub fn is_track_selected(&self, id: TrackId) -> bool {
        self.selected_track == id || self.also_selected.contains(&id)
    }

    /// The selected tracks in their order, never none.
    pub fn selected_tracks(&self) -> Vec<TrackId> {
        self.all_tracks().map(|t| t.id).filter(|id| self.is_track_selected(*id)).collect()
    }

    /// The tracks from one to the other, as they are shown, with both.
    pub fn tracks_between(&self, a: TrackId, b: TrackId) -> Vec<TrackId> {
        let ids: Vec<TrackId> = self.all_tracks().map(|t| t.id).collect();
        let place = |id| ids.iter().position(|other| *other == id);
        match (place(a), place(b)) {
            (Some(a), Some(b)) => ids[a.min(b)..=a.max(b)].to_vec(),
            _ => Vec::new(),
        }
    }

    /// The tracks that a change of `id` applies to: all selected ones if it is one of them, or else
    /// only itself.
    pub fn tracks_to_change(&self, id: TrackId) -> Vec<TrackId> {
        if self.is_track_selected(id) { self.selected_tracks() } else { vec![id] }
    }

    /// Every track: Audio and MIDI, then Returns, then Master.
    pub fn all_tracks(&self) -> impl Iterator<Item = &Track> {
        let returns_and_master = self.returns.iter().chain(std::iter::once(&self.master));
        self.tracks.iter().chain(returns_and_master)
    }

    pub fn audio_clips(&self) -> impl Iterator<Item = &AudioClip> {
        self.tracks.iter().flat_map(|t| &t.clips).filter_map(|clip| match &clip.kind {
            ClipKind::Audio(audio) => Some(audio),
            ClipKind::Midi(_) => None,
        })
    }

    /// Every audio clip with the track it is on.
    pub fn audio_clips_mut(&mut self) -> impl Iterator<Item = (TrackId, ClipId, &mut AudioClip)> {
        self.tracks.iter_mut().flat_map(|track| {
            let track_id = track.id;
            track.clips.iter_mut().filter_map(move |clip| match &mut clip.kind {
                ClipKind::Audio(audio) => Some((track_id, clip.id, audio)),
                ClipKind::Midi(_) => None,
            })
        })
    }

    /// Track holding the clip `id`.
    pub fn track_of_clip(&self, id: ClipId) -> Option<&Track> {
        self.tracks
            .iter()
            .find(|t| t.clips.iter().any(|c| c.id == id))
    }

    /// Track holding the device `id`.
    pub fn track_of_device(&self, id: DeviceId) -> Option<&Track> {
        self.all_tracks()
            .find(|t| t.devices.iter().any(|d| d.id == id))
    }

    /// End of the last clip in beats.
    pub fn content_end_beat(&self) -> f64 {
        self.tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(|c| c.start_beat + c.length_beats)
            .fold(0.0, f64::max)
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

    /// Rename an Audio, MIDI, or Return track. Returns `false` for Master, empty names,
    /// unknown IDs, or when the trimmed name is unchanged.
    pub fn rename_track(&mut self, id: TrackId, new_name: impl Into<String>) -> bool {
        if id == Self::MASTER_ID {
            return false;
        }
        let trimmed = new_name.into().trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        let Some(track) = self.track_mut(id) else {
            return false;
        };
        if track.name == trimmed {
            return false;
        }
        track.name = trimmed;
        true
    }

    /// Toggle solo on a track or return track, and with it on the tracks selected together with it,
    /// which all get the same state.
    ///
    /// - When `additive` is `false` (plain click), solo is exclusive: any other soloed tracks
    ///   or returns are un-soloed (clicking again turns solo off).
    /// - When `additive` is `true` (`Shift + Click`), the others are left alone.
    ///
    /// Returns every `(TrackId, new_soloed)` whose state changed.
    pub fn toggle_solo(&mut self, track_id: TrackId, additive: bool) -> Vec<(TrackId, bool)> {
        let together = self.tracks_to_change(track_id);
        let tracks = self.tracks.iter_mut().chain(self.returns.iter_mut());
        toggle_together(tracks, track_id, &together, additive, |t| &mut t.soloed)
    }

    /// Toggle record-arm on a user track (Audio or MIDI), like [`Self::toggle_solo`].
    ///
    /// Returns every `(TrackId, new_armed)` whose state changed.
    pub fn toggle_armed(&mut self, track_id: TrackId, additive: bool) -> Vec<(TrackId, bool)> {
        let together = self.tracks_to_change(track_id);
        toggle_together(self.tracks.iter_mut(), track_id, &together, additive, |t| &mut t.armed)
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
        let len = length_beats.max(MIN_LENGTH_BEATS);
        track.clips.push(Clip {
            id: clip_id,
            name: name.into(),
            start_beat: start_beat.max(0.0),
            length_beats: len,
            loop_length_beats: len,
            cut_beats: 0.0,
            kind,
        });
        self.select_new_clip(track_id, clip_id);
        Some(clip_id)
    }

    /// Commit a newly recorded clip onto `track_id`, trimming/splitting any existing clips
    /// overlapping `[start_beat, start_beat + length_beats]` (matching Ableton Live Arrangement Recording).
    pub fn commit_recorded_clip(
        &mut self,
        track_id: TrackId,
        name: impl Into<String>,
        start_beat: f64,
        length_beats: f64,
        kind: ClipKind,
    ) -> Option<ClipId> {
        let start = start_beat.max(0.0);
        let len = length_beats.max(MIN_LENGTH_BEATS);
        self.delete_track_range(track_id, start, start + len);
        let clip_id = ClipId(self.alloc_id());
        let track = self.tracks.iter_mut().find(|t| t.id == track_id)?;
        track.clips.push(Clip {
            id: clip_id,
            name: name.into(),
            start_beat: start,
            length_beats: len,
            loop_length_beats: len,
            cut_beats: 0.0,
            kind,
        });
        track
            .clips
            .sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        self.select_new_clip(track_id, clip_id);
        Some(clip_id)
    }

    fn select_new_clip(&mut self, track_id: TrackId, clip_id: ClipId) {
        self.select_track(track_id);
        self.selected_clip = Some((track_id, clip_id));
        self.selected_clips = [(track_id, clip_id)].into();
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

    pub fn midi_clip(&self, track_id: TrackId, clip_id: ClipId) -> Option<&MidiClip> {
        match &self.clip(track_id, clip_id)?.kind {
            ClipKind::Midi(midi) => Some(midi),
            ClipKind::Audio(_) => None,
        }
    }

    pub fn midi_clip_mut(&mut self, track_id: TrackId, clip_id: ClipId) -> Option<&mut MidiClip> {
        match &mut self.clip_mut(track_id, clip_id)?.kind {
            ClipKind::Midi(midi) => Some(midi),
            ClipKind::Audio(_) => None,
        }
    }

    pub fn midi_note(&self, key: NoteKey) -> Option<&MidiNote> {
        self.midi_clip(key.track_id, key.clip_id)?.notes.get(key.index)
    }

    /// The MIDI clips that the Piano Roll edits together: the active clip, and then the others
    /// that are selected. None if the active clip is an audio clip.
    pub fn edited_clips(&self) -> impl Iterator<Item = (TrackId, &Clip, &MidiClip)> {
        let active = self.selected_clip.filter(|&(track, clip)| self.midi_clip(track, clip).is_some());
        let others = self.selected_clips.iter().copied();
        let others = others.filter(move |&clip| active.is_some_and(|active| active != clip));
        active.into_iter().chain(others).filter_map(|(track_id, clip_id)| {
            let clip = self.clip(track_id, clip_id)?;
            Some((track_id, clip, self.midi_clip(track_id, clip_id)?))
        })
    }

    /// What the Clip Detail shows: the edited clips, or the active clip if it is an audio clip.
    pub fn detail_clips(&self) -> impl Iterator<Item = (TrackId, &Clip)> {
        let active = self.selected_clip.and_then(|(track, clip)| Some((track, self.clip(track, clip)?)));
        let audio = active.filter(|(_, clip)| matches!(clip.kind, ClipKind::Audio(_)));
        audio.into_iter().chain(self.edited_clips().map(|(track, clip, _)| (track, clip)))
    }

    pub fn remove_clip(&mut self, track_id: TrackId, clip_id: ClipId) -> bool {
        if let Some(track) = self.tracks.iter_mut().find(|t| t.id == track_id) {
            let before = track.clips.len();
            track.clips.retain(|c| c.id != clip_id);
            if track.clips.len() != before {
                self.selected_clips.remove(&(track_id, clip_id));
                if self.selected_clip == Some((track_id, clip_id)) {
                    self.selected_clip = self.selected_clips.last().copied();
                }
                return true;
            }
        }
        false
    }

    /// Put a copy of a clip in the same place, without selecting it.
    pub fn copy_clip(&mut self, track_id: TrackId, clip_id: ClipId) -> Option<ClipId> {
        let mut copy = self.clip(track_id, clip_id)?.clone();
        copy.id = ClipId(self.alloc_id());
        let id = copy.id;
        self.tracks.iter_mut().find(|t| t.id == track_id)?.clips.push(copy);
        Some(id)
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
            clip.length_beats = new_length_beats.max(MIN_LENGTH_BEATS);
            return true;
        }
        false
    }

    /// Look up an already-loaded [`AudioBuffer`] in the project matching `path`
    /// so repeated imports share one decoded buffer and peak pyramid in memory.
    pub fn find_cached_audio_buffer(&self, path: &std::path::Path) -> Option<Arc<AudioBuffer>> {
        let id = self.audio_files.id_at(path)?;
        self.audio_clips()
            .find(|audio| audio.file == id && !audio.is_missing())
            .map(|audio| Arc::clone(&audio.source))
    }

    /// Files that clips use but that could not be found, in the order of their IDs.
    pub fn missing_audio(&self) -> BTreeSet<AudioFileId> {
        self.audio_clips()
            .filter(|audio| audio.is_missing() && self.audio_files.get(audio.file).is_some())
            .map(|audio| audio.file)
            .collect()
    }

    /// Update an audio clip's active Clip Region `[region_start_secs, region_end_secs]`
    /// inside its underlying `AudioBuffer`, keeping the full buffer intact so non-active
    /// portions remain visible (greyed out) and re-editable.
    ///
    /// The clip keeps its place in the arrangement: it hides what does not fit of a longer region
    /// and repeats a shorter one.
    pub fn set_audio_clip_region(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        region_start_secs: f64,
        region_end_secs: f64,
    ) -> bool {
        let bpm = self.bpm.max(1.0);
        let Some(clip) = self.clip_mut(track_id, clip_id) else {
            return false;
        };
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return false;
        };
        let buf_dur = if audio.warp.enabled {
            audio
                .timeline_duration_secs(bpm)
                .max((audio.offset_beats.max(0.0) + clip.loop_length_beats) * 60.0 / bpm)
        } else {
            audio.playback_duration_secs(bpm)
        };
        if buf_dur <= 0.0 {
            return false;
        }
        let min_dur_secs = (0.01 * 60.0 / bpm).min(buf_dur);
        let start = region_start_secs.clamp(0.0, (buf_dur - min_dur_secs).max(0.0));
        let end = region_end_secs.clamp(start + min_dur_secs, buf_dur);
        let new_loop_beats = ((end - start) * bpm / 60.0).max(MIN_LENGTH_BEATS);

        if audio.warp.enabled {
            let map = audio.warp_map();
            let new_offset_beats = start * bpm / 60.0;
            audio.offset_beats = new_offset_beats;
            audio.offset_secs = map.beat_to_source_sec(new_offset_beats);
        } else {
            let pitch_factor =
                2.0_f64.powf(audio.effective_transpose_semitones() as f64 / 12.0);
            audio.offset_secs = start * pitch_factor;
        }
        clip.loop_length_beats = new_loop_beats;
        clip.set_cut(clip.cut_beats);
        true
    }

    /// Update the active Clip Region `[region_start_beats, region_end_beats]` inside a MIDI clip's
    /// underlying note timeline without destroying notes outside the region.
    ///
    /// The clip keeps its place in the arrangement: it hides what does not fit of a longer region
    /// and repeats a shorter one.
    pub fn set_midi_clip_region(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        region_start_beats: f64,
        region_end_beats: f64,
    ) -> bool {
        let Some(clip) = self.clip_mut(track_id, clip_id) else {
            return false;
        };
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return false;
        };
        let start = region_start_beats.max(0.0);
        let end = region_end_beats.max(start + MIN_LENGTH_BEATS);
        let new_loop_beats = (end - start).max(MIN_LENGTH_BEATS);

        midi.offset_beats = start;
        clip.loop_length_beats = new_loop_beats;
        clip.set_cut(clip.cut_beats);
        true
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
        midi.notes.push(note.sanitized());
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

    /// Put `note` in place of the one at `key`. Returns whether there is one.
    pub fn set_midi_note(&mut self, key: NoteKey, note: MidiNote) -> bool {
        let midi = self.midi_clip_mut(key.track_id, key.clip_id);
        let Some(old) = midi.and_then(|midi| midi.notes.get_mut(key.index)) else {
            return false;
        };
        *old = note.sanitized();
        true
    }

    pub fn set_midi_note_velocity(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        velocity: u8,
    ) -> bool {
        let Some(clip) = self.clip_mut(track_id, clip_id) else {
            return false;
        };
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return false;
        };
        let v = velocity.clamp(1, 127);
        if midi.notes.get(note_idx).is_none_or(|n| n.velocity == v) {
            return false;
        }
        let Some(note) = midi.notes.get_mut(note_idx) else {
            return false;
        };
        note.velocity = v;
        true
    }

    pub fn set_midi_note_probability(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        probability: f32,
    ) -> bool {
        let Some(clip) = self.clip_mut(track_id, clip_id) else {
            return false;
        };
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return false;
        };
        let p = sanitize_note_probability(probability);
        if midi
            .notes
            .get(note_idx)
            .is_none_or(|n| (n.probability - p).abs() < 1e-4)
        {
            return false;
        }
        let Some(note) = midi.notes.get_mut(note_idx) else {
            return false;
        };
        note.probability = p;
        true
    }

    pub fn set_midi_note_release_velocity(&mut self, key: NoteKey, velocity: u8) -> bool {
        let release_velocity = velocity.min(127);
        match self.midi_note(key) {
            Some(note) if note.release_velocity != release_velocity => {
                let note = MidiNote { release_velocity, ..note.clone() };
                self.set_midi_note(key, note)
            }
            _ => false,
        }
    }

    /// Add a device at the end of the chain, with `controls` on its card.
    pub fn add_device(
        &mut self,
        track_id: TrackId,
        descriptor: PluginDescriptor,
        controls: Option<Vec<DeviceControl>>,
    ) -> Option<DeviceId> {
        let device_id = DeviceId(self.alloc_id());
        let track = self.track_mut(track_id)?;
        track.devices.push(DeviceSlot {
            id: device_id,
            name: descriptor.name.clone(),
            format: descriptor.format,
            descriptor,
            bypassed: false,
            editor_open: false,
            controls,
            has_scope: false,
        });
        Some(device_id)
    }

    /// Add copies of devices to a chain, before the device at `index`. Returns the new ids.
    pub fn insert_devices(
        &mut self,
        track_id: TrackId,
        index: usize,
        devices: impl IntoIterator<Item = DeviceSlot>,
    ) -> Vec<DeviceId> {
        if self.track(track_id).is_none() {
            return Vec::new();
        }
        let copy = |slot| DeviceSlot { id: DeviceId(self.alloc_id()), editor_open: false, ..slot };
        let copies: Vec<DeviceSlot> = devices.into_iter().map(copy).collect();
        let ids = copies.iter().map(|slot| slot.id).collect();
        if let Some(track) = self.track_mut(track_id) {
            let index = index.min(track.devices.len());
            track.devices.splice(index..index, copies);
        }
        ids
    }

    /// Whether [`Self::move_devices`] would change anything.
    pub fn can_move_devices(&self, track_id: TrackId, ids: &[DeviceId], gap: usize) -> bool {
        self.order_with_devices_in_gap(track_id, ids, gap).is_some()
    }

    /// Move devices into a gap of the chain they are in, next to each other: 0 is before the first
    /// device, and the number of devices, or more, after the last. Returns `false` if nothing
    /// changes.
    pub fn move_devices(&mut self, track_id: TrackId, ids: &[DeviceId], gap: usize) -> bool {
        let order = self.order_with_devices_in_gap(track_id, ids, gap);
        let (Some(order), Some(track)) = (order, self.track_mut(track_id)) else {
            return false;
        };
        reorder(&mut track.devices, &order);
        true
    }

    fn order_with_devices_in_gap(
        &self,
        track_id: TrackId,
        ids: &[DeviceId],
        gap: usize,
    ) -> Option<Vec<usize>> {
        let devices = &self.track(track_id)?.devices;
        let is_moved: Vec<bool> = devices.iter().map(|d| ids.contains(&d.id)).collect();
        moved_into_gap(&is_moved, gap)
    }

    pub fn device_mut(&mut self, track_id: TrackId, device_id: DeviceId) -> Option<&mut DeviceSlot> {
        self.track_mut(track_id)?.devices.iter_mut().find(|d| d.id == device_id)
    }

    pub fn remove_device(&mut self, track_id: TrackId, device_id: DeviceId) -> bool {
        if let Some(track) = self.track_mut(track_id) {
            let before = track.devices.len();
            track.devices.retain(|d| d.id != device_id);
            track
                .automation
                .retain(|l| l.target.device_id() != Some(device_id));
            return track.devices.len() != before;
        }
        false
    }

    /// Add an automation lane to a track. Returns `false` if the track is unknown or
    /// already has a lane for the same target.
    pub fn add_automation_lane(&mut self, track_id: TrackId, lane: AutomationLane) -> bool {
        let Some(track) = self.track_mut(track_id) else {
            return false;
        };
        if track.automation_lane(lane.target).is_some() {
            return false;
        }
        track.automation.push(lane);
        true
    }

    /// Remove the automation lane (and its envelope) for `target` from a track.
    pub fn remove_automation_lane(&mut self, track_id: TrackId, target: AutomationTarget) -> bool {
        let Some(track) = self.track_mut(track_id) else {
            return false;
        };
        let before = track.automation.len();
        track.automation.retain(|l| l.target != target);
        track.automation.len() != before
    }

    /// Envelope sections of every active lane on `track_id` over `[start, end)`, as lanes
    /// whose points are relative to `start` (for copying alongside clips / time ranges).
    pub fn extract_track_automation(
        &self,
        track_id: TrackId,
        start: f64,
        end: f64,
    ) -> Vec<AutomationLane> {
        let Some(track) = self.track(track_id) else {
            return Vec::new();
        };
        track
            .automation
            .iter()
            .filter_map(|lane| {
                let points = lane.extract_range(start, end);
                (!points.is_empty()).then(|| AutomationLane {
                    target: lane.target,
                    param_name: lane.param_name.clone(),
                    kind: lane.kind,
                    default_value: lane.default_value,
                    points,
                })
            })
            .collect()
    }

    /// Re-place the envelope sections under `clips` that moved since `before` (automation
    /// follows its clips, like Live with "Lock Envelopes" off). `clips` names the track each clip
    /// is on now; envelopes that a new track cannot take, like those of plugins, stay behind.
    /// A clip that also got shorter takes only what it still covers. Recomputed from `before`, so
    /// repeated calls during a drag never accumulate. Returns the changed tracks.
    pub fn carry_clip_automation(
        &mut self,
        before: &Project,
        clips: &[(TrackId, ClipId)],
    ) -> Vec<TrackId> {
        // `(source track, start, length, target track, new start, envelopes)`
        let mut switched = Vec::new();
        for &(to, cid) in clips {
            let from = before.track_of_clip(cid).filter(|t| t.id != to);
            let was = from.and_then(|t| Some((t.id, before.clip(t.id, cid)?)));
            let (Some((from, was)), Some(now), Some(track)) =
                (was, self.clip(to, cid), self.track(to))
            else {
                continue;
            };
            let (start, len) = (was.start_beat, was.length_beats.min(now.length_beats));
            let mut sections = before.extract_track_automation(from, start, start + len);
            sections.retain(|lane| track.takes_automation(lane.target));
            switched.push((from, start, len, to, now.start_beat, sections));
        }

        let mut tracks: Vec<TrackId> = clips.iter().map(|&(tid, _)| tid).collect();
        tracks.extend(switched.iter().map(|&(from, ..)| from));
        tracks.sort();
        tracks.dedup();
        tracks.retain(|&tid| {
            let Some(orig) = before.track(tid) else {
                return false;
            };
            if !orig.automation.iter().any(AutomationLane::is_active) {
                return false;
            }
            let moves: Vec<(f64, f64, f64)> = clips
                .iter()
                .filter(|&&(t, _)| t == tid)
                .filter_map(|&(_, cid)| {
                    let was = before.clip(tid, cid)?;
                    let now = self.clip(tid, cid)?;
                    ((now.start_beat - was.start_beat).abs() > 1e-9).then_some((
                        was.start_beat,
                        was.length_beats.min(now.length_beats),
                        now.start_beat,
                    ))
                })
                .collect();
            let mut lanes = orig.automation.clone();
            for (_, start, len, _, _, sections) in switched.iter().filter(|s| s.0 == tid) {
                for lane in &mut lanes {
                    if sections.iter().any(|s| s.target == lane.target) {
                        lane.clear_range(*start, start + len);
                    }
                }
            }
            move_automation_ranges(&mut lanes, &moves);
            self.track_mut(tid).is_some_and(|t| {
                let changed = t.automation != lanes;
                t.automation = lanes;
                changed
            })
        });
        for (_, _, len, to, start, sections) in &switched {
            if self.paste_track_automation(*to, *start, *len, sections) && !tracks.contains(to) {
                tracks.push(*to);
            }
        }
        tracks
    }

    /// Clear every envelope of `track_id` inside `[start, end]`.
    pub fn clear_track_automation(&mut self, track_id: TrackId, start: f64, end: f64) -> bool {
        let Some(track) = self.track_mut(track_id) else {
            return false;
        };
        let mut changed = false;
        for lane in &mut track.automation {
            changed |= lane.clear_range(start, end);
        }
        changed
    }

    /// Paste envelope sections (from [`Self::extract_track_automation`]) at `at` on `track_id`.
    /// Sections go to the lane with the same target; missing mixer lanes are created, while
    /// sections for devices that are not on this track are dropped.
    pub fn paste_track_automation(
        &mut self,
        track_id: TrackId,
        at: f64,
        len: f64,
        sections: &[AutomationLane],
    ) -> bool {
        let Some(track) = self.track_mut(track_id) else {
            return false;
        };
        let mut changed = false;
        for section in sections {
            if track.automation_lane(section.target).is_none() {
                if !track.takes_automation(section.target) {
                    continue;
                }
                let AutomationTarget::Mixer(param) = section.target else {
                    continue;
                };
                let current = param.current_normalized(track);
                track.automation.push(AutomationLane {
                    target: section.target,
                    param_name: section.param_name.clone(),
                    kind: section.kind,
                    default_value: current,
                    points: Vec::new(),
                });
            }
            if let Some(lane) = track.automation_lane_mut(section.target) {
                changed |= lane.replace_range(at, len, &section.points);
            }
        }
        changed
    }

    /// Split a single clip at an absolute arrangement beat `split_beat`.
    /// Returns `Some((left_clip_id, right_clip_id))` when the split point lies strictly inside the clip.
    pub fn split_clip(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        split_beat: f64,
    ) -> Option<(ClipId, ClipId)> {
        let bpm = self.bpm.max(1.0);
        let orig = self.clip(track_id, clip_id)?.clone();
        let rel_split = split_beat - orig.start_beat;
        if rel_split <= 1e-4 || rel_split >= orig.length_beats - 1e-4 {
            return None;
        }
        let right_id = ClipId(self.alloc_id());
        let left_clip = slice_clip_segment(&orig, orig.id, 0.0, rel_split, bpm);
        let right_clip = slice_clip_segment(&orig, right_id, rel_split, orig.length_beats, bpm);

        let track = self.tracks.iter_mut().find(|t| t.id == track_id)?;
        let pos = track.clips.iter().position(|c| c.id == clip_id)?;
        track.clips[pos] = left_clip;
        track.clips.insert(pos + 1, right_clip);
        Some((clip_id, right_id))
    }

    /// Split every clip on `track_id` that strictly contains `split_beat`.
    pub fn split_track_at_beat(&mut self, track_id: TrackId, split_beat: f64) -> Vec<(ClipId, ClipId)> {
        let clip_ids: Vec<ClipId> = self
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .map(|t| {
                t.clips
                    .iter()
                    .filter(|c| {
                        split_beat > c.start_beat + 1e-4
                            && split_beat < c.start_beat + c.length_beats - 1e-4
                    })
                    .map(|c| c.id)
                    .collect()
            })
            .unwrap_or_default();

        let mut results = Vec::new();
        for cid in clip_ids {
            if let Some(pair) = self.split_clip(track_id, cid, split_beat) {
                results.push(pair);
            }
        }
        results
    }

    /// Extract sliced copies of all clips on `track_id` overlapping `(range_start, range_end)`,
    /// with each returned clip's `start_beat` shifted relative to `range_start` (`>= 0.0`).
    pub fn extract_track_range(
        &self,
        track_id: TrackId,
        range_start: f64,
        range_end: f64,
    ) -> Vec<Clip> {
        let (r0, r1) = if range_start <= range_end {
            (range_start, range_end)
        } else {
            (range_end, range_start)
        };
        if r1 - r0 <= 1e-4 {
            return Vec::new();
        }
        let bpm = self.bpm.max(1.0);
        let Some(track) = self.tracks.iter().find(|t| t.id == track_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for clip in &track.clips {
            let c0 = clip.start_beat;
            let c1 = clip.start_beat + clip.length_beats;
            let o0 = c0.max(r0);
            let o1 = c1.min(r1);
            if o1 - o0 > 1e-4 {
                let mut sliced = slice_clip_segment(clip, clip.id, o0 - c0, o1 - c0, bpm);
                sliced.start_beat = (o0 - r0).max(0.0);
                out.push(sliced);
            }
        }
        out.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        out
    }

    /// Delete/cut out the beat range `[range_start, range_end]` on `track_id`, trimming or splitting
    /// any overlapping clips so portions outside the range are preserved. Clips keep their region, so
    /// that what is cut off can be brought back.
    pub fn delete_track_range(
        &mut self,
        track_id: TrackId,
        range_start: f64,
        range_end: f64,
    ) -> bool {
        let (r0, r1) = if range_start <= range_end {
            (range_start, range_end)
        } else {
            (range_end, range_start)
        };
        if r1 - r0 <= 1e-4 {
            return false;
        }
        let Some(track_idx) = self.tracks.iter().position(|t| t.id == track_id) else {
            return false;
        };
        let orig_clips = std::mem::take(&mut self.tracks[track_idx].clips);
        let mut new_clips = Vec::with_capacity(orig_clips.len() + 1);
        let mut changed = false;

        for clip in orig_clips {
            let c0 = clip.start_beat;
            let c1 = clip.start_beat + clip.length_beats;
            if c1 <= r0 + 1e-4 || c0 >= r1 - 1e-4 {
                new_clips.push(clip);
                continue;
            }
            changed = true;
            // Left overhang before r0
            if c0 < r0 - 1e-4 {
                let mut left = clip.clone();
                left.cut_to(0.0, r0 - c0);
                new_clips.push(left);
            }
            // Right overhang after r1
            if c1 > r1 + 1e-4 {
                let mut right = clip;
                if c0 < r0 - 1e-4 {
                    right.id = ClipId(self.alloc_id());
                }
                right.cut_to(r1 - c0, c1 - c0);
                new_clips.push(right);
            }
        }

        self.tracks[track_idx].clips = new_clips;
        if let Some((sel_tid, sel_cid)) = self.selected_clip {
            if sel_tid == track_id
                && !self.tracks[track_idx].clips.iter().any(|c| c.id == sel_cid)
            {
                self.selected_clip = None;
            }
        }
        let clips = &self.tracks[track_idx].clips;
        self.selected_clips
            .retain(|&(tid, cid)| tid != track_id || clips.iter().any(|c| c.id == cid));
        changed
    }

    /// Cut out of the other clips what lies under `clips`, so that clips never overlap. Leaves
    /// `clips` and whether they are selected alone.
    pub fn clear_under_clips(&mut self, clips: &[(TrackId, ClipId)]) {
        let selected = (self.selected_clip, self.selected_clips.clone());
        let mut on_top = Vec::with_capacity(clips.len());
        for &(track_id, clip_id) in clips {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == track_id)
                && let Some(pos) = track.clips.iter().position(|c| c.id == clip_id)
            {
                on_top.push((track_id, track.clips.remove(pos)));
            }
        }
        for (track_id, clip) in &on_top {
            self.delete_track_range(*track_id, clip.start_beat, clip.start_beat + clip.length_beats);
        }
        for (track_id, clip) in on_top {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == track_id) {
                track.clips.push(clip);
            }
        }
        (self.selected_clip, self.selected_clips) = selected;
        if self.selected_clip.is_some_and(|(tid, cid)| self.clip(tid, cid).is_none()) {
            self.selected_clip = None;
        }
        let tracks = &self.tracks;
        self.selected_clips.retain(|&(track_id, clip_id)| {
            let track = tracks.iter().find(|t| t.id == track_id);
            track.is_some_and(|t| t.clips.iter().any(|c| c.id == clip_id))
        });
    }

    /// Join/consolidate all clips on `track_id` overlapping `[range_start, range_end]`
    /// into a single clip spanning `[range_start, range_end]`, preserving any portions outside the range.
    pub fn join_clips_in_range(
        &mut self,
        track_id: TrackId,
        range_start: f64,
        range_end: f64,
    ) -> Option<ClipId> {
        let (r0, r1) = if range_start <= range_end {
            (range_start, range_end)
        } else {
            (range_end, range_start)
        };
        let total_len = r1 - r0;
        if total_len <= 1e-4 {
            return None;
        }
        let bpm = self.bpm.max(1.0);
        let sample_rate = self.sample_rate.max(1);
        let track_idx = self.tracks.iter().position(|t| t.id == track_id)?;
        let track_kind = self.tracks[track_idx].kind;

        let overlapping = self.extract_track_range(track_id, r0, r1);
        if overlapping.is_empty() {
            return None;
        }

        let joined_name = overlapping[0].name.clone();
        let joined_kind = match track_kind {
            TrackKind::Midi => {
                let mut notes = Vec::new();
                for seg in &overlapping {
                    if let ClipKind::Midi(midi) = &seg.kind {
                        for n in &midi.notes {
                            let s = (seg.start_beat + n.start_beat).clamp(0.0, total_len);
                            let e = (seg.start_beat + n.start_beat + n.duration_beats)
                                .clamp(s, total_len);
                            if e - s > 1e-5 {
                                let start = seg.start_beat + n.start_beat;
                                notes.push(MidiNote {
                                    start_beat: s,
                                    duration_beats: e - s,
                                    expression: n.expression_between(s - start, e - start),
                                    ..n.clone()
                                });
                            }
                        }
                    }
                }
                notes.sort_by(|a, b| {
                    a.pitch
                        .cmp(&b.pitch)
                        .then_with(|| a.start_beat.total_cmp(&b.start_beat))
                });
                // Merge seamlessly touching same-pitch notes (e.g. from splitting and rejoining).
                let mut merged: Vec<MidiNote> = Vec::with_capacity(notes.len());
                for note in notes {
                    if let Some(prev) = merged.last_mut() {
                        if prev.pitch == note.pitch
                            && ((prev.start_beat + prev.duration_beats) - note.start_beat).abs()
                                < 1e-3
                        {
                            prev.append(&note);
                            continue;
                        }
                    }
                    merged.push(note);
                }
                merged.sort_by(|a, b| {
                    a.start_beat
                        .total_cmp(&b.start_beat)
                        .then_with(|| a.pitch.cmp(&b.pitch))
                });
                ClipKind::Midi(MidiClip::new(merged))
            }
            TrackKind::Audio => {
                let audio_clip = join_audio_segments(&overlapping, total_len, bpm, sample_rate)?;
                ClipKind::Audio(audio_clip)
            }
            TrackKind::Return | TrackKind::Master => return None,
        };

        // Remove the joined range from existing clips (preserving outside portions), then insert consolidated clip.
        self.delete_track_range(track_id, r0, r1);
        let new_id = ClipId(self.alloc_id());
        let track = &mut self.tracks[track_idx];
        track.clips.push(Clip {
            id: new_id,
            name: joined_name,
            start_beat: r0.max(0.0),
            length_beats: total_len,
            loop_length_beats: total_len,
            cut_beats: 0.0,
            kind: joined_kind,
        });
        track
            .clips
            .sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        self.select_new_clip(track_id, new_id);
        Some(new_id)
    }

    /// Join multiple selected clips on `track_id` into a single consolidated clip.
    pub fn join_selected_clips(
        &mut self,
        track_id: TrackId,
        clip_ids: &[ClipId],
    ) -> Option<ClipId> {
        let track = self.tracks.iter().find(|t| t.id == track_id)?;
        let mut min_start = f64::INFINITY;
        let mut max_end = 0.0f64;
        let mut count = 0usize;
        for c in &track.clips {
            if clip_ids.contains(&c.id) {
                min_start = min_start.min(c.start_beat);
                max_end = max_end.max(c.start_beat + c.length_beats);
                count += 1;
            }
        }
        if count < 2 || !min_start.is_finite() || max_end <= min_start + 1e-4 {
            return None;
        }
        self.join_clips_in_range(track_id, min_start, max_end)
    }
}

/// See [`Project::toggle_solo`].
fn toggle_together<'a>(
    tracks: impl Iterator<Item = &'a mut Track>,
    track_id: TrackId,
    together: &[TrackId],
    additive: bool,
    state: impl Fn(&mut Track) -> &mut bool,
) -> Vec<(TrackId, bool)> {
    let mut tracks: Vec<&mut Track> = tracks.collect();
    let Some(was_on) = tracks.iter_mut().find(|t| t.id == track_id).map(|t| *state(t)) else {
        return Vec::new();
    };
    let is_other_on = tracks.iter_mut().any(|t| !together.contains(&t.id) && *state(t));
    let on = !was_on || (!additive && is_other_on);

    let mut changes = Vec::new();
    for track in tracks {
        let is_on = *state(track);
        let next = match together.contains(&track.id) {
            true => on,
            false => is_on && additive,
        };
        if next != is_on {
            *state(track) = next;
            changes.push((track.id, next));
        }
    }
    changes
}

/// Point duplicated device automation lanes at the cloned device ids.
fn remap_automation_devices(lanes: &mut [AutomationLane], device_map: &[(DeviceId, DeviceId)]) {
    for lane in lanes {
        if let AutomationTarget::Device { device_id, .. } = &mut lane.target {
            if let Some((_, new_id)) = device_map.iter().find(|(old, _)| old == device_id) {
                *device_id = *new_id;
            }
        }
    }
}

/// A clip with just what is heard in the clip-relative beat range `[rel_start, rel_end]`, without
/// repeats. [`Clip::cut_to`] keeps the rest, as does this for audio that repeats: playing its loop
/// out would take new audio.
fn slice_clip_segment(
    clip: &Clip,
    new_id: ClipId,
    rel_start: f64,
    rel_end: f64,
    bpm: f64,
) -> Clip {
    let r0 = rel_start.clamp(0.0, clip.length_beats);
    let r1 = rel_end.clamp(r0, clip.length_beats);
    let seg_len = (r1 - r0).max(MIN_LENGTH_BEATS);
    let loop_len = clip.loop_length_beats.max(MIN_LENGTH_BEATS);
    // From the start of the first pass.
    let (p0, p1) = (clip.cut_beats + r0, clip.cut_beats + r1);

    let kind = match &clip.kind {
        ClipKind::Midi(midi) => {
            let mut notes = Vec::new();
            let timeline = clip.timeline(bpm);
            let (region_start, region_end) = (timeline.content_start, timeline.content_end());
            let first_iter = (p0 / loop_len).floor().max(0.0) as u64;
            let last_iter = (p1 / loop_len).floor().max(0.0) as u64;
            for iter in first_iter..=last_iter {
                let iter_start = (iter as f64) * loop_len - clip.cut_beats;
                let iter_end = (iter_start + loop_len).min(clip.length_beats);
                for n in &midi.notes {
                    if n.start_beat < region_start || n.start_beat >= region_end {
                        continue;
                    }
                    let ns = iter_start + (n.start_beat - region_start);
                    let ne = (ns + n.duration_beats).min(iter_end);
                    let s = ns.max(r0);
                    let e = ne.min(r1);
                    if e - s > 1e-5 {
                        notes.push(MidiNote {
                            start_beat: s - r0,
                            duration_beats: e - s,
                            expression: n.expression_between(s - ns, e - ns),
                            ..n.clone()
                        });
                    }
                }
            }
            notes.sort_by(|a, b| {
                a.start_beat
                    .total_cmp(&b.start_beat)
                    .then_with(|| a.pitch.cmp(&b.pitch))
            });
            ClipKind::Midi(MidiClip::new(notes))
        }
        ClipKind::Audio(audio) => {
            if p1 > loop_len + 1e-4 {
                let mut looped = clip.clone();
                looped.id = new_id;
                looped.cut_to(r0, r1);
                return looped;
            }
            let secs_per_beat = 60.0 / bpm.max(1.0);
            let (new_offset_secs, new_offset_beats) = if audio.warp.enabled {
                let ob = audio.offset_beats + p0;
                (audio.warp_map().beat_to_source_sec(ob), ob)
            } else {
                let pitch_factor = 2.0_f64.powf(audio.effective_transpose_semitones() as f64 / 12.0);
                (
                    audio.offset_secs + p0 * secs_per_beat * pitch_factor,
                    audio.offset_beats + p0,
                )
            };
            ClipKind::Audio(AudioClip {
                offset_secs: new_offset_secs,
                offset_beats: new_offset_beats,
                ..audio.clone()
            })
        }
    };

    Clip {
        id: new_id,
        name: clip.name.clone(),
        start_beat: clip.start_beat + r0,
        length_beats: seg_len,
        loop_length_beats: seg_len,
        cut_beats: 0.0,
        kind,
    }
}

/// Join one or more audio clip segments (positioned relative to `0.0..total_len`) into one `AudioClip`.
fn join_audio_segments(
    segments: &[Clip],
    total_len: f64,
    bpm: f64,
    sample_rate: u32,
) -> Option<AudioClip> {
    let first = segments.first()?;
    let ClipKind::Audio(first_audio) = &first.kind else {
        return None;
    };
    let secs_per_beat = 60.0 / bpm.max(1.0);

    // Fast lossless path: all segments reference the exact same underlying AudioBuffer
    // and line up contiguously in offset_secs (e.g. re-joining a split clip).
    let starts_at_zero = first.start_beat.abs() < 1e-3;
    let ends_at_total = segments
        .last()
        .is_some_and(|last| ((last.start_beat + last.length_beats) - total_len).abs() < 1e-3);
    let any_repeats = segments.iter().any(|seg| seg.timeline(bpm).repeats());
    let mut contiguous_same_buf = starts_at_zero && ends_at_total && !any_repeats;
    if contiguous_same_buf {
        let mut prev_end = first.start_beat;
        for seg in segments {
            let ClipKind::Audio(a) = &seg.kind else {
                contiguous_same_buf = false;
                break;
            };
            if !Arc::ptr_eq(&a.buffer, &first_audio.buffer) {
                contiguous_same_buf = false;
                break;
            }
            if (a.effective_gain() - first_audio.effective_gain()).abs() > 1e-5
                || (a.effective_transpose_semitones() - first_audio.effective_transpose_semitones())
                    .abs()
                    > 1e-4
                || a.warp != first_audio.warp
            {
                contiguous_same_buf = false;
                break;
            }
            if (seg.start_beat - prev_end).abs() > 1e-3 {
                contiguous_same_buf = false;
                break;
            }
            if first_audio.warp.enabled {
                let expected_beats = first_audio.offset_beats + seg.start_beat;
                if (a.offset_beats - expected_beats).abs() > 1e-3 {
                    contiguous_same_buf = false;
                    break;
                }
            } else {
                let expected_offset =
                    first_audio.playback_offset_secs(bpm) + seg.start_beat * secs_per_beat;
                if (a.playback_offset_secs(bpm) - expected_offset).abs() > 0.002 {
                    contiguous_same_buf = false;
                    break;
                }
            }
            prev_end = seg.start_beat + seg.length_beats;
        }
    }

    if contiguous_same_buf {
        return Some(AudioClip::clone(first_audio));
    }

    // General consolidation path: render all segments into a fresh stereo AudioBuffer.
    let out_sr = sample_rate.max(1);
    let out_sr_f = out_sr as f64;
    let out_frames = ((total_len * secs_per_beat * out_sr_f).round() as usize).max(1);
    let mut left = vec![0.0f32; out_frames];
    let mut right = vec![0.0f32; out_frames];

    for seg in segments {
        let ClipKind::Audio(audio) = &seg.kind else {
            continue;
        };
        let buf = &audio.buffer;
        let buf_frames = buf.frame_count();
        if buf_frames == 0 || buf.sample_rate == 0 {
            continue;
        }
        let seg_start_frame = ((seg.start_beat * secs_per_beat * out_sr_f).round() as usize)
            .min(out_frames);
        let seg_end_frame = (((seg.start_beat + seg.length_beats) * secs_per_beat * out_sr_f)
            .round() as usize)
            .min(out_frames);
        let buf_sr_f = buf.sample_rate as f64;
        let ratio = buf_sr_f / out_sr_f;
        let offset_src = audio.playback_offset_secs(bpm) * buf_sr_f;
        let gain = audio.effective_gain();
        let last_idx = buf_frames - 1;
        // Whole frames, and the cut measured from the end, as during playback.
        let to_frames = |beats: f64| (beats * secs_per_beat * out_sr_f).round() as usize;
        let cut = to_frames(seg.cut_beats + seg.length_beats) - to_frames(seg.length_beats);
        let pass = if seg.timeline(bpm).repeats() {
            to_frames(seg.loop_length_beats).max(1)
        } else {
            usize::MAX
        };

        for f in seg_start_frame..seg_end_frame {
            let in_pass = (cut + f - seg_start_frame) % pass;
            let src_pos = offset_src + in_pass as f64 * ratio;
            if src_pos < 0.0 {
                continue;
            }
            let idx0 = src_pos as usize;
            if idx0 >= buf_frames {
                continue;
            }
            let frac = (src_pos - idx0 as f64) as f32;
            let idx1 = (idx0 + 1).min(last_idx);
            left[f] += (buf.left[idx0] + (buf.left[idx1] - buf.left[idx0]) * frac) * gain;
            right[f] += (buf.right[idx0] + (buf.right[idx1] - buf.right[idx0]) * frac) * gain;
        }
    }

    let consolidated = Arc::new(AudioBuffer::from_stereo(out_sr, left, right));
    Some(AudioClip::new(
        consolidated,
        first_audio.file_name.clone(),
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expression::ExpressionKind::PitchBend;
    use crate::automation::AutomationValueKind;

    fn test_descriptor() -> PluginDescriptor {
        PluginDescriptor {
            id: "fx".into(),
            name: "FX".into(),
            vendor: String::new(),
            format: PluginFormat::Clap,
            kind: crate::plugin::PluginKind::Effect,
            uri: String::new(),
        }
    }

    #[test]
    fn a_new_clip_is_the_only_selected_one() {
        let mut project = Project::new_default(48_000);
        let track = project.add_track(TrackKind::Midi, None);
        let midi = || ClipKind::Midi(MidiClip::new(Vec::new()));
        let first = project.add_clip(track, "First", 0.0, 4.0, midi()).unwrap();
        let second = project.add_clip(track, "Second", 4.0, 4.0, midi()).unwrap();
        assert_eq!(project.selected_clips, [(track, second)].into());
        let take = project.commit_recorded_clip(track, "Take", 8.0, 4.0, midi()).unwrap();
        assert_eq!(project.selected_clips, [(track, take)].into());
        let joined = project.join_selected_clips(track, &[first, second]).unwrap();
        assert_eq!(project.selected_clips, [(track, joined)].into());
        assert_eq!(project.selected_clip, Some((track, joined)));
    }

    #[test]
    fn automation_lanes_follow_device_and_return_lifecycle() {
        let mut p = Project::new_default(48_000);
        let tid = p.tracks[0].id;
        let ret_id = p.returns[0].id;
        let dev = p.add_device(tid, test_descriptor(), None).unwrap();
        let dev_target = AutomationTarget::Device {
            device_id: dev,
            param_id: 3,
        };
        let send_target = AutomationTarget::Mixer(MixerParam::Send(ret_id));
        for target in [dev_target, send_target, AutomationTarget::Mixer(MixerParam::Pan)] {
            let lane = AutomationLane::new(target, "x", AutomationValueKind::Continuous, 0.5);
            assert!(p.add_automation_lane(tid, lane.clone()));
            assert!(!p.add_automation_lane(tid, lane), "no duplicate lanes per target");
        }

        // Duplicated tracks point their device lanes at the cloned device.
        let (dup_id, map) = p.duplicate_track(tid).unwrap();
        let new_dev = map[0].1;
        let dup = p.track(dup_id).unwrap();
        assert!(dup.automation_lane(AutomationTarget::Device { device_id: new_dev, param_id: 3 }).is_some());

        assert!(p.remove_device(tid, dev));
        assert!(p.track(tid).unwrap().automation_lane(dev_target).is_none());
        assert!(p.remove_track(ret_id));
        assert!(p.track(tid).unwrap().automation_lane(send_target).is_none());
        assert_eq!(p.track(tid).unwrap().automation.len(), 1);
        assert!(p.remove_automation_lane(tid, AutomationTarget::Mixer(MixerParam::Pan)));
        assert!(p.track(tid).unwrap().automation.is_empty());
    }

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
    fn a_track_moves_into_any_gap_of_its_section() {
        for kind in [TrackKind::Midi, TrackKind::Return] {
            for from in 0..4 {
                for gap in 0..=5 {
                    let mut p = Project::new_default(48_000);
                    p.tracks.clear();
                    p.returns.clear();
                    let ids = [(); 4].map(|_| p.add_track(kind, None));
                    let mut expected = ids.to_vec();
                    expected.insert(gap.min(4), ids[from]);
                    expected.remove(if gap <= from { from + 1 } else { from });

                    assert_eq!(p.move_track(ids[from], gap), expected != ids, "{from} to {gap}");
                    let (section, idx) = p.section_of(ids[from]).unwrap();
                    assert_eq!(section.iter().map(|t| t.id).collect::<Vec<_>>(), expected);
                    assert_eq!(section[idx].id, ids[from]);
                }
            }
        }
        let mut p = Project::new_default(48_000);
        assert!(!p.move_track(Project::MASTER_ID, 0));
        assert!(!p.move_track(TrackId(999), 0));
    }

    #[test]
    fn selected_tracks_move_with_those_of_their_kind() {
        let mut p = Project::new_default(48_000);
        p.tracks.clear();
        p.returns.clear();
        let [a, b, c, d] = [(); 4].map(|_| p.add_track(TrackKind::Midi, None));
        let [x, y] = [(); 2].map(|_| p.add_track(TrackKind::Return, None));
        let ids = |tracks: &[Track]| tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        assert!(!p.can_move_tracks(&[a, y], 1), "returns have gaps of their own");
        assert!(p.move_tracks(&[a, c, y], 4));
        assert_eq!((ids(&p.tracks), ids(&p.returns)), (vec![b, d, a, c], vec![x, y]));
        assert!(p.move_tracks_by_one(&[d, c, y], true));
        assert_eq!((ids(&p.tracks), ids(&p.returns)), (vec![d, b, c, a], vec![y, x]));
        assert!(!p.move_tracks_by_one(&[d, y, Project::MASTER_ID], true));
    }

    #[test]
    fn a_change_applies_to_all_selected_tracks_or_to_another_one() {
        let mut p = Project::new_default(48_000);
        p.tracks.clear();
        p.returns.clear();
        let [a, b, c] = [(); 3].map(|_| p.add_track(TrackKind::Midi, None));
        let ret = p.add_return(None);
        p.select_tracks(b, [a, b, ret].into());
        assert_eq!(p.selected_tracks(), [a, b, ret]);
        assert_eq!(p.tracks_to_change(a), [a, b, ret]);
        assert_eq!(p.tracks_to_change(c), [c]);

        assert_eq!(p.toggle_solo(c, false), [(c, true)]);
        assert_eq!(p.toggle_solo(a, false), [(a, true), (b, true), (c, false), (ret, true)]);
        // All get what the clicked one gets.
        p.track_mut(b).unwrap().soloed = false;
        assert_eq!(p.toggle_solo(b, false), [(b, true)]);
        assert_eq!(p.toggle_solo(b, false), [(a, false), (b, false), (ret, false)]);
        assert_eq!(p.toggle_armed(c, false), [(c, true)]);
        assert_eq!(p.toggle_armed(a, true), [(a, true), (b, true)], "a return cannot be armed");

        assert_eq!(p.tracks_between(ret, b), [b, c, ret]);
        assert_eq!(p.tracks_between(c, c), [c]);

        p.show_track(a);
        assert_eq!((p.selected_track, p.selected_tracks()), (a, vec![a, b, ret]));
        let selected = p.clone();
        p.remove_track(b);
        p.select_track(c);
        assert_eq!(p.selected_tracks(), [c]);
        p.select_tracks_as_in(&selected);
        assert_eq!(p.selected_tracks(), [a, ret]);
        p.remove_track(a);
        assert_eq!(p.selected_tracks(), [c]);
    }

    #[test]
    fn devices_are_inserted_and_moved_together() {
        let mut p = Project::new_default(48_000);
        let track = p.tracks[0].id;
        let [a, b, c] = [(); 3].map(|_| p.add_device(track, test_descriptor(), None).unwrap());
        let chain = |p: &Project| p.tracks[0].devices.iter().map(|d| d.id).collect::<Vec<_>>();
        assert!(p.move_devices(track, &[a, c], 0));
        assert_eq!(chain(&p), [a, c, b]);
        assert!(!p.can_move_devices(track, &[a, c], 2));

        p.device_mut(track, a).unwrap().bypassed = true;
        let copied = p.tracks[0].devices[..2].to_vec();
        let new = p.insert_devices(track, 1, copied.clone());
        assert_eq!(chain(&p), [a, new[0], new[1], c, b]);
        assert!(p.tracks[0].devices[1].bypassed);
        assert_eq!(p.insert_devices(Project::MASTER_ID, 9, copied).len(), 2);
        assert_eq!(p.master.devices.len(), 2);
        assert!(p.insert_devices(TrackId(999), 0, Vec::new()).is_empty());
    }

    #[test]
    fn sends_follow_a_moved_return() {
        let mut p = Project::new_default(48_000);
        p.returns.clear();
        let returns = [(); 3].map(|_| p.add_track(TrackKind::Return, None));
        let track = p.add_track(TrackKind::Audio, None);
        for (send, amount) in p.track_mut(track).unwrap().sends.iter_mut().zip([0.1, 0.2, 0.3]) {
            send.amount = amount;
        }
        assert!(p.move_track(returns[2], 0));
        let sends = &p.track(track).unwrap().sends;
        assert_eq!(
            sends.iter().map(|s| (s.return_id, s.amount)).collect::<Vec<_>>(),
            [(returns[2], 0.3), (returns[0], 0.1), (returns[1], 0.2)],
        );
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
                ClipKind::Midi(MidiClip::new(SharedNotes::default())),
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
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(idx, 0);
        let key = NoteKey { track_id: midi_tid, clip_id: cid, index: 0 };
        assert!(p.set_midi_note(key, MidiNote::new(64, 100, 1.0, 1.5)));
        assert!(p.remove_midi_note(midi_tid, cid, 0));

        // Removing clip clears selected_clip.
        assert!(p.remove_clip(midi_tid, cid));
        assert_eq!(p.selected_clip, None);
    }

    #[test]
    fn split_and_join_midi_clip_preserves_and_merges_notes() {
        let mut p = Project::new_default(48_000);
        let midi_tid = p.tracks[0].id;
        let cid = p
            .add_clip(
                midi_tid,
                "Chord",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip::new(vec![MidiNote {
                    pitch: 60,
                    velocity: 100,
                    start_beat: 0.0,
                    duration_beats: 4.0,
                    ..Default::default()
                }])),
            )
            .unwrap();

        let (left_id, right_id) = p.split_clip(midi_tid, cid, 2.0).unwrap();
        let left = p.clip(midi_tid, left_id).unwrap();
        let right = p.clip(midi_tid, right_id).unwrap();
        assert!((left.start_beat - 0.0).abs() < 1e-6);
        assert!((left.length_beats - 2.0).abs() < 1e-6);
        assert!((right.start_beat - 2.0).abs() < 1e-6);
        assert!((right.length_beats - 2.0).abs() < 1e-6);

        if let ClipKind::Midi(m) = &left.kind {
            assert_eq!(m.notes.len(), 1);
            assert!((m.notes[0].duration_beats - 2.0).abs() < 1e-6);
        } else {
            panic!("expected midi");
        }
        if let ClipKind::Midi(m) = &right.kind {
            assert_eq!(m.notes.len(), 1);
            assert!((m.notes[0].start_beat - 0.0).abs() < 1e-6);
            assert!((m.notes[0].duration_beats - 2.0).abs() < 1e-6);
        } else {
            panic!("expected midi");
        }

        // Joining the split clips back restores a single 4-beat clip and merges the split note!
        let joined_id = p.join_clips_in_range(midi_tid, 0.0, 4.0).unwrap();
        assert_eq!(p.tracks[0].clips.len(), 1);
        let joined = p.clip(midi_tid, joined_id).unwrap();
        assert!((joined.length_beats - 4.0).abs() < 1e-6);
        if let ClipKind::Midi(m) = &joined.kind {
            assert_eq!(m.notes.len(), 1);
            assert!((m.notes[0].start_beat - 0.0).abs() < 1e-6);
            assert!((m.notes[0].duration_beats - 4.0).abs() < 1e-6);
        } else {
            panic!("expected midi");
        }
    }

    #[test]
    fn split_delete_range_and_lossless_join_audio_clip() {
        let mut p = Project::new_default(48_000);
        p.bpm = 120.0; // 0.5 secs per beat
        let audio_tid = p.tracks[1].id;
        let buf = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.5; 96_000],
            vec![0.5; 96_000],
        )); // 2.0 secs = 4.0 beats
        let cid = p
            .add_clip(
                audio_tid,
                "Loop.wav",
                0.0,
                4.0,
                ClipKind::Audio(AudioClip::new(Arc::clone(&buf), "Loop.wav".into(), None)),
            )
            .unwrap();

        let (left_id, right_id) = p.split_clip(audio_tid, cid, 2.0).unwrap();
        let right = p.clip(audio_tid, right_id).unwrap();
        if let ClipKind::Audio(a) = &right.kind {
            assert!((a.offset_secs - 1.0).abs() < 1e-6);
            assert!(Arc::ptr_eq(&a.buffer, &buf));
        } else {
            panic!("expected audio");
        }

        // Lossless re-join shares the original Arc<AudioBuffer>.
        let joined_id = p.join_selected_clips(audio_tid, &[left_id, right_id]).unwrap();
        let joined = p.clip(audio_tid, joined_id).unwrap();
        assert!((joined.length_beats - 4.0).abs() < 1e-6);
        if let ClipKind::Audio(a) = &joined.kind {
            assert!(Arc::ptr_eq(&a.buffer, &buf));
            assert!((a.offset_secs - 0.0).abs() < 1e-6);
        } else {
            panic!("expected audio");
        }

        // Delete middle range [1.0, 3.0] -> leaves two 1-beat clips at 0.0 and 3.0.
        assert!(p.delete_track_range(audio_tid, 1.0, 3.0));
        assert_eq!(p.tracks[1].clips.len(), 2);
        assert!((p.tracks[1].clips[0].start_beat - 0.0).abs() < 1e-6);
        assert!((p.tracks[1].clips[0].length_beats - 1.0).abs() < 1e-6);
        assert!((p.tracks[1].clips[1].start_beat - 3.0).abs() < 1e-6);
        assert!((p.tracks[1].clips[1].length_beats - 1.0).abs() < 1e-6);
    }

    /// Cutting hides, for audio and MIDI alike: regions stay, and extending a piece again brings
    /// back what it played.
    #[test]
    fn cutting_a_range_keeps_the_region_of_clips() {
        let mut p = Project::new_default(48_000);
        p.bpm = 120.0;
        let sound = Arc::new(AudioBuffer::from_stereo(1_000, vec![0.5; 4_000], vec![0.5; 4_000]));
        let notes = vec![MidiNote::new(60, 100, 1.0, 1.0), MidiNote::new(62, 100, 3.0, 2.0)];
        let mut midi = MidiClip::new(notes);
        midi.offset_beats = 1.0;
        let mut audio = AudioClip::new(sound, "a.wav".into(), None);
        audio.offset_secs = 0.5;

        for (tid, kind) in
            [(p.tracks[0].id, ClipKind::Midi(midi)), (p.tracks[1].id, ClipKind::Audio(audio))]
        {
            // The region, from beat 1 to 5, plays two and a half times.
            let id = p.add_clip(tid, "Loop", 2.0, 4.0, kind).unwrap();
            p.resize_clip(tid, id, 2.0, 10.0);
            let whole = p.clip(tid, id).unwrap().clone();
            assert!(p.delete_track_range(tid, 4.0, 7.0));

            let clips = p.track(tid).unwrap().clips.clone();
            let places: Vec<_> =
                clips.iter().map(|c| (c.start_beat, c.length_beats, c.cut_beats)).collect();
            assert_eq!(places, [(2.0, 2.0, 0.0), (7.0, 5.0, 1.0)]);
            for clip in &clips {
                let (now, then) = (clip.timeline(p.bpm), whole.timeline(p.bpm));
                assert_eq!(now.content_start, then.content_start);
                assert_eq!(now.loop_beats, then.loop_beats);
                for beat in [2.5, 3.5, 7.5, 9.5, 10.5] {
                    if let Some(content) = now.playing_at(beat) {
                        assert_eq!(Some(content), then.playing_at(beat));
                    }
                }
                if let (ClipKind::Midi(now), ClipKind::Midi(then)) = (&clip.kind, &whole.kind) {
                    assert_eq!(now.notes, then.notes);
                }
            }
            for (mut clip, (from, to)) in clips.into_iter().zip([(0.0, 10.0), (-5.0, 5.0)]) {
                clip.cut_to(from, to);
                let place = (clip.start_beat, clip.length_beats, clip.cut_beats);
                assert_eq!(place, (2.0, 10.0, 0.0));
            }

            // Joining makes one clip of just what is heard.
            let right = p.track(tid).unwrap().clips[1].id;
            let joined = p.join_clips_in_range(tid, 7.0, 12.0).unwrap();
            assert!(p.clip(tid, right).is_none());
            let joined = p.clip(tid, joined).unwrap();
            assert_eq!((joined.cut_beats, joined.loop_length_beats), (0.0, 5.0));
            if let ClipKind::Midi(midi) = &joined.kind {
                let notes: Vec<_> =
                    midi.notes.iter().map(|n| (n.pitch, n.start_beat, n.duration_beats)).collect();
                assert_eq!(notes, [(62, 1.0, 2.0), (60, 3.0, 1.0)]);
            }
        }
    }

    /// Splitting and copying a looped clip must not depend on its rendered audio, which may be
    /// out of date while a new one is made. Joining is what turns repeats into new audio.
    #[test]
    fn slicing_looped_audio_keeps_its_source_and_joining_plays_the_loop_out() {
        let mut p = Project::new_default(1_000);
        p.bpm = 120.0; // 500 frames per beat
        let tid = p.tracks[1].id;
        let ramp: Vec<f32> = (0..2_000).map(|i| i as f32 / 2_000.0).collect();
        let half = ramp.iter().map(|s| s * 0.5).collect();
        let sound = Arc::new(AudioBuffer::from_stereo(1_000, ramp.clone(), half));
        let file = AudioFileId::random();
        let mut audio = AudioClip::new(Arc::clone(&sound), "a.wav".into(), Some(file));
        audio.offset_secs = 0.25;
        let id = p.add_clip(tid, "Loop", 1.0, 2.0, ClipKind::Audio(audio)).unwrap();
        // The region of 2 beats plays three and a half times.
        p.resize_clip(tid, id, 1.0, 7.0);
        let heard = |i: usize| ramp[250 + i % 1_000];

        let copy = p.extract_track_range(tid, 2.0, 7.0).remove(0);
        assert_eq!((copy.start_beat, copy.length_beats, copy.cut_beats), (0.0, 5.0, 1.0));
        let (left, right) = p.split_clip(tid, id, 4.0).unwrap();
        for clip in [&copy, p.clip(tid, left).unwrap(), p.clip(tid, right).unwrap()] {
            let ClipKind::Audio(audio) = &clip.kind else { panic!("expected audio") };
            assert!(Arc::ptr_eq(&audio.source, &sound));
            assert_eq!(audio.file, file);
            assert_eq!(clip.loop_length_beats, 2.0);
        }

        let joined = p.join_selected_clips(tid, &[left, right]).unwrap();
        let joined = p.clip(tid, joined).unwrap();
        let ClipKind::Audio(audio) = &joined.kind else { panic!("expected audio") };
        assert_eq!((joined.length_beats, joined.loop_length_beats), (7.0, 7.0));
        assert_eq!(audio.source.frame_count(), 3_500);
        for (i, (l, r)) in audio.source.left.iter().zip(&audio.source.right).enumerate() {
            assert_eq!((*l, *r), (heard(i), heard(i) * 0.5), "frame {i}");
        }
    }

    /// The region says what a clip plays, not how much of the arrangement it takes up.
    #[test]
    fn editing_the_region_leaves_the_clip_in_place() {
        let mut p = Project::new_default(48_000);
        p.bpm = 120.0;
        // 16 beats.
        let sound = Arc::new(AudioBuffer::from_stereo(1_000, vec![0.5; 8_000], vec![0.5; 8_000]));
        let audio = ClipKind::Audio(AudioClip::new(sound, "a.wav".into(), None));
        let midi = ClipKind::Midi(MidiClip::new(Vec::new()));
        for (tid, kind) in [(p.tracks[0].id, midi), (p.tracks[1].id, audio)] {
            let id = p.add_clip(tid, "Clip", 2.0, 8.0, kind.clone()).unwrap();
            let mut edit = |start: f64, end: f64| {
                assert!(match kind {
                    ClipKind::Midi(_) => p.set_midi_clip_region(tid, id, start, end),
                    ClipKind::Audio(_) => p.set_audio_clip_region(tid, id, start / 2.0, end / 2.0),
                });
                let clip = p.clip(tid, id).unwrap();
                assert_eq!((clip.start_beat, clip.length_beats), (2.0, 8.0));
                let timeline = clip.timeline(p.bpm);
                assert_eq!((timeline.content_start, timeline.content_end()), (start, end));
                timeline
            };
            assert!(!edit(0.0, 12.0).repeats());
            assert!(edit(0.0, 4.0).repeats());
            assert_eq!(edit(3.0, 6.0).playing_at(2.0), Some(3.0));

            // Whatever is cut off stays within the region.
            p.clip_mut(tid, id).unwrap().set_cut(2.5);
            assert!(p.set_midi_clip_region(tid, id, 0.0, 2.0) || p.set_audio_clip_region(tid, id, 0.0, 1.0));
            assert_eq!(p.clip(tid, id).unwrap().cut_beats, 0.5);
        }
    }

    #[test]
    fn exclusive_and_shift_additive_solo_and_arm() {
        let mut p = Project::new_default(48_000);
        let t1 = p.tracks[0].id;
        let t2 = p.tracks[1].id;
        let r1 = p.returns[0].id;

        // Exclusive solo toggles single track on and off.
        let ch = p.toggle_solo(t1, false);
        assert_eq!(ch, vec![(t1, true)]);
        assert!(p.track(t1).unwrap().soloed);

        // Clicking another track without Shift un-solos t1 and solos t2.
        let ch = p.toggle_solo(t2, false);
        assert_eq!(ch, vec![(t1, false), (t2, true)]);
        assert!(!p.track(t1).unwrap().soloed);
        assert!(p.track(t2).unwrap().soloed);

        // Shift+Click adds t1 and r1 to solo group.
        assert_eq!(p.toggle_solo(t1, true), vec![(t1, true)]);
        assert_eq!(p.toggle_solo(r1, true), vec![(r1, true)]);
        assert!(p.track(t1).unwrap().soloed);
        assert!(p.track(t2).unwrap().soloed);
        assert!(p.track(r1).unwrap().soloed);

        // Plain click on t2 isolates t2 exclusively.
        let ch = p.toggle_solo(t2, false);
        assert_eq!(ch, vec![(t1, false), (r1, false)]);
        assert!(p.track(t2).unwrap().soloed);
        assert!(!p.track(t1).unwrap().soloed);
        assert!(!p.track(r1).unwrap().soloed);

        // Plain click on the sole soloed track turns solo off.
        assert_eq!(p.toggle_solo(t2, false), vec![(t2, false)]);
        assert!(!p.track(t2).unwrap().soloed);

        // Exclusive arm + Shift+Click multi-arm on user tracks only.
        assert_eq!(p.toggle_armed(t1, false), vec![(t1, true)]);
        assert_eq!(p.toggle_armed(t2, false), vec![(t1, false), (t2, true)]);
        assert_eq!(p.toggle_armed(t1, true), vec![(t1, true)]);
        assert!(p.track(t1).unwrap().armed && p.track(t2).unwrap().armed);
        assert_eq!(p.toggle_armed(t1, false), vec![(t2, false)]);
        assert!(p.track(t1).unwrap().armed && !p.track(t2).unwrap().armed);
        assert_eq!(p.toggle_armed(t1, false), vec![(t1, false)]);
        assert!(p.toggle_armed(r1, false).is_empty());
        assert!(p.toggle_armed(Project::MASTER_ID, false).is_empty());
    }

    #[test]
    fn rename_track_works_for_tracks_and_returns_but_not_master_or_empty() {
        let mut p = Project::new_default(48_000);
        let t1 = p.tracks[0].id;
        let r1 = p.returns[0].id;

        assert!(p.rename_track(t1, "  Lead Synth  "));
        assert_eq!(p.track(t1).unwrap().name, "Lead Synth");
        assert!(!p.rename_track(t1, "Lead Synth")); // unchanged
        assert!(!p.rename_track(t1, "   ")); // empty

        assert!(p.rename_track(r1, "A Hall"));
        assert_eq!(p.track(r1).unwrap().name, "A Hall");

        assert!(!p.rename_track(Project::MASTER_ID, "Main Out"));
        assert_eq!(p.master.name, "Master");
    }

    #[test]
    fn audio_clip_region_editing_preserves_shared_buffer_and_clamps_bounds() {
        let mut p = Project::new_default(48_000);
        p.bpm = 120.0; // 0.5 secs per beat -> 4.0s buffer = 8.0 beats
        let audio_tid = p.tracks[1].id;
        let frames = 48_000 * 4;
        let buf = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.25; frames],
            vec![0.25; frames],
        ));
        let cid = p
            .add_clip(
                audio_tid,
                "Guitar",
                0.0,
                8.0,
                ClipKind::Audio(AudioClip::new(
                    Arc::clone(&buf),
                    "guitar.wav".into(),
                    None,
                )),
            )
            .unwrap();

        // Split at beat 3.0 -> both halves share exact same AudioBuffer Arc.
        let (left_id, right_id) = p.split_clip(audio_tid, cid, 3.0).unwrap();
        let left_clip = p.clip(audio_tid, left_id).unwrap();
        let right_clip = p.clip(audio_tid, right_id).unwrap();
        let (ClipKind::Audio(la), ClipKind::Audio(ra)) = (&left_clip.kind, &right_clip.kind) else {
            panic!("expected audio clips");
        };
        assert!(Arc::ptr_eq(&la.buffer, &buf));
        assert!(Arc::ptr_eq(&ra.buffer, &buf));
        assert!((la.offset_secs - 0.0).abs() < 1e-6);
        assert!((ra.offset_secs - 1.5).abs() < 1e-6);

        // Dragging start/end markers on the right clip can uncrop back into the full buffer.
        assert!(p.set_audio_clip_region(audio_tid, right_id, 0.5, 3.5));
        let edited = p.clip(audio_tid, right_id).unwrap();
        let ClipKind::Audio(ea) = &edited.kind else {
            panic!("expected audio clip");
        };
        assert!(Arc::ptr_eq(&ea.buffer, &buf));
        assert!((ea.offset_secs - 0.5).abs() < 1e-6);
        assert!((edited.loop_length_beats - 6.0).abs() < 1e-6);
        assert!((edited.length_beats - 5.0).abs() < 1e-6);

        // Editing the region preserves arrangement length_beats.
        assert!(p.resize_clip(audio_tid, right_id, 3.0, 12.0));
        assert!(p.set_audio_clip_region(audio_tid, right_id, 1.0, 2.0));
        let looped = p.clip(audio_tid, right_id).unwrap();
        assert!((looped.loop_length_beats - 2.0).abs() < 1e-6);
        assert!((looped.length_beats - 12.0).abs() < 1e-6);
    }

    #[test]
    fn commit_recorded_clip_splits_and_overwrites_existing_clips() {
        let mut p = Project::new_default(48_000);
        let midi_tid = p
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Midi)
            .unwrap()
            .id;

        // Existing 8-beat clip at [0.0, 8.0]
        p.add_clip(
            midi_tid,
            "Original",
            0.0,
            8.0,
            ClipKind::Midi(MidiClip::new(vec![
                MidiNote {
                    pitch: 60,
                    velocity: 100,
                    start_beat: 0.5,
                    duration_beats: 0.5,
                    ..Default::default()
                },
                MidiNote {
                    pitch: 64,
                    velocity: 100,
                    start_beat: 6.5,
                    duration_beats: 0.5,
                    ..Default::default()
                },
            ])),
        );

        // Punch-in recording over [2.0, 6.0] should trim left to [0, 2], insert recorded [2, 6],
        // and trim right to [6, 8].
        let rec_id = p
            .commit_recorded_clip(
                midi_tid,
                "1 MIDI Rec",
                2.0,
                4.0,
                ClipKind::Midi(MidiClip::new(vec![MidiNote {
                    pitch: 67,
                    velocity: 110,
                    start_beat: 0.0,
                    duration_beats: 1.0,
                    ..Default::default()
                }])),
            )
            .expect("commit recorded clip");

        let clips = &p.track(midi_tid).unwrap().clips;
        assert_eq!(clips.len(), 3);
        assert!((clips[0].start_beat - 0.0).abs() < 1e-6);
        assert!((clips[0].length_beats - 2.0).abs() < 1e-6);
        assert_eq!(clips[1].id, rec_id);
        assert!((clips[1].start_beat - 2.0).abs() < 1e-6);
        assert!((clips[1].length_beats - 4.0).abs() < 1e-6);
        assert!((clips[2].start_beat - 6.0).abs() < 1e-6);
        assert!((clips[2].length_beats - 2.0).abs() < 1e-6);
    }

    #[test]
    fn duplicate_track_clones_clips_and_returns_sends() {
        let mut p = Project::new_default(48_000);
        let src_tid = p.tracks[0].id;
        p.tracks[0].volume = 0.75;
        p.tracks[0].pan = -0.25;
        p.tracks[0].armed = true;
        let clip_id = p
            .add_clip(
                src_tid,
                "Lead",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip::new(SharedNotes::default())),
            )
            .unwrap();
        p.selected_clip = Some((src_tid, clip_id));

        // Master cannot be duplicated
        assert!(p.duplicate_track(Project::MASTER_ID).is_none());

        // Duplicate user track
        let (dup_tid, dev_map) = p.duplicate_track(src_tid).expect("duplicate user track");
        assert!(dev_map.is_empty());
        assert_eq!(p.tracks.len(), 3);
        assert_eq!(p.tracks[1].id, dup_tid);
        assert_eq!(p.selected_track, dup_tid);
        assert!(p.selected_clip.is_none());
        assert!((p.tracks[1].volume - 0.75).abs() < 1e-6);
        assert!((p.tracks[1].pan - (-0.25)).abs() < 1e-6);
        assert!(!p.tracks[1].armed);
        assert_eq!(p.tracks[1].clips.len(), 1);
        assert_ne!(p.tracks[1].clips[0].id, clip_id);

        // Duplicate return track -> appends send slot to all user tracks
        let ret_id = p.returns[0].id;
        let (dup_ret, _) = p.duplicate_track(ret_id).expect("duplicate return track");
        assert_eq!(p.returns.len(), 3);
        assert_eq!(p.returns[1].id, dup_ret);
        for t in &p.tracks {
            assert_eq!(t.sends.len(), 3);
            assert_eq!(t.sends[1].return_id, dup_ret);
        }
    }

    #[test]
    fn shared_notes_clones_o1_cow_invalidates_stats_and_serializes_as_array() {
        let a = SharedNotes::from(vec![
            MidiNote {
                pitch: 72,
                velocity: 100,
                start_beat: 2.0,
                duration_beats: 1.5,
                ..Default::default()
            },
            MidiNote {
                pitch: 48,
                velocity: 90,
                start_beat: 0.5,
                duration_beats: 0.5,
                ..Default::default()
            },
        ]);
        let mut b = a.clone();
        assert_eq!(a.id(), b.id());
        assert_eq!(a.stats().min_pitch, 48);
        assert_eq!(a.stats().max_pitch, 72);
        assert!((a.stats().max_duration_beats - 1.5).abs() < 1e-9);
        assert_eq!(a.sorted()[0].pitch, 48);
        assert_eq!(a.sorted()[1].pitch, 72);

        // Mutating `b` forks via COW, updates id & cached stats without touching `a`.
        b.push(MidiNote {
            pitch: 84,
            velocity: 110,
            start_beat: 1.0,
            duration_beats: 3.0,
            ..Default::default()
        });
        assert_ne!(a.id(), b.id());
        assert_eq!(a.len(), 2);
        assert_eq!(b.len(), 3);
        assert_eq!(b.stats().max_pitch, 84);
        assert!((b.stats().max_duration_beats - 3.0).abs() < 1e-9);
        assert_eq!(b.sorted()[1].pitch, 84);

        // JSON format remains a bare array matching prior `.daw` files.
        let json = serde_json::to_string(&a).unwrap();
        assert!(json.starts_with('['));
        let decoded: SharedNotes = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, a);
    }

    #[test]
    fn return_track_letter_maps_single_and_multi_letter_indices() {
        assert_eq!(return_track_letter(0), "A");
        assert_eq!(return_track_letter(3), "D");
        assert_eq!(return_track_letter(4), "E");
        assert_eq!(return_track_letter(25), "Z");
        assert_eq!(return_track_letter(26), "AA");
        assert_eq!(return_track_letter(27), "AB");
    }

    #[test]
    fn set_midi_clip_region_is_non_destructive_and_handles_loop_and_split() {
        let mut p = Project::new_default(48_000);
        let midi_tid = p.tracks[0].id;
        let cid = p
            .add_clip(
                midi_tid,
                "Pattern",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip::new(vec![
                    MidiNote {
                        pitch: 60,
                        velocity: 100,
                        start_beat: 0.0,
                        duration_beats: 0.5,
                        ..Default::default()
                    },
                    MidiNote {
                        pitch: 64,
                        velocity: 100,
                        start_beat: 1.5,
                        duration_beats: 0.5,
                        ..Default::default()
                    },
                    MidiNote {
                        pitch: 67,
                        velocity: 100,
                        start_beat: 3.0,
                        duration_beats: 0.5,
                        ..Default::default()
                    },
                ])),
            )
            .unwrap();

        // Trim Clip Region to [1.0, 3.0]: notes outside remain intact, and the clip repeats it.
        assert!(p.set_midi_clip_region(midi_tid, cid, 1.0, 3.0));
        let clip = p.clip(midi_tid, cid).unwrap();
        assert!((clip.loop_length_beats - 2.0).abs() < 1e-6);
        assert!((clip.length_beats - 4.0).abs() < 1e-6);
        if let ClipKind::Midi(m) = &clip.kind {
            assert!((m.offset_beats - 1.0).abs() < 1e-6);
            assert_eq!(m.notes.len(), 3);
        } else {
            panic!("expected midi");
        }

        // Loop on arrangement (length 6.0) then adjust region.
        assert!(p.resize_clip(midi_tid, cid, 0.0, 6.0));
        assert!(p.set_midi_clip_region(midi_tid, cid, 1.0, 2.5));
        let clip = p.clip(midi_tid, cid).unwrap();
        assert!((clip.loop_length_beats - 1.5).abs() < 1e-6);
        assert!((clip.length_beats - 6.0).abs() < 1e-6);

        // Splitting respects offset_beats: only notes inside [1.0, 2.5) appear in the slice.
        let (left_id, _right_id) = p.split_clip(midi_tid, cid, 1.5).unwrap();
        let left = p.clip(midi_tid, left_id).unwrap();
        if let ClipKind::Midi(m) = &left.kind {
            assert_eq!(m.notes.len(), 1);
            assert_eq!(m.notes[0].pitch, 64);
            assert!((m.notes[0].start_beat - 0.5).abs() < 1e-6);
        } else {
            panic!("expected midi");
        }

        // Backwards-compatible deserialization of MidiClip JSON without `offset_beats`.
        let legacy: MidiClip = serde_json::from_str(r#"{"notes":[]}"#).unwrap();
        assert_eq!(legacy.offset_beats, 0.0);
    }

    #[test]
    fn midi_note_velocity_and_probability_sanitize_and_deserialize_backwards_compat() {
        // Legacy MidiNote JSON without `probability` defaults to 1.0.
        let legacy: MidiNote = serde_json::from_str(
            r#"{"pitch":60,"velocity":100,"start_beat":0.5,"duration_beats":0.25}"#,
        )
        .unwrap();
        assert_eq!(legacy.probability, 1.0);

        let mut p = Project::new_default(48_000);
        let tid = p.tracks[0].id;
        let cid = p
            .add_clip(tid, "VelProb", 0.0, 4.0, ClipKind::Midi(MidiClip::new(vec![])))
            .unwrap();
        let idx = p
            .add_midi_note(
                tid,
                cid,
                MidiNote {
                    pitch: 60,
                    velocity: 0,
                    start_beat: 0.0,
                    duration_beats: 0.5,
                    probability: 1.5,
                    ..Default::default()
                },
            )
            .unwrap();
        if let ClipKind::Midi(m) = &p.clip(tid, cid).unwrap().kind {
            assert_eq!(m.notes[idx].velocity, 1);
            assert_eq!(m.notes[idx].probability, 1.0);
        } else {
            panic!("expected midi");
        }
        assert!(p.set_midi_note_velocity(tid, cid, idx, 127));
        assert!(p.set_midi_note_probability(tid, cid, idx, 0.35));
        assert!(!p.set_midi_note_probability(tid, cid, idx, 0.35));
        if let ClipKind::Midi(m) = &p.clip(tid, cid).unwrap().kind {
            assert_eq!(m.notes[idx].velocity, 127);
            assert!((m.notes[idx].probability - 0.35).abs() < 1e-5);
        }
    }

    #[test]
    fn audio_clip_warp_and_region_regressions() {
        let mut p = Project::new_default(48_000);
        p.bpm = 120.0;
        let tid = p.add_track(TrackKind::Audio, Some("Audio".into()));
        let path = std::path::Path::new("/tmp/test-loop.wav");
        let src = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.5; 48_000 * 4],
            vec![0.5; 48_000 * 4],
        ));
        let rendered = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.25; 48_000 * 2],
            vec![0.25; 48_000 * 2],
        ));
        let file = p.audio_files.add(path.into(), &src);
        let mut clip = AudioClip::new(Arc::clone(&src), "loop.wav".into(), Some(file));
        clip.buffer = Arc::clone(&rendered);
        let cid = p.add_clip(tid, "Loop", 0.0, 8.0, ClipKind::Audio(clip)).unwrap();

        // C1: find_cached_audio_buffer returns immutable `source`, never rendered `buffer`.
        let cached = p.find_cached_audio_buffer(path).unwrap();
        assert!(Arc::ptr_eq(&cached, &src));

        // C3: unwarped transposed clip scales playback_offset_secs by 2^(st/12).
        if let ClipKind::Audio(a) = &mut p.clip_mut(tid, cid).unwrap().kind {
            a.offset_secs = 2.0;
            a.transpose_semitones = 12.0;
            assert!((a.playback_offset_secs(120.0) - 1.0).abs() < 1e-6);
            a.transpose_semitones = 0.0;
            a.offset_secs = 0.0;
            a.set_warp_enabled(true, 120.0);
        }

        // C2/S1: set_audio_clip_region updates offset_beats when warped.
        assert!(p.set_audio_clip_region(tid, cid, 1.0, 3.0));
        if let ClipKind::Audio(a) = &p.clip(tid, cid).unwrap().kind {
            assert!((a.offset_beats - 2.0).abs() < 1e-6);
            assert!((a.playback_offset_secs(120.0) - 1.0).abs() < 1e-6);
        }

        // C4: joining split clips with different gains must not discard the right half's gain.
        let mut p2 = Project::new_default(48_000);
        p2.bpm = 120.0;
        let t2 = p2.add_track(TrackKind::Audio, Some("Audio 2".into()));
        let buf = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.5; 48_000 * 2],
            vec![0.5; 48_000 * 2],
        ));
        let c_orig = p2
            .add_clip(t2, "Clip", 0.0, 4.0, ClipKind::Audio(AudioClip::new(buf, "c.wav".into(), None)))
            .unwrap();
        let (left_id, right_id) = p2.split_clip(t2, c_orig, 2.0).unwrap();
        if let ClipKind::Audio(a) = &mut p2.clip_mut(t2, right_id).unwrap().kind {
            a.gain = 0.0;
        }
        let joined_id = p2
            .join_selected_clips(t2, &[left_id, right_id])
            .unwrap();
        if let ClipKind::Audio(a) = &p2.clip(t2, joined_id).unwrap().kind {
            // Left half audible (~0.5), right half silent (~0.0).
            assert!(a.buffer.left[1000].abs() > 0.4);
            assert!(a.buffer.left[a.buffer.frame_count() - 1000].abs() < 1e-4);
        } else {
            panic!("expected audio");
        }
    }

    /// A note from beat 1 to 5 that bends up by a semitone per beat, in a clip of 8 beats.
    fn bending_note() -> (Project, TrackId, ClipId) {
        let mut note = MidiNote::new(60, 100, 1.0, 4.0);
        note.release_velocity = 20;
        note.edit_expression(|e| {
            e.set_points(PitchBend, vec![(0.0, 0.0).into(), (4.0, 4.0).into(), (6.0, 9.0).into()]);
        });
        let mut project = Project::new_default(48_000);
        let track = project.add_track(TrackKind::Midi, None);
        let kind = ClipKind::Midi(MidiClip::new(vec![note]));
        let clip = project.add_clip(track, "Clip", 0.0, 8.0, kind).unwrap();
        (project, track, clip)
    }

    fn only_note(project: &Project, track_id: TrackId, clip_id: ClipId) -> &MidiNote {
        let notes = &project.midi_clip(track_id, clip_id).unwrap().notes;
        assert_eq!(notes.len(), 1);
        &notes[0]
    }

    fn bend_at(note: &MidiNote, beat: f64) -> f32 {
        note.expression.as_ref().unwrap().value_at(PitchBend, beat)
    }

    #[test]
    fn resizing_a_note_keeps_expression_in_time() {
        let (project, track, clip) = bending_note();
        let mut note = only_note(&project, track, clip).clone();
        note.set_start(3.0, 2.0);
        assert_eq!([bend_at(&note, 0.0), bend_at(&note, 2.0)], [2.0, 4.0]);
        note.set_start(1.0, 4.0);
        assert_eq!(&note, only_note(&project, track, clip));
        note.stretch_to(2.0);
        assert_eq!([bend_at(&note, 1.0), bend_at(&note, 2.0)], [2.0, 4.0]);
    }

    #[test]
    fn split_notes_continue_with_their_expression_and_join_again() {
        let (mut project, track, clip) = bending_note();
        let (left, right) = project.split_clip(track, clip, 2.0).unwrap();
        let first = only_note(&project, track, left);
        assert_eq!([bend_at(first, 0.0), bend_at(first, 9.0)], [0.0, 1.0]);
        let second = only_note(&project, track, right);
        assert_eq!([bend_at(second, 0.0), bend_at(second, 3.0)], [1.0, 4.0]);
        // What is hidden after the end of the note is so still.
        assert_eq!(bend_at(second, 5.0), 9.0);

        let joined = project.join_selected_clips(track, &[left, right]).unwrap();
        let note = only_note(&project, track, joined);
        assert_eq!((note.start_beat, note.duration_beats), (1.0, 4.0));
        assert_eq!(note.release_velocity, 20);
        for beat in [0.0, 0.5, 1.0, 2.5, 4.0] {
            assert!((bend_at(note, beat) - beat as f32).abs() < 1e-6);
        }
    }

    #[test]
    fn expression_is_saved_only_where_there_is_some() {
        let plain = serde_json::to_string(&MidiNote::default()).unwrap();
        assert!(!plain.contains("release_velocity") && !plain.contains("expression"), "{plain}");
        assert_eq!(serde_json::from_str::<MidiNote>(&plain).unwrap(), MidiNote::default());

        let (project, track, clip) = bending_note();
        let note = only_note(&project, track, clip);
        let json = serde_json::to_string(note).unwrap();
        assert_eq!(&serde_json::from_str::<MidiNote>(&json).unwrap(), note);

        let routing: TrackRouting = serde_json::from_str("{}").unwrap();
        assert!(!routing.mpe);
    }
}
