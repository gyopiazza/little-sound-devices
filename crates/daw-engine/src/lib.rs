//! Lock-free real-time audio engine, mixer graph, Symphonia loader, and CPAL/ASIO backend.

pub mod analysis;
pub mod backend;
pub mod engine;
pub mod graph;
pub mod loader;
mod metronome;
pub mod midi;
mod preview;
pub mod render;

pub use analysis::{AudioAnalysis, BANDS, analyze};
pub use backend::{CpalBackend, DEFAULT_MAX_BLOCK_SIZE};
pub use engine::{AudioBenchResult, AudioEngine, OfflineDevice};
pub use graph::{
    create_meter_triple_buffer, AudioGraph, RetiredResource, SharedTransport, MAX_AUDIO_IN_SLOTS,
    MAX_DEVICES_PER_TRACK, MAX_MIDI_EVENTS, MAX_RETURNS, MAX_TRACKS,
};
pub use loader::{
    is_audio_file, is_midi_file, load_audio_file, load_midi_file, parse_midi_bytes, write_wav_f32,
    AudioLoader, LoadedMidi, AUDIO_EXTENSIONS, MIDI_EXTENSIONS,
};
pub use midi::{
    encode_raw_midi, list_midi_input_ports, list_midi_output_ports, parse_raw_midi,
    IncomingMidiEvent, MidiRuntime, OutgoingMidiEvent,
};
pub use render::{
    AudioRenderCompleted, AudioRenderRequest, AudioRenderService, render_audio_clip,
};
