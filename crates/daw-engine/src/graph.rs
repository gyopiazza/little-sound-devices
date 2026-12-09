//! Lock-free, zero-allocation real-time audio graph and mixer.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use atomic_float::AtomicF64;
use daw_core::{
    AudioChannel, AudioInputSource, AudioOutputDest, AudioProcessor, ClipKind, DeviceId,
    EngineCommand, MeterLevel, MeterSnapshot, MidiEvent, MidiEventKind, MidiInputSource,
    MidiOutputDest, MonitorMode, Project, TrackId, TrackKind, TrackRouting, TrackRuntimeState,
    TransportSnapshot, beats_to_samples, samples_to_beats,
};

use crate::midi::{IncomingMidiEvent, OutgoingMidiEvent};

/// Maximum number of Audio/MIDI tracks supported without RT allocation.
pub const MAX_TRACKS: usize = 128;
/// Maximum number of Return buses pre-allocated in the audio graph.
pub const MAX_RETURNS: usize = 16;
/// Maximum number of devices per track chain (stored inline, zero heap allocation).
pub const MAX_DEVICES_PER_TRACK: usize = 16;
/// Maximum number of MIDI events per track per audio block.
pub const MAX_MIDI_EVENTS: usize = 512;

/// Heap-allocated objects retired by the audio thread and dropped on the UI thread.
pub enum RetiredResource {
    TrackState(TrackRuntimeState),
    EmptyTrackVec(Vec<TrackRuntimeState>),
    Processor(Box<dyn AudioProcessor>),
}

/// Lock-free atomic transport telemetry shared between audio and UI threads.
#[derive(Debug)]
pub struct SharedTransport {
    is_playing: AtomicBool,
    sample_position: AtomicU64,
    sample_rate: AtomicU32,
    bpm: AtomicF64,
}

impl SharedTransport {
    pub fn new(sample_rate: u32, bpm: f64) -> Self {
        Self {
            is_playing: AtomicBool::new(false),
            sample_position: AtomicU64::new(0),
            sample_rate: AtomicU32::new(sample_rate),
            bpm: AtomicF64::new(bpm),
        }
    }

    #[inline]
    pub fn store(&self, is_playing: bool, sample_position: u64, sample_rate: u32, bpm: f64) {
        self.sample_position.store(sample_position, Ordering::Relaxed);
        self.sample_rate.store(sample_rate, Ordering::Relaxed);
        self.bpm.store(bpm, Ordering::Relaxed);
        self.is_playing.store(is_playing, Ordering::Release);
    }

    #[inline]
    pub fn snapshot(&self) -> TransportSnapshot {
        let is_playing = self.is_playing.load(Ordering::Acquire);
        TransportSnapshot {
            is_playing,
            sample_position: self.sample_position.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            bpm: self.bpm.load(Ordering::Relaxed),
        }
    }
}

/// Create a pre-allocated triple buffer for [`MeterSnapshot`] where all 3 slots
/// have pre-reserved `Vec` capacity (`MAX_TRACKS` / `MAX_RETURNS`) and length 0.
pub fn create_meter_triple_buffer(
) -> (triple_buffer::Input<MeterSnapshot>, triple_buffer::Output<MeterSnapshot>) {
    let initial = MeterSnapshot {
        track_meters: vec![(TrackId(0), MeterLevel::default()); MAX_TRACKS],
        return_meters: vec![(TrackId(0), MeterLevel::default()); MAX_RETURNS],
        master_meter: MeterLevel::default(),
    };
    let (mut tx, mut rx) = triple_buffer::triple_buffer(&initial);

    // Clear all 3 underlying slots on the UI thread while preserving their Vec capacity.
    for _ in 0..3 {
        let buf = tx.input_buffer_mut();
        buf.track_meters.clear();
        buf.return_meters.clear();
        buf.master_meter = MeterLevel::default();
        tx.publish();
        let _ = rx.read();
    }

    (tx, rx)
}

struct DeviceNode {
    id: DeviceId,
    bypassed: bool,
    processor: Box<dyn AudioProcessor>,
}

/// Fixed-capacity inline device chain (zero heap allocations on insert/remove/move).
struct DeviceChain {
    slots: [Option<DeviceNode>; MAX_DEVICES_PER_TRACK],
    len: usize,
}

impl DeviceChain {
    const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_DEVICES_PER_TRACK],
            len: 0,
        }
    }

    #[inline]
    fn has_active(&self) -> bool {
        self.slots[..self.len]
            .iter()
            .flatten()
            .any(|d| !d.bypassed)
    }

    fn insert(&mut self, node: DeviceNode) -> Option<Box<dyn AudioProcessor>> {
        if self.len < MAX_DEVICES_PER_TRACK {
            self.slots[self.len] = Some(node);
            self.len += 1;
            None
        } else {
            Some(node.processor)
        }
    }

    fn remove(&mut self, device_id: DeviceId) -> Option<DeviceNode> {
        let pos = self.slots[..self.len]
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|d| d.id == device_id))?;
        let removed = self.slots[pos].take();
        for i in pos..self.len - 1 {
            self.slots[i] = self.slots[i + 1].take();
        }
        self.len -= 1;
        removed
    }

    fn set_bypass(&mut self, device_id: DeviceId, bypassed: bool) -> bool {
        for node in self.slots[..self.len].iter_mut().flatten() {
            if node.id == device_id {
                node.bypassed = bypassed;
                return true;
            }
        }
        false
    }

    fn prepare_all(&mut self, sample_rate: f64, max_block_size: usize) {
        for node in self.slots[..self.len].iter_mut().flatten() {
            node.processor.prepare(sample_rate, max_block_size);
        }
    }

    fn process_in_place(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi: &[MidiEvent],
        bpm: f64,
        is_playing: bool,
        sample_position: u64,
    ) {
        for node in self.slots[..self.len].iter_mut().flatten() {
            if !node.bypassed {
                node.processor
                    .process(left, right, midi, bpm, is_playing, sample_position);
            }
        }
    }

    fn retire_all(&mut self, drop_tx: &mut rtrb::Producer<RetiredResource>) {
        for slot in &mut self.slots[..self.len] {
            if let Some(node) = slot.take() {
                let _ = drop_tx.push(RetiredResource::Processor(node.processor));
            }
        }
        self.len = 0;
    }
}

/// Maximum number of queued live MIDI audition events per track per block (inline, zero alloc).
const MAX_LIVE_MIDI_EVENTS: usize = 32;
/// Maximum number of external MIDI events drained per audio block.
const MAX_EXT_MIDI_PER_BLOCK: usize = 256;
/// Maximum hardware channels supported for direct `Ext. Out` / `Ext. In`.
const MAX_HW_CHANNELS: usize = 16;

struct TrackNode {
    state: TrackRuntimeState,
    devices: DeviceChain,
    /// 128-bit bitset tracking currently sounding MIDI notes (0..=127) for clean NoteOff on Stop/Seek.
    active_notes: [u64; 2],
    pending_all_notes_off: bool,
    live_midi: [Option<MidiEventKind>; MAX_LIVE_MIDI_EVENTS],
    live_midi_len: usize,
    /// MIDI events pushed to this track from another track's `MidiOutputDest::Track`.
    routed_midi: [Option<MidiEvent>; MAX_LIVE_MIDI_EVENTS],
    routed_midi_len: usize,
    /// Snapshot of MIDI events processed by this track in the current block (for `MidiInputSource::Track`).
    last_midi: [Option<MidiEvent>; MAX_LIVE_MIDI_EVENTS],
    last_midi_len: usize,
}

impl TrackNode {
    fn new(state: TrackRuntimeState) -> Self {
        Self {
            state,
            devices: DeviceChain::new(),
            active_notes: [0, 0],
            pending_all_notes_off: false,
            live_midi: [None; MAX_LIVE_MIDI_EVENTS],
            live_midi_len: 0,
            routed_midi: [None; MAX_LIVE_MIDI_EVENTS],
            routed_midi_len: 0,
            last_midi: [None; MAX_LIVE_MIDI_EVENTS],
            last_midi_len: 0,
        }
    }

    #[inline]
    fn is_monitoring(&self) -> bool {
        if !self.state.routing.has_input(self.state.kind) {
            return false;
        }
        match self.state.routing.monitor {
            MonitorMode::In => true,
            MonitorMode::Auto => self.state.armed,
            MonitorMode::Off => false,
        }
    }

    #[inline]
    fn push_routed_midi(&mut self, event: MidiEvent) {
        if self.routed_midi_len < MAX_LIVE_MIDI_EVENTS {
            self.routed_midi[self.routed_midi_len] = Some(event);
            self.routed_midi_len += 1;
        }
    }

