//! Lock-free UI <-> Audio Engine communication types.

use crate::audio::{AudioProcessor, MidiEventKind};
use crate::automation::AutomationLane;
use crate::model::{Clip, DeviceId, MonitorMode, SendLevel, TrackId, TrackKind, TrackRouting};

/// Stereo peak meter level (linear amplitude `0.0..=2.0+`).
#[derive(Debug, Clone, Copy, Default)]
pub struct MeterLevel {
    pub left: f32,
    pub right: f32,
}

/// Runtime state of a track sent from UI to audio thread when tracks are added/synced.
#[derive(Debug, Clone)]
pub struct TrackRuntimeState {
    pub id: TrackId,
    pub kind: TrackKind,
    pub volume: f32,
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
    pub armed: bool,
    pub routing: TrackRouting,
    /// Resolved 0-based hardware audio input slot index (for `AudioInputSource::ExtIn` / `Device`).
    pub audio_in_slot: Option<usize>,
    /// Resolved 0-based external MIDI input port index (for `MidiInputSource::Device`).
    pub midi_in_port: Option<usize>,
    /// Resolved 0-based external MIDI output port index (for `MidiOutputDest::Device`).
    pub midi_out_port: Option<usize>,
    pub clips: Vec<Clip>,
    pub sends: Vec<SendLevel>,
    /// Active automation envelopes (lanes with at least one breakpoint).
    pub automation: Vec<AutomationLane>,
}

/// Fixed inline frame count per lock-free recorded audio chunk sent from RT -> UI thread.
pub const RECORD_AUDIO_CHUNK_FRAMES: usize = 256;

/// Lock-free, fixed-size stereo audio chunk captured on the real-time thread for an armed track.
#[derive(Debug, Clone, Copy)]
pub struct RecordedAudioChunk {
    pub track_id: TrackId,
    /// Timeline sample position of `left[0]` / `right[0]`.
    pub start_sample: u64,
    /// Number of valid frames in `left` / `right` (`1..=RECORD_AUDIO_CHUNK_FRAMES`).
    pub frames: u16,
    pub left: [f32; RECORD_AUDIO_CHUNK_FRAMES],
    pub right: [f32; RECORD_AUDIO_CHUNK_FRAMES],
}

/// Lock-free MIDI event captured on the real-time thread for an armed MIDI track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedMidiEvent {
    pub track_id: TrackId,
    /// Exact timeline sample position when the MIDI event arrived.
    pub sample_position: u64,
    pub event: MidiEventKind,
}

/// Commands sent lock-free over `rtrb` from UI thread -> Audio thread.
pub enum EngineCommand {
    Play,
    Stop,
    /// Optional sample-accurate auto-stop position (used by Play Selection).
    /// Cleared automatically when reached or on `Stop`.
    SetStopAtSample(Option<u64>),
    SetRecording(bool),
    SeekSamples(u64),
    SetBpm(f64),
    SetLoop {
        enabled: bool,
        start_beat: f64,
        end_beat: f64,
    },
    /// Replace track/return/master layout & clips (built on UI thread, swapped on RT thread;
    /// old buffers are pushed back to the drop queue so the RT thread never deallocates).
    SyncTracks {
        tracks: Vec<TrackRuntimeState>,
        returns: Vec<TrackRuntimeState>,
        master: TrackRuntimeState,
    },
    /// Replace only a single track's clips (preserving device chains, routing plan, and ramp state;
    /// old clip vector is pushed back to the drop queue so the RT thread never deallocates).
    SyncTrackClips {
        track_id: TrackId,
        clips: Vec<Clip>,
    },
    SetVolume {
        track_id: TrackId,
        volume: f32,
    },
    SetPan {
        track_id: TrackId,
        pan: f32,
    },
    SetMute {
        track_id: TrackId,
        muted: bool,
    },
    SetSolo {
        track_id: TrackId,
        soloed: bool,
    },
    SetArmed {
        track_id: TrackId,
        armed: bool,
    },
    SetMonitorMode {
        track_id: TrackId,
        monitor: MonitorMode,
    },
    SetTrackRouting {
        track_id: TrackId,
        routing: TrackRouting,
        audio_in_slot: Option<usize>,
        midi_in_port: Option<usize>,
        midi_out_port: Option<usize>,
    },
    /// Hot-attach or detach a hardware audio input stream slot without restarting output.
    SetAudioInputSlot {
        slot: usize,
        rx: Option<rtrb::Consumer<f32>>,
        channels: usize,
        sample_rate: u32,
    },
    SetSend {
        track_id: TrackId,
        return_id: TrackId,
        amount: f32,
    },
    InsertDevice {
        track_id: TrackId,
        device_id: DeviceId,
        processor: Box<dyn AudioProcessor>,
    },
    RemoveDevice {
        track_id: TrackId,
        device_id: DeviceId,
    },
    SetDeviceBypass {
        track_id: TrackId,
        device_id: DeviceId,
        bypassed: bool,
    },
    /// Replace a track's active automation envelopes (cheap live update while editing;
    /// the previous lanes are retired to the UI thread for deallocation).
    SetTrackAutomation {
        track_id: TrackId,
        lanes: Vec<AutomationLane>,
    },
    /// Immediate live MIDI event (e.g. piano roll key auditioning) delivered on the next audio block.
    LiveMidiEvent {
        track_id: TrackId,
        event: MidiEventKind,
    },
}

/// Snapshot published lock-free via `triple_buffer` from Audio thread -> UI thread.
#[derive(Debug, Clone)]
pub struct MeterSnapshot {
    pub track_meters: Vec<(TrackId, MeterLevel)>,
    pub return_meters: Vec<(TrackId, MeterLevel)>,
    pub master_meter: MeterLevel,
}

impl Default for MeterSnapshot {
    fn default() -> Self {
        Self {
            track_meters: Vec::new(),
            return_meters: Vec::new(),
            master_meter: MeterLevel::default(),
        }
    }
}

/// Lightweight transport telemetry read by the UI thread via atomics (zero locks).
#[derive(Debug, Clone, Copy, Default)]
pub struct TransportSnapshot {
    pub is_playing: bool,
    pub is_recording: bool,
    pub sample_position: u64,
    pub sample_rate: u32,
    pub bpm: f64,
}
