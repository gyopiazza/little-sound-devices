//! Core domain model, zero-cost abstractions, and lock-free contracts for the DAW.
//!
//! `daw-core` has zero UI, OS, or audio-backend dependencies. Every upper layer
//! (`daw-host`, `daw-engine`, `apps/daw`) communicates through the types and
//! traits defined here so backends can be swapped without touching callers.

pub mod audio;
pub mod engine;
pub mod model;
pub mod plugin;
pub mod time;

pub use audio::{AudioBackend, AudioBuffer, AudioDeviceInfo, AudioProcessor, MidiEvent, MidiEventKind};
pub use engine::{EngineCommand, MeterLevel, MeterSnapshot, TrackRuntimeState, TransportSnapshot};
pub use model::{
    AudioClip, Clip, ClipId, ClipKind, DeviceId, DeviceSlot, MidiClip, MidiNote, Project,
    SendLevel, Track, TrackColor, TrackId, TrackKind,
};
pub use plugin::{PluginDescriptor, PluginFormat, PluginHost, PluginInstance, PluginKind};
pub use time::{format_mm_ss_mmm, format_bars_beats, samples_to_beats, beats_to_samples};