    fn drain_routed_midi_to(&mut self, midi_buf: &mut Vec<MidiEvent>) {
        for slot in &mut self.routed_midi[..self.routed_midi_len] {
            if let Some(ev) = slot.take() {
                push_midi(midi_buf, ev);
            }
        }
        self.routed_midi_len = 0;
    }

    fn record_last_midi(&mut self, midi_buf: &[MidiEvent]) {
        self.last_midi_len = 0;
        for &ev in midi_buf.iter().take(MAX_LIVE_MIDI_EVENTS) {
            self.last_midi[self.last_midi_len] = Some(ev);
            self.last_midi_len += 1;
        }
    }

    #[inline]
    fn push_live_midi(&mut self, event: MidiEventKind) {
        if self.live_midi_len < MAX_LIVE_MIDI_EVENTS {
            self.live_midi[self.live_midi_len] = Some(event);
            self.live_midi_len += 1;
        }
    }

    fn drain_live_midi_to(&mut self, midi_buf: &mut Vec<MidiEvent>) {
        for slot in &mut self.live_midi[..self.live_midi_len] {
            if let Some(kind) = slot.take() {
                push_midi(
                    midi_buf,
                    MidiEvent {
                        sample_offset: 0,
                        kind,
                    },
                );
            }
        }
        self.live_midi_len = 0;
    }

    #[inline]
    fn has_active_notes(&self) -> bool {
        (self.active_notes[0] | self.active_notes[1]) != 0
    }

    fn flush_active_notes_to_midi(&mut self, midi_buf: &mut Vec<MidiEvent>) {
        for word_idx in 0..2 {
            let mut bits = self.active_notes[word_idx];
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                let pitch = (word_idx * 64 + bit) as u8;
                push_midi(
                    midi_buf,
                    MidiEvent {
                        sample_offset: 0,
                        kind: MidiEventKind::NoteOff {
                            channel: 0,
                            note: pitch,
                            velocity: 0,
                        },
                    },
                );
                bits &= bits - 1;
            }
            self.active_notes[word_idx] = 0;
        }
        push_midi(
            midi_buf,
            MidiEvent {
                sample_offset: 0,
                kind: MidiEventKind::ControlChange {
                    channel: 0,
                    controller: 123, // All Notes Off
                    value: 0,
                },
            },
        );
        self.pending_all_notes_off = false;
    }
}

#[inline]
fn push_midi(buf: &mut Vec<MidiEvent>, event: MidiEvent) {
    if buf.len() < buf.capacity() {
        buf.push(event);
    }
}

/// Constant-power stereo balance/pan gains with unity `(1.0, 1.0)` at center (`pan == 0.0`).
#[inline]
fn pan_gains(pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    if p < 0.0 {
        (1.0, (-p * std::f32::consts::FRAC_PI_2).cos())
    } else if p > 0.0 {
        ((p * std::f32::consts::FRAC_PI_2).cos(), 1.0)
    } else {
        (1.0, 1.0)
    }
}

/// Real-time audio graph and mixer executed inside the audio callback thread.
pub struct AudioGraph {
    sample_rate: u32,
    max_block_size: usize,
    bpm: f64,
    is_playing: bool,
    sample_position: u64,

    tracks: Vec<TrackNode>,
    returns: Vec<TrackNode>,
    master: TrackNode,
    saved_devices: Vec<(TrackId, DeviceChain, [u64; 2])>,

    track_left: Vec<f32>,
    track_right: Vec<f32>,
    /// Per-track post-fader output bus (for `AudioInputSource::Track`).
    track_out_left: Vec<Vec<f32>>,
    track_out_right: Vec<Vec<f32>>,
    /// Per-track routed input bus (for `AudioOutputDest::Track`).
    track_in_bus_left: Vec<Vec<f32>>,
    track_in_bus_right: Vec<Vec<f32>>,
    return_left: [Vec<f32>; MAX_RETURNS],
    return_right: [Vec<f32>; MAX_RETURNS],
    master_left: Vec<f32>,
    master_right: Vec<f32>,
    midi_buf: Vec<MidiEvent>,

    /// Optional lock-free external audio input stream consumer (interleaved `f32`).
    ext_in_rx: Option<rtrb::Consumer<f32>>,
    ext_in_channels: usize,
    ext_in_buf: Vec<f32>,

    /// Optional lock-free external MIDI input/output ring buffers.
    midi_in_rx: Option<rtrb::Consumer<IncomingMidiEvent>>,
    midi_in_frame: Vec<IncomingMidiEvent>,
    midi_out_tx: Option<rtrb::Producer<OutgoingMidiEvent>>,

    cmd_rx: rtrb::Consumer<EngineCommand>,
    drop_tx: rtrb::Producer<RetiredResource>,
    meter_tx: triple_buffer::Input<MeterSnapshot>,
    transport: Arc<SharedTransport>,
}

impl AudioGraph {
    pub fn new(
        sample_rate: u32,
        max_block_size: usize,
        cmd_rx: rtrb::Consumer<EngineCommand>,
        drop_tx: rtrb::Producer<RetiredResource>,
        meter_tx: triple_buffer::Input<MeterSnapshot>,
        transport: Arc<SharedTransport>,
    ) -> Self {
        let block = max_block_size.max(64);
        let master_state = TrackRuntimeState {
            id: Project::MASTER_ID,
            kind: TrackKind::Master,
            volume: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            armed: false,
            routing: TrackRouting::default_for(TrackKind::Master),
            midi_in_port: None,
            midi_out_port: None,
            clips: Vec::new(),
            sends: Vec::new(),
        };

        let graph = Self {
            sample_rate: sample_rate.max(1),
            max_block_size: block,
            bpm: 120.0,
            is_playing: false,
            sample_position: 0,
            tracks: Vec::with_capacity(MAX_TRACKS),
            returns: Vec::with_capacity(MAX_RETURNS),
            master: TrackNode::new(master_state),
            saved_devices: Vec::with_capacity(MAX_TRACKS),
            track_left: vec![0.0; block],
            track_right: vec![0.0; block],
            track_out_left: (0..MAX_TRACKS).map(|_| vec![0.0; block]).collect(),
            track_out_right: (0..MAX_TRACKS).map(|_| vec![0.0; block]).collect(),
            track_in_bus_left: (0..MAX_TRACKS).map(|_| vec![0.0; block]).collect(),
            track_in_bus_right: (0..MAX_TRACKS).map(|_| vec![0.0; block]).collect(),
            return_left: std::array::from_fn(|_| vec![0.0; block]),
            return_right: std::array::from_fn(|_| vec![0.0; block]),
            master_left: vec![0.0; block],
            master_right: vec![0.0; block],
            midi_buf: Vec::with_capacity(MAX_MIDI_EVENTS),
            ext_in_rx: None,
            ext_in_channels: 0,
            ext_in_buf: vec![0.0; block * MAX_HW_CHANNELS],
            midi_in_rx: None,
            midi_in_frame: Vec::with_capacity(MAX_EXT_MIDI_PER_BLOCK),
            midi_out_tx: None,
            cmd_rx,
            drop_tx,
            meter_tx,
            transport,
        };
        graph.transport.store(false, 0, graph.sample_rate, graph.bpm);
        graph
    }

    /// Attach an external hardware audio input ring buffer (called off the RT thread before streaming).
    pub fn set_audio_input(&mut self, rx: rtrb::Consumer<f32>, channels: usize) {
        self.ext_in_rx = Some(rx);
        self.ext_in_channels = channels.clamp(1, MAX_HW_CHANNELS);
    }

    /// Attach external MIDI input/output lock-free ring buffers (called off the RT thread before streaming).
    pub fn set_midi_io(
        &mut self,
        midi_in_rx: rtrb::Consumer<IncomingMidiEvent>,
        midi_out_tx: rtrb::Producer<OutgoingMidiEvent>,
    ) {
        self.midi_in_rx = Some(midi_in_rx);
        self.midi_out_tx = Some(midi_out_tx);
    }

    /// Resize pre-allocated scratch buffers and prepare all loaded devices.
    /// Must be called off the audio thread before streaming starts.
    pub fn prepare(&mut self, sample_rate: u32, max_block_size: usize) {
        let sr = sample_rate.max(1);
        let block = max_block_size.max(64);
        self.sample_rate = sr;
        self.max_block_size = block;

        self.track_left.resize(block, 0.0);
        self.track_right.resize(block, 0.0);
        for i in 0..MAX_TRACKS {
            self.track_out_left[i].resize(block, 0.0);
            self.track_out_right[i].resize(block, 0.0);
            self.track_in_bus_left[i].resize(block, 0.0);
            self.track_in_bus_right[i].resize(block, 0.0);
        }
        self.ext_in_buf.resize(block * MAX_HW_CHANNELS, 0.0);
        for i in 0..MAX_RETURNS {
            self.return_left[i].resize(block, 0.0);
            self.return_right[i].resize(block, 0.0);
        }
        self.master_left.resize(block, 0.0);
        self.master_right.resize(block, 0.0);

        let sr_f64 = sr as f64;
        for t in &mut self.tracks {
            t.devices.prepare_all(sr_f64, block);
        }
        for r in &mut self.returns {
            r.devices.prepare_all(sr_f64, block);
        }
        self.master.devices.prepare_all(sr_f64, block);
        self.transport
            .store(self.is_playing, self.sample_position, self.sample_rate, self.bpm);
    }

