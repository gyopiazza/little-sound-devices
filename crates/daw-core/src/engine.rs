//! Lock-free UI <-> Audio Engine communication types.

use crate::audio::{AudioProcessor, MidiEventKind};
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
    /// Resolved 0-based external MIDI input port index (for `MidiInputSource::Device`).
    pub midi_in_port: Option<usize>,
    /// Resolved 0-based external MIDI output port index (for `MidiOutputDest::Device`).
    pub midi_out_port: Option<usize>,
    pub clips: Vec<Clip>,
    pub sends: Vec<SendLevel>,
}

/// Commands sent lock-free over `rtrb` from UI thread -> Audio thread.
pub enum EngineCommand {
    Play,
    Stop,
    SeekSamples(u64),
    SetBpm(f64),
    /// Replace track/return/master layout & clips (built on UI thread, swapped on RT thread;
    /// old buffers are pushed back to the drop queue so the RT thread never deallocates).
    SyncTracks {
        tracks: Vec<TrackRuntimeState>,
        returns: Vec<TrackRuntimeState>,
        master: TrackRuntimeState,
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
        midi_in_port: Option<usize>,
        midi_out_port: Option<usize>,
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
    pub sample_position: u64,
    pub sample_rate: u32,
    pub bpm: f64,
}
