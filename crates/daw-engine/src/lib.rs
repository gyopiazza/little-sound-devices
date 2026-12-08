//! Lock-free real-time audio engine, mixer graph, Symphonia loader, and CPAL/ASIO backend.

pub mod backend;
pub mod engine;
pub mod graph;
pub mod loader;

pub use backend::{CpalBackend, DEFAULT_MAX_BLOCK_SIZE};
pub use engine::AudioEngine;
pub use graph::{
    create_meter_triple_buffer, AudioGraph, RetiredResource, SharedTransport,
    MAX_DEVICES_PER_TRACK, MAX_MIDI_EVENTS, MAX_RETURNS, MAX_TRACKS,
};
pub use loader::{load_audio_file, AudioLoader};