    #[inline]
    fn has_any_active_device(&self) -> bool {
        self.master.devices.has_active()
            || self.tracks.iter().any(|t| t.devices.has_active())
            || self.returns.iter().any(|r| r.devices.has_active())
    }

    #[inline]
    fn has_any_monitoring_track(&self) -> bool {
        self.tracks.iter().any(|t| t.is_monitoring())
    }

    fn find_track_mut(&mut self, track_id: TrackId) -> Option<&mut TrackNode> {
        if self.master.state.id == track_id {
            return Some(&mut self.master);
        }
        if let Some(t) = self.tracks.iter_mut().find(|t| t.state.id == track_id) {
            return Some(t);
        }
        self.returns.iter_mut().find(|r| r.state.id == track_id)
    }

    fn mark_all_midi_notes_off(&mut self) {
        for t in &mut self.tracks {
            if t.state.kind == TrackKind::Midi && t.has_active_notes() {
                t.pending_all_notes_off = true;
            }
        }
    }

    fn sync_track_list(
        dest: &mut Vec<TrackNode>,
        mut incoming: Vec<TrackRuntimeState>,
        saved: &mut Vec<(TrackId, DeviceChain, [u64; 2])>,
        drop_tx: &mut rtrb::Producer<RetiredResource>,
    ) {
        saved.clear();
        while let Some(node) = dest.pop() {
            if saved.len() < saved.capacity() {
                saved.push((node.state.id, node.devices, node.active_notes));
            } else {
                let mut devs = node.devices;
                devs.retire_all(drop_tx);
            }
            let _ = drop_tx.push(RetiredResource::TrackState(node.state));
        }

        for state in incoming.drain(..) {
            let (devices, active_notes) = if let Some(pos) =
                saved.iter().position(|(id, _, _)| *id == state.id)
            {
                let (_, devs, notes) = saved.swap_remove(pos);
                (devs, notes)
            } else {
                (DeviceChain::new(), [0, 0])
            };

            if dest.len() < dest.capacity() {
                dest.push(TrackNode {
                    state,
                    devices,
                    active_notes,
                    pending_all_notes_off: false,
                    live_midi: [None; MAX_LIVE_MIDI_EVENTS],
                    live_midi_len: 0,
                    routed_midi: [None; MAX_LIVE_MIDI_EVENTS],
                    routed_midi_len: 0,
                    last_midi: [None; MAX_LIVE_MIDI_EVENTS],
                    last_midi_len: 0,
                });
            } else {
                let mut devs = devices;
                devs.retire_all(drop_tx);
                let _ = drop_tx.push(RetiredResource::TrackState(state));
            }
        }

        // Retire any processors that belonged to removed tracks.
        while let Some((_, mut devs, _)) = saved.pop() {
            devs.retire_all(drop_tx);
        }

        // Retire the outer Vec backing buffer on the UI thread (zero RT drop).
        let _ = drop_tx.push(RetiredResource::EmptyTrackVec(incoming));
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                EngineCommand::Play => {
                    self.is_playing = true;
                }
                EngineCommand::Stop => {
                    if self.is_playing {
                        self.is_playing = false;
                        self.mark_all_midi_notes_off();
                    }
                }
                EngineCommand::SeekSamples(pos) => {
                    self.sample_position = pos;
                    self.mark_all_midi_notes_off();
                }
                EngineCommand::SetBpm(bpm) => {
                    if bpm.is_finite() && bpm > 0.0 {
                        self.bpm = bpm.clamp(20.0, 999.0);
                    }
                }
                EngineCommand::SyncTracks {
                    tracks,
                    returns,
                    master,
                } => {
                    let old_master = std::mem::replace(&mut self.master.state, master);
                    let _ = self.drop_tx.push(RetiredResource::TrackState(old_master));

                    Self::sync_track_list(
                        &mut self.tracks,
                        tracks,
                        &mut self.saved_devices,
                        &mut self.drop_tx,
                    );
                    Self::sync_track_list(
                        &mut self.returns,
                        returns,
                        &mut self.saved_devices,
                        &mut self.drop_tx,
                    );
                }
                EngineCommand::SetVolume { track_id, volume } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.volume = volume.max(0.0);
                    }
                }
                EngineCommand::SetPan { track_id, pan } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.pan = pan.clamp(-1.0, 1.0);
                    }
                }
                EngineCommand::SetMute { track_id, muted } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.muted = muted;
                    }
                }
                EngineCommand::SetSolo { track_id, soloed } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.soloed = soloed;
                    }
                }
                EngineCommand::SetArmed { track_id, armed } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.armed = armed;
                    }
                }
                EngineCommand::SetMonitorMode { track_id, monitor } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.routing.monitor = monitor;
                    }
                }
                EngineCommand::SetTrackRouting {
                    track_id,
                    routing,
                    midi_in_port,
                    midi_out_port,
                } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.routing = routing;
                        t.state.midi_in_port = midi_in_port;
                        t.state.midi_out_port = midi_out_port;
                    }
                }
                EngineCommand::SetSend {
                    track_id,
                    return_id,
                    amount,
                } => {
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.state.id == track_id) {
                        if let Some(send) =
                            t.state.sends.iter_mut().find(|s| s.return_id == return_id)
                        {
                            send.amount = amount.clamp(0.0, 1.0);
                        }
                    }
                }
                EngineCommand::InsertDevice {
                    track_id,
                    device_id,
                    mut processor,
                } => {
                    let sr = self.sample_rate as f64;
                    let block = self.max_block_size;
                    processor.prepare(sr, block);
                    let node = DeviceNode {
                        id: device_id,
                        bypassed: false,
                        processor,
                    };
                    let rejected = if let Some(t) = self.find_track_mut(track_id) {
                        t.devices.insert(node)
                    } else {
                        Some(node.processor)
                    };
                    if let Some(proc) = rejected {
                        let _ = self.drop_tx.push(RetiredResource::Processor(proc));
                    }
                }
                EngineCommand::RemoveDevice {
                    track_id,
                    device_id,
                } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        if let Some(removed) = t.devices.remove(device_id) {
                            let _ = self
                                .drop_tx
                                .push(RetiredResource::Processor(removed.processor));
                        }
                    }
                }
                EngineCommand::SetDeviceBypass {
                    track_id,
                    device_id,
                    bypassed,
                } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.devices.set_bypass(device_id, bypassed);
                    }
                }
                EngineCommand::LiveMidiEvent { track_id, event } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.push_live_midi(event);
                    }
                }
            }
        }
    }

    /// Process an interleaved output audio buffer on the real-time audio thread.
    ///
    /// Performs zero heap allocations, zero locks, and zero `drop()` calls on heap objects.
    pub fn process_block(&mut self, out_interleaved: &mut [f32], channels: usize) {
        self.drain_commands();

        if channels == 0 || out_interleaved.is_empty() {
            self.transport
                .store(self.is_playing, self.sample_position, self.sample_rate, self.bpm);
            return;
        }

        // Fast idle path: near-0% CPU when stopped and no active plugins or monitoring tracks.
        if !self.is_playing
            && !self.has_any_active_device()
            && !self.has_any_monitoring_track()
        {
            // Drain any unread external audio/MIDI inputs so ring buffers stay fresh.
            if let Some(ref mut rx) = self.ext_in_rx {
                while rx.pop().is_ok() {}
            }
            if let Some(ref mut rx) = self.midi_in_rx {
                while rx.pop().is_ok() {}
            }
            out_interleaved.fill(0.0);
            for t in &mut self.tracks {
                t.active_notes = [0, 0];
                t.pending_all_notes_off = false;
            }
            self.publish_zero_meters();
            self.transport
                .store(false, self.sample_position, self.sample_rate, self.bpm);
            return;
        }

        let total_frames = out_interleaved.len() / channels;
        let mut frame_offset = 0;

        while frame_offset < total_frames {
            let frames = (total_frames - frame_offset).min(self.max_block_size);
            let slice_start = frame_offset * channels;
            let slice_end = (frame_offset + frames) * channels;
            self.process_chunk(&mut out_interleaved[slice_start..slice_end], frames, channels);
            frame_offset += frames;
        }

        self.transport
            .store(self.is_playing, self.sample_position, self.sample_rate, self.bpm);
    }

    fn process_chunk(&mut self, out_interleaved: &mut [f32], frames: usize, channels: usize) {
        let sr = self.sample_rate as f64;
        let bpm = self.bpm;
        let is_playing = self.is_playing;
        let block_start = self.sample_position;
        let block_end = block_start + frames as u64;

        // Zero output, master, and active return buses.
        out_interleaved.fill(0.0);
        self.master_left[..frames].fill(0.0);
        self.master_right[..frames].fill(0.0);
        let active_returns = self.returns.len().min(MAX_RETURNS);
        for r in 0..active_returns {
            self.return_left[r][..frames].fill(0.0);
            self.return_right[r][..frames].fill(0.0);
        }

        // Drain external hardware audio input into pre-allocated scratch buffer.
        let ext_in_ch = self.ext_in_channels;
        if let Some(ref mut rx) = self.ext_in_rx {
            let needed = (frames * ext_in_ch).min(self.ext_in_buf.len());
            self.ext_in_buf[..needed].fill(0.0);
            for sample in &mut self.ext_in_buf[..needed] {
                if let Ok(v) = rx.pop() {
                    *sample = v;
                } else {
                    break;
                }
            }
        }

        // Drain external MIDI input events for this block.
        self.midi_in_frame.clear();
        if let Some(ref mut rx) = self.midi_in_rx {
            while self.midi_in_frame.len() < self.midi_in_frame.capacity() {
                if let Ok(ev) = rx.pop() {
                    self.midi_in_frame.push(ev);
                } else {
                    break;
                }
            }
        }

        let any_track_soloed = self.tracks.iter().any(|t| t.state.soloed);
        let any_return_soloed = self.returns.iter().any(|r| r.state.soloed);

        let meter_buf = self.meter_tx.input_buffer_mut();
        meter_buf.track_meters.clear();
        meter_buf.return_meters.clear();

        // 1. Process Audio & MIDI tracks.
        let track_count = self.tracks.len().min(MAX_TRACKS);
        for track_idx in 0..track_count {
            let audible = !self.tracks[track_idx].state.muted
                && (!any_track_soloed || self.tracks[track_idx].state.soloed);
            let has_devices = self.tracks[track_idx].devices.has_active();
            let monitoring = self.tracks[track_idx].is_monitoring();

            if !audible && !has_devices && !monitoring {
                self.track_out_left[track_idx][..frames].fill(0.0);
                self.track_out_right[track_idx][..frames].fill(0.0);
                self.track_in_bus_left[track_idx][..frames].fill(0.0);
                self.track_in_bus_right[track_idx][..frames].fill(0.0);
                self.tracks[track_idx].last_midi_len = 0;
                if meter_buf.track_meters.len() < meter_buf.track_meters.capacity() {
                    meter_buf
                        .track_meters
                        .push((self.tracks[track_idx].state.id, MeterLevel::default()));
                }
                continue;
            }

            let t_l = &mut self.track_left[..frames];
            let t_r = &mut self.track_right[..frames];
            // Seed with any audio pushed to this track via another track's `AudioOutputDest::Track`.
            let in_bus_l = &mut self.track_in_bus_left[track_idx][..frames];
            let in_bus_r = &mut self.track_in_bus_right[track_idx][..frames];
            t_l.copy_from_slice(in_bus_l);
            t_r.copy_from_slice(in_bus_r);
            in_bus_l.fill(0.0);
            in_bus_r.fill(0.0);

            self.midi_buf.clear();

            if self.tracks[track_idx].pending_all_notes_off {
                self.tracks[track_idx].flush_active_notes_to_midi(&mut self.midi_buf);
            }

            if self.tracks[track_idx].live_midi_len > 0 {
                if audible {
                    self.tracks[track_idx].drain_live_midi_to(&mut self.midi_buf);
                } else {
                    self.tracks[track_idx].live_midi_len = 0;
                }
            }

            // Drain any MIDI pushed to this track via another track's `MidiOutputDest::Track`.
            if self.tracks[track_idx].routed_midi_len > 0 {
                if audible || monitoring {
                    self.tracks[track_idx].drain_routed_midi_to(&mut self.midi_buf);
                } else {
                    self.tracks[track_idx].routed_midi_len = 0;
                }
            }

            let track_kind = self.tracks[track_idx].state.kind;

            // Input monitoring (Audio From / MIDI From)
            if monitoring {
                match track_kind {
                    TrackKind::Audio => match self.tracks[track_idx].state.routing.audio_in {
                        AudioInputSource::ExtIn => {
                            if ext_in_ch > 0 {
                                mix_ext_audio_in(
                                    &self.ext_in_buf,
                                    ext_in_ch,
                                    self.tracks[track_idx].state.routing.audio_in_channel,
                                    t_l,
                                    t_r,
                                    frames,
                                );
                            }
                        }
                        AudioInputSource::Track(src_id) => {
                            if let Some(src_idx) = self.tracks[..track_count]
                                .iter()
                                .position(|t| t.state.id == src_id && t.state.id != self.tracks[track_idx].state.id)
                            {
                                let s_l = &self.track_out_left[src_idx][..frames];
                                let s_r = &self.track_out_right[src_idx][..frames];
                                for i in 0..frames {
                                    t_l[i] += s_l[i];
                                    t_r[i] += s_r[i];
                                }
                            }
                        }
                        AudioInputSource::NoInput => {}
                    },
                    TrackKind::Midi => {
                        let ch_filter = self.tracks[track_idx].state.routing.midi_in_channel;
                        match self.tracks[track_idx].state.routing.midi_in {
                            MidiInputSource::AllIns => {
                                for incoming in &self.midi_in_frame {
                                    if ch_filter.matches_zero_based(midi_event_channel(incoming.event)) {
                                        push_midi(
                                            &mut self.midi_buf,
                                            MidiEvent {
                                                sample_offset: 0,
                                                kind: incoming.event,
                                            },
                                        );
                                    }
                                }
                            }
                            MidiInputSource::Device(_) => {
                                if let Some(target_port) = self.tracks[track_idx].state.midi_in_port {
                                    for incoming in &self.midi_in_frame {
                                        if incoming.port_idx == target_port
                                            && ch_filter.matches_zero_based(midi_event_channel(incoming.event))
                                        {
                                            push_midi(
                                                &mut self.midi_buf,
                                                MidiEvent {
                                                    sample_offset: 0,
                                                    kind: incoming.event,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            MidiInputSource::Track(src_id) => {
                                if let Some(src_idx) = self.tracks[..track_count]
                                    .iter()
                                    .position(|t| t.state.id == src_id && t.state.id != self.tracks[track_idx].state.id)
                                {
                                    let len = self.tracks[src_idx].last_midi_len;
                                    for i in 0..len {
                                        if let Some(ev) = self.tracks[src_idx].last_midi[i] {
                                            if ch_filter.matches_zero_based(midi_event_channel(ev.kind)) {
                                                push_midi(&mut self.midi_buf, ev);
                                            }
                                        }
                                    }
                                }
                            }
                            MidiInputSource::NoInput => {}
                        }
                    }
                    TrackKind::Return | TrackKind::Master => {}
                }
            }

            // Clip playback (muted while actively monitoring input, matching Ableton Live)
            if is_playing && audible && !monitoring {
                match track_kind {
                    TrackKind::Audio => {
                        mix_audio_clips(
                            &self.tracks[track_idx].state.clips,
                            t_l,
                            t_r,
                            block_start,
                            block_end,
                            self.sample_rate,
                            bpm,
                        );
                    }
                    TrackKind::Midi => {
                        collect_midi_events(
                            &mut self.tracks[track_idx],
                            &mut self.midi_buf,
                            block_start,
                            block_end,
                            sr,
                            bpm,
                        );
                    }
                    TrackKind::Return | TrackKind::Master => {}
                }
            }

            // Record MIDI events processed on this track so downstream tracks can tap `MIDI From`.
            if track_kind == TrackKind::Midi {
                self.tracks[track_idx].record_last_midi(&self.midi_buf);
            }

            if has_devices {
                self.tracks[track_idx].devices.process_in_place(
                    t_l,
                    t_r,
                    &self.midi_buf,
                    bpm,
                    is_playing,
                    block_start,
                );
            }

            // MIDI To routing (when a MIDI track has no audio devices or routes MIDI out)
            if track_kind == TrackKind::Midi && audible && !self.midi_buf.is_empty() {
                let out_ch = self.tracks[track_idx]
                    .state
                    .routing
                    .midi_out_channel
                    .clamp(1, 16)
                    - 1;
                match self.tracks[track_idx].state.routing.midi_out {
                    MidiOutputDest::Device(_) => {
                        if let (Some(port_idx), Some(ref mut tx)) = (
                            self.tracks[track_idx].state.midi_out_port,
                            self.midi_out_tx.as_mut(),
                        ) {
                            for ev in &self.midi_buf {
                                let _ = tx.push(OutgoingMidiEvent {
                                    port_idx,
                                    event: rewrite_midi_channel(ev.kind, out_ch),
                                });
                            }
                        }
                    }
                    MidiOutputDest::Track(dest_id) => {
                        if let Some(dest_idx) = self.tracks[..track_count]
                            .iter()
                            .position(|t| t.state.id == dest_id && t.state.id != self.tracks[track_idx].state.id)
                        {
                            for ev in &self.midi_buf {
                                self.tracks[dest_idx].push_routed_midi(MidiEvent {
                                    sample_offset: ev.sample_offset,
                                    kind: rewrite_midi_channel(ev.kind, out_ch),
                                });
                            }
                        }
                    }
                    MidiOutputDest::NoOutput => {}
                }
            }

            let mut peak_l = 0.0f32;
            let mut peak_r = 0.0f32;

            if audible {
                let (pan_l, pan_r) = pan_gains(self.tracks[track_idx].state.pan);
                let gain_l = self.tracks[track_idx].state.volume * pan_l;
                let gain_r = self.tracks[track_idx].state.volume * pan_r;

                let out_l = &mut self.track_out_left[track_idx][..frames];
                let out_r = &mut self.track_out_right[track_idx][..frames];
                for i in 0..frames {
                    let l = t_l[i] * gain_l;
                    let r = t_r[i] * gain_r;
                    t_l[i] = l;
                    t_r[i] = r;
                    out_l[i] = l;
                    out_r[i] = r;
                    peak_l = peak_l.max(l.abs());
                    peak_r = peak_r.max(r.abs());
                }

                // Route main audio output according to `AudioOutputDest`.
                match self.tracks[track_idx].state.routing.audio_out {
                    AudioOutputDest::Master => {
                        for i in 0..frames {
                            self.master_left[i] += t_l[i];
                            self.master_right[i] += t_r[i];
                        }
                    }
                    AudioOutputDest::SendsOnly => {
                        // Intentionally bypasses Master; sends below still receive signal.
                    }
                    AudioOutputDest::ExtOut => {
                        add_to_hw_out(
                            out_interleaved,
                            channels,
                            self.tracks[track_idx].state.routing.audio_out_channel,
                            t_l,
                            t_r,
                            frames,
                        );
                    }
                    AudioOutputDest::Track(dest_id) => {
                        if let Some(dest_idx) = self.tracks[..track_count]
                            .iter()
                            .position(|t| t.state.id == dest_id && t.state.id != self.tracks[track_idx].state.id)
                        {
                            let d_l = &mut self.track_in_bus_left[dest_idx][..frames];
                            let d_r = &mut self.track_in_bus_right[dest_idx][..frames];
                            for i in 0..frames {
                                d_l[i] += t_l[i];
                                d_r[i] += t_r[i];
                            }
                        }
                    }
                }

                // Post-fader sends to Return buses.
                for send in &self.tracks[track_idx].state.sends {
                    if send.amount <= 0.0 {
                        continue;
                    }
                    if let Some(ret_idx) = self.returns[..active_returns]
                        .iter()
                        .position(|r| r.state.id == send.return_id)
                    {
                        let amt = send.amount;
                        let r_l = &mut self.return_left[ret_idx][..frames];
                        let r_r = &mut self.return_right[ret_idx][..frames];
                        for i in 0..frames {
                            r_l[i] += t_l[i] * amt;
                            r_r[i] += t_r[i] * amt;
                        }
                    }
                }
            } else {
                self.track_out_left[track_idx][..frames].fill(0.0);
                self.track_out_right[track_idx][..frames].fill(0.0);
            }

            if meter_buf.track_meters.len() < meter_buf.track_meters.capacity() {
                meter_buf.track_meters.push((
                    self.tracks[track_idx].state.id,
                    MeterLevel {
                        left: peak_l,
                        right: peak_r,
                    },
                ));
            }
        }

        // 2. Process Return tracks.
        for ret_idx in 0..active_returns {
            let ret = &mut self.returns[ret_idx];
            let audible = !ret.state.muted && (!any_return_soloed || ret.state.soloed);
            let r_l = &mut self.return_left[ret_idx][..frames];
            let r_r = &mut self.return_right[ret_idx][..frames];

            if ret.devices.has_active() {
                ret.devices
                    .process_in_place(r_l, r_r, &[], bpm, is_playing, block_start);
            }

            let mut peak_l = 0.0f32;
            let mut peak_r = 0.0f32;

            if audible {
                let (pan_l, pan_r) = pan_gains(ret.state.pan);
                let gain_l = ret.state.volume * pan_l;
                let gain_r = ret.state.volume * pan_r;

                for i in 0..frames {
                    let l = r_l[i] * gain_l;
                    let r = r_r[i] * gain_r;
                    r_l[i] = l;
                    r_r[i] = r;
                    peak_l = peak_l.max(l.abs());
                    peak_r = peak_r.max(r.abs());
                }

                match ret.state.routing.audio_out {
                    AudioOutputDest::Master => {
                        for i in 0..frames {
                            self.master_left[i] += r_l[i];
                            self.master_right[i] += r_r[i];
                        }
                    }
                    AudioOutputDest::SendsOnly => {}
                    AudioOutputDest::ExtOut => {
                        add_to_hw_out(
                            out_interleaved,
                            channels,
                            ret.state.routing.audio_out_channel,
                            r_l,
                            r_r,
                            frames,
                        );
                    }
                    AudioOutputDest::Track(_) => {}
                }
            }

            if meter_buf.return_meters.len() < meter_buf.return_meters.capacity() {
                meter_buf.return_meters.push((
                    ret.state.id,
                    MeterLevel {
                        left: peak_l,
                        right: peak_r,
                    },
                ));
            }
        }

        // 3. Process Master bus.
        let m_l = &mut self.master_left[..frames];
        let m_r = &mut self.master_right[..frames];

        if self.master.devices.has_active() {
            self.master
                .devices
                .process_in_place(m_l, m_r, &[], bpm, is_playing, block_start);
        }

        let mut master_peak_l = 0.0f32;
        let mut master_peak_r = 0.0f32;

        if !self.master.state.muted {
            let (pan_l, pan_r) = pan_gains(self.master.state.pan);
            let gain_l = self.master.state.volume * pan_l;
            let gain_r = self.master.state.volume * pan_r;

            for i in 0..frames {
                let l = m_l[i] * gain_l;
                let r = m_r[i] * gain_r;
                m_l[i] = l;
                m_r[i] = r;
                master_peak_l = master_peak_l.max(l.abs());
                master_peak_r = master_peak_r.max(r.abs());
            }

            add_to_hw_out(
                out_interleaved,
                channels,
                self.master.state.routing.audio_out_channel,
                m_l,
                m_r,
                frames,
            );
        }

        // Final output safety clamp across all hardware output channels.
        for s in out_interleaved.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }

        meter_buf.master_meter = MeterLevel {
            left: master_peak_l,
            right: master_peak_r,
        };
        self.meter_tx.publish();

        if is_playing {
            self.sample_position = block_end;
        }
    }

    fn publish_zero_meters(&mut self) {
        let meter_buf = self.meter_tx.input_buffer_mut();
        meter_buf.track_meters.clear();
        for t in &self.tracks {
            if meter_buf.track_meters.len() < meter_buf.track_meters.capacity() {
                meter_buf
                    .track_meters
                    .push((t.state.id, MeterLevel::default()));
            }
        }
        meter_buf.return_meters.clear();
        for r in &self.returns {
            if meter_buf.return_meters.len() < meter_buf.return_meters.capacity() {
                meter_buf
                    .return_meters
                    .push((r.state.id, MeterLevel::default()));
            }
        }
        meter_buf.master_meter = MeterLevel::default();
        self.meter_tx.publish();
    }
}

fn mix_audio_clips(
    clips: &[daw_core::Clip],
    out_l: &mut [f32],
    out_r: &mut [f32],
    block_start: u64,
    block_end: u64,
    engine_sr: u32,
    bpm: f64,
) {
    let sr_f64 = engine_sr as f64;
    for clip in clips {
        let ClipKind::Audio(audio) = &clip.kind else {
            continue;
        };
        let buf = &audio.buffer;
        let buf_frames = buf.frame_count();
        if buf_frames == 0 || buf.sample_rate == 0 {
            continue;
        }

        let clip_start = beats_to_samples(clip.start_beat, sr_f64, bpm);
        let clip_len = beats_to_samples(clip.length_beats, sr_f64, bpm);
        let clip_end = clip_start.saturating_add(clip_len);
        if clip_end <= block_start || clip_start >= block_end {
            continue;
        }

        let loop_len_samples = beats_to_samples(clip.loop_length_beats.max(1e-4), sr_f64, bpm);
        let looped = loop_len_samples > 0 && clip_len > loop_len_samples;

        let start_frame = clip_start.saturating_sub(block_start) as usize;
        let end_frame = (clip_end.min(block_end) - block_start) as usize;

        if buf.sample_rate == engine_sr && audio.offset_secs <= 0.0 {
            // Fast 1:1 copy path (no resampling).
            for f in start_frame..end_frame {
                let rel = block_start + f as u64 - clip_start;
                let src_idx = if looped {
                    (rel % loop_len_samples) as usize
                } else {
                    rel as usize
                };
                if src_idx >= buf_frames {
                    if looped {
                        continue;
                    } else {
                        break;
                    }
                }
                out_l[f] += buf.left[src_idx];
                out_r[f] += buf.right[src_idx];
            }
        } else {
            // Linear interpolation for sample-rate mismatch or sub-sample offset.
            let buf_sr = buf.sample_rate as f64;
            let ratio = buf_sr / sr_f64;
            let offset_src = audio.offset_secs.max(0.0) * buf_sr;
            let last_idx = buf_frames - 1;

            for f in start_frame..end_frame {
                let rel = block_start + f as u64 - clip_start;
                let rel_engine = if looped {
                    (rel % loop_len_samples) as f64
                } else {
                    rel as f64
                };
                let src_pos = offset_src + rel_engine * ratio;
                let idx0 = src_pos as usize;
                if idx0 >= buf_frames {
                    if looped {
                        continue;
                    } else {
                        break;
                    }
                }
                let frac = (src_pos - idx0 as f64) as f32;
                let idx1 = (idx0 + 1).min(last_idx);
                out_l[f] += buf.left[idx0] + (buf.left[idx1] - buf.left[idx0]) * frac;
                out_r[f] += buf.right[idx0] + (buf.right[idx1] - buf.right[idx0]) * frac;
            }
        }
    }
}

fn collect_midi_events(
    track: &mut TrackNode,
    midi_buf: &mut Vec<MidiEvent>,
    block_start: u64,
    block_end: u64,
    sr_f64: f64,
    bpm: f64,
) {
    let mut active_notes = track.active_notes;

    for clip in &track.state.clips {
        let ClipKind::Midi(midi_clip) = &clip.kind else {
            continue;
        };
        let clip_start = beats_to_samples(clip.start_beat, sr_f64, bpm);
        let clip_end = clip_start.saturating_add(beats_to_samples(clip.length_beats, sr_f64, bpm));
        if clip_end <= block_start || clip_start >= block_end {
            continue;
        }

        let clip_end_beat = clip.start_beat + clip.length_beats;
        let loop_len = clip.loop_length_beats.max(0.25);
        let block_start_beat = samples_to_beats(block_start, sr_f64, bpm);
        let block_end_beat = samples_to_beats(block_end, sr_f64, bpm);

        let first_iter = ((block_start_beat - clip.start_beat).max(0.0) / loop_len).floor() as u64;
        let last_iter =
            ((block_end_beat.min(clip_end_beat) - clip.start_beat).max(0.0) / loop_len).floor()
                as u64;

        for iter in first_iter.saturating_sub(1)..=last_iter {
            let iter_start_beat = clip.start_beat + (iter as f64) * loop_len;
            if iter_start_beat >= clip_end_beat {
                break;
            }
            let iter_end_beat = (iter_start_beat + loop_len).min(clip_end_beat);

            for note in &midi_clip.notes {
                if note.start_beat >= loop_len {
                    continue;
                }
                let note_start_beat = iter_start_beat + note.start_beat;
                if note_start_beat >= iter_end_beat {
                    continue;
                }
                let note_end_beat = (note_start_beat + note.duration_beats).min(iter_end_beat);
                let on_sample = beats_to_samples(note_start_beat, sr_f64, bpm);
                let off_sample = beats_to_samples(note_end_beat, sr_f64, bpm);

                if on_sample >= block_start && on_sample < block_end {
                    push_midi(
                        midi_buf,
                        MidiEvent {
                            sample_offset: (on_sample - block_start) as u32,
                            kind: MidiEventKind::NoteOn {
                                channel: 0,
                                note: note.pitch,
                                velocity: note.velocity,
                            },
                        },
                    );
                    let p = (note.pitch & 0x7F) as usize;
                    active_notes[p / 64] |= 1u64 << (p % 64);
                }

                if off_sample >= block_start && off_sample < block_end {
                    push_midi(
                        midi_buf,
                        MidiEvent {
                            sample_offset: (off_sample - block_start) as u32,
                            kind: MidiEventKind::NoteOff {
                                channel: 0,
                                note: note.pitch,
                                velocity: 0,
                            },
                        },
                    );
                    let p = (note.pitch & 0x7F) as usize;
                    active_notes[p / 64] &= !(1u64 << (p % 64));
                }
            }
        }
    }

    track.active_notes = active_notes;
    if midi_buf.len() > 1 {
        // Order NoteOff before NoteOn when both occur on the exact same sample (clean loop retrigger).
        midi_buf.sort_unstable_by_key(|e| {
            let order = match e.kind {
                MidiEventKind::NoteOff { .. } => 0u8,
                MidiEventKind::ControlChange { .. } => 1u8,
                MidiEventKind::NoteOn { .. } => 2u8,
            };
            (e.sample_offset, order)
        });
    }
}

#[inline]
fn midi_event_channel(kind: MidiEventKind) -> u8 {
    match kind {
        MidiEventKind::NoteOn { channel, .. }
        | MidiEventKind::NoteOff { channel, .. }
        | MidiEventKind::ControlChange { channel, .. } => channel & 0x0F,
    }
}

#[inline]
fn rewrite_midi_channel(kind: MidiEventKind, new_channel: u8) -> MidiEventKind {
    let ch = new_channel & 0x0F;
    match kind {
        MidiEventKind::NoteOn { note, velocity, .. } => MidiEventKind::NoteOn {
            channel: ch,
            note,
            velocity,
        },
        MidiEventKind::NoteOff { note, velocity, .. } => MidiEventKind::NoteOff {
            channel: ch,
            note,
            velocity,
        },
        MidiEventKind::ControlChange {
            controller, value, ..
        } => MidiEventKind::ControlChange {
            channel: ch,
            controller,
            value,
        },
    }
}

fn mix_ext_audio_in(
    ext_in: &[f32],
    in_channels: usize,
    channel: AudioChannel,
    out_l: &mut [f32],
    out_r: &mut [f32],
    frames: usize,
) {
    if in_channels == 0 {
        return;
    }
    match channel {
        AudioChannel::Stereo(first) => {
            let c0 = (first.saturating_sub(1) as usize).min(in_channels - 1);
            let c1 = (c0 + 1).min(in_channels - 1);
            for i in 0..frames {
                let base = i * in_channels;
                if base + c1 < ext_in.len() {
                    out_l[i] += ext_in[base + c0];
                    out_r[i] += ext_in[base + c1];
                }
            }
        }
        AudioChannel::Mono(ch) => {
            let c = (ch.saturating_sub(1) as usize).min(in_channels - 1);
            for i in 0..frames {
                let base = i * in_channels;
                if base + c < ext_in.len() {
                    let s = ext_in[base + c];
                    out_l[i] += s;
                    out_r[i] += s;
                }
            }
        }
    }
}

fn add_to_hw_out(
    out_interleaved: &mut [f32],
    hw_channels: usize,
    channel: AudioChannel,
    in_l: &[f32],
    in_r: &[f32],
    frames: usize,
) {
    if hw_channels == 0 {
        return;
    }
    if hw_channels == 1 {
        for i in 0..frames {
            out_interleaved[i] += 0.5 * (in_l[i] + in_r[i]);
        }
        return;
    }
    match channel {
        AudioChannel::Stereo(first) => {
            let c0 = first.saturating_sub(1) as usize;
            let c1 = c0 + 1;
            if c1 < hw_channels {
                for i in 0..frames {
                    let base = i * hw_channels;
                    out_interleaved[base + c0] += in_l[i];
                    out_interleaved[base + c1] += in_r[i];
                }
            }
        }
        AudioChannel::Mono(ch) => {
            let c = ch.saturating_sub(1) as usize;
            if c < hw_channels {
                for i in 0..frames {
                    let base = i * hw_channels;
                    out_interleaved[base + c] += 0.5 * (in_l[i] + in_r[i]);
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use daw_core::{AudioProcessor, MidiEvent, MidiEventKind};

    /// Minimal monophonic sine-wave synthesizer for unit tests only.
    pub struct TestToneSynth {
        sample_rate: f64,
        phase: f64,
        freq: f64,
        amp: f32,
        active_note: Option<u8>,
    }

    impl TestToneSynth {
        pub fn new() -> Self {
            Self {
                sample_rate: 48_000.0,
                phase: 0.0,
                freq: 440.0,
                amp: 0.0,
                active_note: None,
            }
        }

        fn midi_to_hz(note: u8) -> f64 {
            440.0 * 2.0f64.powf((note as f64 - 69.0) / 12.0)
        }
    }

    impl AudioProcessor for TestToneSynth {
        fn prepare(&mut self, sample_rate: f64, _max_block_size: usize) {
            self.sample_rate = sample_rate.max(1.0);
        }

        fn process(
            &mut self,
            left: &mut [f32],
            right: &mut [f32],
            midi: &[MidiEvent],
            _bpm: f64,
            _is_playing: bool,
            _sample_position: u64,
        ) {
            let frames = left.len().min(right.len());
            let mut ev_idx = 0;
            for i in 0..frames {
                while ev_idx < midi.len() && midi[ev_idx].sample_offset as usize <= i {
                    match midi[ev_idx].kind {
                        MidiEventKind::NoteOn { note, velocity, .. } if velocity > 0 => {
                            self.active_note = Some(note);
                            self.freq = Self::midi_to_hz(note);
                            self.amp = (velocity as f32 / 127.0) * 0.5;
                        }
                        MidiEventKind::NoteOff { note, .. }
                        | MidiEventKind::NoteOn {
                            note, velocity: 0, ..
                        } => {
                            if self.active_note == Some(note) {
                                self.active_note = None;
                                self.amp = 0.0;
                            }
                        }
                        MidiEventKind::ControlChange {
                            controller: 123, ..
                        } => {
                            self.active_note = None;
                            self.amp = 0.0;
                        }
                        _ => {}
                    }
                    ev_idx += 1;
                }

                if self.amp > 0.0 {
                    let s = (self.phase * std::f64::consts::TAU).sin() as f32 * self.amp;
                    left[i] += s;
                    right[i] += s;
                    self.phase = (self.phase + self.freq / self.sample_rate).fract();
                }
            }
        }
    }

    /// Simple stereo gain processor for testing Return / Master device chains.
    pub struct GainDevice {
        pub gain: f32,
    }

    impl AudioProcessor for GainDevice {
        fn prepare(&mut self, _sample_rate: f64, _max_block_size: usize) {}

        fn process(
            &mut self,
            left: &mut [f32],
            right: &mut [f32],
            _midi: &[MidiEvent],
            _bpm: f64,
            _is_playing: bool,
            _sample_position: u64,
        ) {
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                *l *= self.gain;
                *r *= self.gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{GainDevice, TestToneSynth};
    use super::*;
    use daw_core::{AudioBuffer, AudioClip, Clip, ClipId, MidiClip, MidiNote, SendLevel, TrackColor};

    fn make_graph(
        sr: u32,
        block: usize,
    ) -> (
        AudioGraph,
        rtrb::Producer<EngineCommand>,
        rtrb::Consumer<RetiredResource>,
        triple_buffer::Output<MeterSnapshot>,
        Arc<SharedTransport>,
    ) {
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(128);
        let (drop_tx, drop_rx) = rtrb::RingBuffer::new(256);
        let (meter_tx, meter_rx) = create_meter_triple_buffer();
        let transport = Arc::new(SharedTransport::new(sr, 120.0));
        let graph = AudioGraph::new(sr, block, cmd_rx, drop_tx, meter_tx, transport.clone());
        (graph, cmd_tx, drop_rx, meter_rx, transport)
    }

    fn simple_master() -> TrackRuntimeState {
        TrackRuntimeState {
            id: Project::MASTER_ID,
            kind: TrackKind::Master,
            volume: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            armed: false,
            routing: TrackRouting::default_for(TrackKind::Master),
            midi_in_port: None,
            midi_out_port: None,
            clips: Vec::new(),
            sends: Vec::new(),
        }
    }

    fn simple_track(id: TrackId, kind: TrackKind) -> TrackRuntimeState {
        TrackRuntimeState {
            id,
            kind,
            volume: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            armed: false,
            routing: TrackRouting::default_for(kind),
            midi_in_port: None,
            midi_out_port: None,
            clips: Vec::new(),
            sends: Vec::new(),
        }
    }

    #[test]
    fn idle_fast_path_zeroes_output_and_meters() {
        let (mut graph, _cmd_tx, _drop_rx, mut meter_rx, transport) = make_graph(48_000, 128);
        let mut out = vec![1.0f32; 256];
        graph.process_block(&mut out, 2);
        assert!(out.iter().all(|&s| s == 0.0));
        assert!(!transport.snapshot().is_playing);
        assert_eq!(meter_rx.read().master_meter.left, 0.0);
    }

    #[test]
    fn mixes_audio_midi_return_and_master() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, mut drop_rx, mut meter_rx, transport) = make_graph(sr, 256);

        let audio_track_id = TrackId(10);
        let midi_track_id = TrackId(11);
        let return_id = TrackId(20);

        // Constant DC 0.25 audio clip at 48kHz.
        let audio_buf = Arc::new(AudioBuffer::from_stereo(sr, vec![0.25; 1024], vec![0.25; 1024]));
        let audio_clip = Clip {
            id: ClipId(1),
            name: "Audio".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip {
                buffer: audio_buf,
                file_name: "dc.wav".into(),
                source_path: None,
                offset_secs: 0.0,
            }),
        };

        let midi_clip = Clip {
            id: ClipId(2),
            name: "Midi".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[1],
            kind: ClipKind::Midi(MidiClip {
                notes: vec![MidiNote {
                    pitch: 69, // A4 = 440Hz
                    velocity: 127,
                    start_beat: 0.0,
                    duration_beats: 2.0,
                }],
            }),
        };

        let tracks = vec![
            TrackRuntimeState {
                clips: vec![audio_clip],
                sends: vec![SendLevel {
                    return_id,
                    amount: 0.5, // sends 0.125 to return
                }],
                ..simple_track(audio_track_id, TrackKind::Audio)
            },
            TrackRuntimeState {
                clips: vec![midi_clip],
                sends: vec![SendLevel {
                    return_id,
                    amount: 0.0,
                }],
                ..simple_track(midi_track_id, TrackKind::Midi)
            },
        ];

        let returns = vec![simple_track(return_id, TrackKind::Return)];

        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks: tracks.clone(),
                returns: returns.clone(),
                master: simple_master(),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: midi_track_id,
                device_id: DeviceId(100),
                processor: Box::new(TestToneSynth::new()),
            })
            .unwrap();
        // Return bus doubles the sent signal: 0.125 * 2.0 = 0.25.
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: return_id,
                device_id: DeviceId(101),
                processor: Box::new(GainDevice { gain: 2.0 }),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);

        assert!(transport.snapshot().is_playing);
        assert_eq!(transport.snapshot().sample_position, 256);

        // Audio track (0.25) + Return bus (0.25) + TestToneSynth sine wave (> 0 energy)
        let max_sample = out.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
        assert!(max_sample > 0.6, "expected audio + return + synth, got peak {max_sample}");

        let meters = meter_rx.read();
        assert_eq!(meters.track_meters.len(), 2);
        assert!((meters.track_meters[0].1.left - 0.25).abs() < 1e-4);
        assert!(meters.track_meters[1].1.left > 0.4);
        assert_eq!(meters.return_meters.len(), 1);
        assert!((meters.return_meters[0].1.left - 0.25).abs() < 1e-4);

        // Solo audio track -> MIDI track must be muted, Audio + Return still audible (= 0.50).
        cmd_tx
            .push(EngineCommand::SetSolo {
                track_id: audio_track_id,
                soloed: true,
            })
            .unwrap();
        graph.process_block(&mut out, 2);
        assert!((out[0] - 0.5).abs() < 1e-4, "expected 0.25 + 0.25 = 0.5, got {}", out[0]);

        // Re-sync tracks: loaded devices must be preserved and old TrackRuntimeStates retired!
        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks,
                returns,
                master: simple_master(),
            })
            .unwrap();
        graph.process_block(&mut out, 2);

        let mut retired_count = 0;
        while drop_rx.pop().is_ok() {
            retired_count += 1;
        }
        assert!(retired_count > 0, "expected retired resources on drop queue");

        // Stop -> sends All-Notes-Off to synth, so output falls to silence.
        cmd_tx.push(EngineCommand::Stop).unwrap();
        graph.process_block(&mut out, 2);
        assert!(out.iter().all(|&s| s.abs() < 1e-6), "expected silence after Stop");
    }

    #[test]
    fn resamples_mismatched_audio_clip_sample_rate() {
        let engine_sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(engine_sr, 128);

        // 24kHz ramp: 0.0, 0.5, 1.0 -> at 48kHz, frame 1 should interpolate to 0.25.
        let buf = Arc::new(AudioBuffer::from_stereo(
            24_000,
            vec![0.0, 0.5, 1.0, 1.0],
            vec![0.0, 0.5, 1.0, 1.0],
        ));
        let clip = Clip {
            id: ClipId(1),
            name: "Ramp".into(),
            start_beat: 0.0,
            length_beats: 1.0,
            loop_length_beats: 1.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip {
                buffer: buf,
                file_name: "ramp.wav".into(),
                source_path: None,
                offset_secs: 0.0,
            }),
        };

        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks: vec![TrackRuntimeState {
                    clips: vec![clip],
                    ..simple_track(TrackId(2), TrackKind::Audio)
                }],
                returns: Vec::new(),
                master: simple_master(),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 8 * 2];
        graph.process_block(&mut out, 2);

        assert!((out[0] - 0.0).abs() < 1e-4);
        assert!((out[2] - 0.25).abs() < 1e-4, "expected 0.25, got {}", out[2]);
        assert!((out[4] - 0.5).abs() < 1e-4, "expected 0.5, got {}", out[4]);
    }

    #[test]
    fn loops_audio_and_midi_clips_across_loop_boundaries() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 256);

        // At 120 BPM, 0.25 beats = 6000 samples. Buffer has 6000 samples of 0.4.
        // Loop length is 0.25 beats, total clip length is 0.5 beats (2 loops = 12000 samples).
        let audio_buf = Arc::new(AudioBuffer::from_stereo(sr, vec![0.4; 6000], vec![0.4; 6000]));
        let audio_clip = Clip {
            id: ClipId(1),
            name: "LoopAudio".into(),
            start_beat: 0.0,
            length_beats: 0.5,
            loop_length_beats: 0.25,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip {
                buffer: audio_buf,
                file_name: "loop.wav".into(),
                source_path: None,
                offset_secs: 0.0,
            }),
        };

        let midi_clip = Clip {
            id: ClipId(2),
            name: "LoopMidi".into(),
            start_beat: 0.0,
            length_beats: 0.5,
            loop_length_beats: 0.25,
            color: TrackColor::PALETTE[1],
            kind: ClipKind::Midi(MidiClip {
                notes: vec![MidiNote {
                    pitch: 69,
                    velocity: 100,
                    start_beat: 0.0,
                    duration_beats: 0.125,
                }],
            }),
        };

        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks: vec![
                    TrackRuntimeState {
                        clips: vec![audio_clip],
                        ..simple_track(TrackId(2), TrackKind::Audio)
                    },
                    TrackRuntimeState {
                        clips: vec![midi_clip],
                        ..simple_track(TrackId(3), TrackKind::Midi)
                    },
                ],
                returns: Vec::new(),
                master: simple_master(),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(3),
                device_id: DeviceId(50),
                processor: Box::new(TestToneSynth::new()),
            })
            .unwrap();
        // Seek right to the start of the 2nd loop iteration (sample 6000 = beat 0.25).
        cmd_tx.push(EngineCommand::SeekSamples(6000)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);

        // Both the looped audio clip (0.4 DC) AND the retriggered MIDI note (sine wave) should sound!
        let peak = out.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
        assert!(peak > 0.65, "expected looped audio + retriggered synth, got {peak}");
    }

    #[test]
    fn live_midi_audition_sounds_while_stopped() {
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(48_000, 256);

        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks: vec![simple_track(TrackId(2), TrackKind::Midi)],
                returns: Vec::new(),
                master: simple_master(),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(2),
                device_id: DeviceId(60),
                processor: Box::new(TestToneSynth::new()),
            })
            .unwrap();

        // While transport is stopped, send a live NoteOn and verify audio output.
        cmd_tx
            .push(EngineCommand::LiveMidiEvent {
                track_id: TrackId(2),
                event: MidiEventKind::NoteOn {
                    channel: 0,
                    note: 60,
                    velocity: 100,
                },
            })
            .unwrap();
        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);
        let peak_on = out.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
        assert!(peak_on > 0.2, "expected live MIDI synth output while stopped, got {peak_on}");

        // Send live NoteOff and verify silence.
        cmd_tx
            .push(EngineCommand::LiveMidiEvent {
                track_id: TrackId(2),
                event: MidiEventKind::NoteOff {
                    channel: 0,
                    note: 60,
                    velocity: 0,
                },
            })
            .unwrap();
        out.fill(0.0);
        graph.process_block(&mut out, 2);
        let peak_off = out.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
        assert!(peak_off < 1e-5, "expected silence after live NoteOff, got {peak_off}");
    }

    #[test]
    fn routing_sends_only_bypasses_master_and_feeds_return() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let audio_buf = Arc::new(AudioBuffer::from_stereo(sr, vec![0.4; 512], vec![0.4; 512]));
        let clip = Clip {
            id: ClipId(1),
            name: "DC".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip {
                buffer: audio_buf,
                file_name: "dc.wav".into(),
                source_path: None,
                offset_secs: 0.0,
            }),
        };

        let ret_id = TrackId(20);
        let mut t = simple_track(TrackId(10), TrackKind::Audio);
        t.routing.audio_out = AudioOutputDest::SendsOnly;
        t.clips = vec![clip];
        t.sends = vec![SendLevel {
            return_id: ret_id,
            amount: 0.5, // sends 0.2 to return
        }];

        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks: vec![t],
                returns: vec![simple_track(ret_id, TrackKind::Return)],
                master: simple_master(),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);
        // Only the return bus (0.2) reaches master, not the dry 0.4 track signal.
        assert!((out[0] - 0.2).abs() < 1e-4, "expected 0.2 from return only, got {}", out[0]);
    }

    #[test]
    fn routing_ext_audio_input_respects_monitor_modes() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 64);
        let (mut ext_tx, ext_rx) = rtrb::RingBuffer::new(1024);
        graph.set_audio_input(ext_rx, 2);

        let mut t = simple_track(TrackId(10), TrackKind::Audio);
        t.routing.audio_in = AudioInputSource::ExtIn;
        t.routing.audio_in_channel = AudioChannel::Stereo(1);
        t.routing.monitor = MonitorMode::Auto;
        t.armed = false;

        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks: vec![t],
                returns: Vec::new(),
                master: simple_master(),
            })
            .unwrap();

        // Push 64 stereo frames of 0.3 / 0.6.
        for _ in 0..64 {
            ext_tx.push(0.3).unwrap();
            ext_tx.push(0.6).unwrap();
        }

        // Monitor Auto + unarmed -> silent.
        let mut out = vec![0.0f32; 64 * 2];
        graph.process_block(&mut out, 2);
        assert!(out[0].abs() < 1e-5);

        // Arm the track -> Monitor Auto passes external input through!
        cmd_tx
            .push(EngineCommand::SetArmed {
                track_id: TrackId(10),
                armed: true,
            })
            .unwrap();
        for _ in 0..64 {
            ext_tx.push(0.3).unwrap();
            ext_tx.push(0.6).unwrap();
        }
        graph.process_block(&mut out, 2);
        assert!((out[0] - 0.3).abs() < 1e-4, "expected L=0.3, got {}", out[0]);
        assert!((out[1] - 0.6).abs() < 1e-4, "expected R=0.6, got {}", out[1]);
    }

    #[test]
    fn routing_external_midi_in_and_out_with_channel_filter() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let (mut midi_in_tx, midi_in_rx) = rtrb::RingBuffer::new(64);
        let (midi_out_tx, mut midi_out_rx) = rtrb::RingBuffer::new(64);
        graph.set_midi_io(midi_in_rx, midi_out_tx);

        let mut t = simple_track(TrackId(10), TrackKind::Midi);
        t.routing.monitor = MonitorMode::In;
        t.routing.midi_in = MidiInputSource::AllIns;
        t.routing.midi_in_channel = daw_core::MidiChannelFilter::Channel(2); // 0-based ch 1
        t.routing.midi_out = MidiOutputDest::Device("Synth Out".into());
        t.routing.midi_out_channel = 5; // 0-based ch 4
        t.midi_out_port = Some(0);

        cmd_tx
            .push(EngineCommand::SyncTracks {
                tracks: vec![t],
                returns: Vec::new(),
                master: simple_master(),
            })
            .unwrap();

        // Send a note on ch 0 (filtered out) and a note on ch 1 (accepted, rewritten to ch 4).
        midi_in_tx
            .push(IncomingMidiEvent {
                port_idx: 0,
                event: MidiEventKind::NoteOn {
                    channel: 0,
                    note: 60,
                    velocity: 100,
                },
            })
            .unwrap();
        midi_in_tx
            .push(IncomingMidiEvent {
                port_idx: 0,
                event: MidiEventKind::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 110,
                },
            })
            .unwrap();

        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);

        let sent = midi_out_rx.pop().expect("expected forwarded MIDI event");
        assert_eq!(sent.port_idx, 0);
        assert_eq!(
            sent.event,
            MidiEventKind::NoteOn {
                channel: 4,
                note: 64,
                velocity: 110
            }
        );
        assert!(midi_out_rx.pop().is_err());
    }
}
