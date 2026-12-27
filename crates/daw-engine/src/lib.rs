//! Lock-free real-time audio engine, mixer graph, Symphonia loader, and CPAL/ASIO backend.

pub mod analysis;
pub mod backend;
pub mod engine;
pub mod graph;
mod load;
pub mod loader;
mod metronome;
pub mod midi;
mod preview;
mod recorder;
mod realtime;
mod retired;
pub mod render;
mod render_files;
mod wav;
mod workers;

pub use analysis::{AudioAnalysis, BANDS, analyze};
pub use backend::{CpalBackend, DEFAULT_MAX_BLOCK_SIZE};
pub use engine::{AudioBenchOptions, AudioBenchResult, AudioEngine, OfflineDevice};
pub use graph::{
    create_meter_triple_buffer, AudioGraph, MAX_AUDIO_IN_SLOTS,
    MAX_DEVICES_PER_TRACK, MAX_HW_CHANNELS, MAX_MIDI_EVENTS, MAX_RETURNS, MAX_TRACKS,
};
pub use load::{AudioLoad, LoadSnapshot};
pub use loader::{
    is_audio_file, is_midi_file, load_audio_file, load_midi_file, parse_midi_bytes,
    AudioLoader, LoadedMidi, AUDIO_EXTENSIONS, MIDI_EXTENSIONS,
};
pub use midi::{
    list_midi_input_ports, list_midi_output_ports, IncomingMidiEvent, MidiRuntime,
    OutgoingMidiEvent,
};
pub use recorder::{RecordedTake, TakeProgress};
pub use retired::RetiredResource;
pub use render::{
    AudioRenderCompleted, AudioRenderRequest, AudioRenderService, render_audio_clip,
};
pub use render_files::RenderFiles;
pub use wav::write_wav_f32;
