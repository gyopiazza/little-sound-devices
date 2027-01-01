//! Core domain model, zero-cost abstractions, and lock-free contracts for the DAW.
//!
//! `daw-core` has zero UI, OS, or audio-backend dependencies. Every upper layer
//! (`daw-host`, `daw-engine`, `apps/daw`) communicates through the types and
//! traits defined here so backends can be swapped without touching callers.

pub mod atomic_file;
pub mod audio;
pub mod audio_files;
pub mod automation;
pub mod clip_time;
pub mod device_controls;
pub mod device_history;
pub mod engine;
pub mod expression;
pub mod history;
pub mod identity;
pub mod meter;
pub mod metronome;
pub mod model;
pub mod param_groups;
pub mod plugin;
pub mod project_file;
mod reorder;
pub mod scope;
pub mod settings;
pub mod time;
pub mod transport;
pub mod warp;

pub use atomic_file::write_atomic;
pub use audio::{
    AudioBuffer, AudioConfig, AudioDeviceInfo, AudioProcessor, MAX_QUEUED_PARAM_CHANGES, MidiBuffer,
    MidiConfig, MidiEvent, MidiEventKind, PEAK_BLOCK_SIZE, ParamChangeQueue, ProcessContext,
    WAVEFORM_PYRAMID_BLOCKS, WaveformPyramid, push_midi, sort_midi,
};
pub use audio_files::{AudioFile, AudioFileId, AudioFiles};
pub use automation::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationValueKind, MAX_TRACK_VOLUME,
    MixerParam, curve_shape, move_automation_ranges,
};
pub use clip_time::ClipTimeline;
pub use device_controls::{ControlKind, DeviceControl, automatic_controls, snap_to_step};
pub use device_history::{DeviceHistory, DeviceRestore, DeviceSnapshot, PARAM_EPSILON, ParamChange};
pub use engine::{
    EngineCommand, MeterSnapshot, RECORD_AUDIO_CHUNK_FRAMES, RecordedAudioChunk,
    RecordedMidiEvent, RtAudioInputSource, RtMidiInputSource, RtMidiOutputDest, RtTrackRouting,
    SetTrackRoutingPayload, SyncTracksPayload, TrackRuntimeState, TransportSnapshot,
};
pub use expression::{
    EnvelopeWriter, ExpressionKind, ExpressionPoint, MPE_BEND_RANGE, MPE_MASTER_CHANNEL,
    MPE_MEMBER_CHANNELS, NoteExpression,
};
pub use history::{
    DeviceParamChange, DeviceStates, Edit, FocusTarget, HistoryEntry, HistoryRestore, UndoHistory,
};
pub use identity::{APP_ID, APP_NAME, APP_VENDOR, APP_VERSION, app_cache_dir, app_config_dir};
pub use meter::{ChannelLevel, MeterLevel, MeterZone, meter_position, meter_position_db};
pub use metronome::{CountIn, MetronomeConfig};
pub use model::{
    AudioChannel, AudioClip, AudioInputSource, AudioOutputDest, Clip, ClipId, ClipKind,
    DEFAULT_RELEASE_VELOCITY, DeviceId, DeviceSlot, MIDI_CHANNELS, MIDI_CLIP_NAME,
    MidiChannelFilter, MidiClip, MidiInputSource, MidiNote,
    MidiNoteStats, MidiOutputDest, MonitorMode, NoteKey, Project, SendLevel, SharedNotes, Track, TrackColor,
    TrackId, TrackKind, TrackRouting, TrackTapPoint, return_track_letter,
};
pub use param_groups::{ParamGroup, ParamGroups};
pub use plugin::{
    DawHost, EditorWindowId, PluginDescriptor, PluginFormat, PluginHost, PluginInstance, PluginKind,
    PluginParamInfo, PluginScanConfig, looks_bipolar,
};
pub use project_file::{
    LoadedProject, PROJECT_FILE_EXTENSION, PROJECT_FORMAT_VERSION, ProjectFile, ShownMidiLanes,
};
pub use scope::{SCOPE_FRAMES, Scopes};
pub use transport::SharedTransport;
pub use settings::{
    BrowserConfig, ControlConfig, DawSettings, DevicesConfig, GeneralConfig, STANDARD_BUFFER_SIZES,
    STANDARD_SAMPLE_RATES, default_clap_paths, default_plugin_scan_config, default_vst3_paths,
    is_plugin_path, latency_ms,
};
pub use time::{
    DEFAULT_BEATS_PER_BAR, DEFAULT_BPM, DEFAULT_SAMPLE_RATE, MIN_LENGTH_BEATS, beats_to_samples,
    format_bars_beats, format_mm_ss_mmm, nudge_beat_snapped, parse_bars_beats, parse_mm_ss_mmm,
    samples_to_beats,
};
pub use warp::{
    BeatsLoopMode, BeatsPreserve, MAX_CLIP_GAIN_DB, MAX_CLIP_GAIN_LINEAR,
    MAX_CLIP_TRANSPOSE_SEMITONES, MAX_SEG_BPM, MAX_STRETCH_RATIO, MIN_CLIP_GAIN_DB,
    MIN_CLIP_TRANSPOSE_SEMITONES, MIN_SEG_BPM, MIN_STRETCH_RATIO, MIN_WARP_MARKER_GAP,
    RENDER_VERSION, RenderCacheKey, WarpMap, WarpMarker, WarpMode, WarpSegment, WarpSettings,
    clip_gain_to_db, db_to_clip_gain, default_clip_gain, format_clip_gain_db,
    format_transpose_semitones, sanitize_clip_gain, sanitize_transpose_semitones,
};
