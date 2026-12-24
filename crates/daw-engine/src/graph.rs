//! Lock-free, zero-allocation real-time audio graph and mixer.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use atomic_float::AtomicF64;
use daw_core::{
    AudioBuffer, AudioChannel, AudioOutputDest, AudioProcessor, AutomationLane, AutomationTarget, Clip,
    ClipKind, DeviceId, EngineCommand, MeterLevel, MeterSnapshot, MidiBuffer, MidiEvent,
    MidiEventKind, MixerParam, MonitorMode, Project, RECORD_AUDIO_CHUNK_FRAMES, RecordedAudioChunk,
    ProcessContext, RecordedMidiEvent, RtAudioInputSource, RtMidiInputSource, RtMidiOutputDest, RtTrackRouting,
    SendLevel, SyncTracksPayload, TrackId, TrackKind, TrackRouting, TrackRuntimeState,
    TrackTapPoint, TransportSnapshot, beats_to_samples, samples_to_beats,
};

use crate::metronome::Metronome;
use crate::midi::{IncomingMidiEvent, OutgoingMidiEvent};
use crate::preview::PreviewPlayer;

/// Maximum number of Audio/MIDI tracks supported without RT allocation.
pub const MAX_TRACKS: usize = 128;
/// Maximum number of Return tracks pre-allocated in the audio graph.
pub const MAX_RETURNS: usize = 16;
/// Maximum number of devices per track chain (stored inline, zero heap allocation).
pub const MAX_DEVICES_PER_TRACK: usize = 64;
/// Maximum number of MIDI events per track per audio block.
pub const MAX_MIDI_EVENTS: usize = 512;
/// Maximum number of concurrent hardware audio input devices supported without RT allocation.
pub const MAX_AUDIO_IN_SLOTS: usize = 8;
/// Maximum number of device-parameter automation lanes per track tracked for change detection.
pub const MAX_AUTOMATION_LANES: usize = 64;

/// Heap-allocated objects retired by the audio thread and dropped on the UI thread.
/// Kept compact (≤32 bytes) so the lock-free `drop_tx` ring buffer stays cache-friendly.
pub enum RetiredResource {
    SyncPayload(Box<SyncTracksPayload>),
    TrackRouting(Box<daw_core::SetTrackRoutingPayload>),
    Clips(Vec<Clip>),
    Sends(Vec<SendLevel>),
    Automation(Vec<AutomationLane>),
    Processor(Box<dyn AudioProcessor>),
    AudioInputRx(rtrb::Consumer<f32>),
    Preview(Arc<AudioBuffer>),
}

/// Retire a `TrackRuntimeState`'s heap-owning vectors individually without allocating.
#[inline]
fn retire_track_state_vecs(state: TrackRuntimeState, drop_tx: &mut rtrb::Producer<RetiredResource>) {
    if state.clips.capacity() > 0 {
        let _ = drop_tx.push(RetiredResource::Clips(state.clips));
    }
    if state.sends.capacity() > 0 {
        let _ = drop_tx.push(RetiredResource::Sends(state.sends));
    }
    if state.automation.capacity() > 0 {
        let _ = drop_tx.push(RetiredResource::Automation(state.automation));
    }
}

const STOPPED: u8 = 0;
const COUNTING_IN: u8 = 1;
const PLAYING: u8 = 2;

/// Lock-free atomic transport telemetry shared between audio and UI threads.
#[derive(Debug)]
pub struct SharedTransport {
    /// `STOPPED`, `COUNTING_IN` or `PLAYING`. One value, so that readers never see a stopped
    /// transport between the count-in and playback.
    phase: AtomicU8,
    is_recording: AtomicBool,
    sample_position: AtomicU64,
    sample_rate: AtomicU32,
    bpm: AtomicF64,
    /// Both 0 without a loop.
    loop_start: AtomicU64,
    loop_end: AtomicU64,
}

impl SharedTransport {
    pub fn new(sample_rate: u32, bpm: f64) -> Self {
        Self {
            phase: AtomicU8::new(STOPPED),
            is_recording: AtomicBool::new(false),
            sample_position: AtomicU64::new(0),
            sample_rate: AtomicU32::new(sample_rate),
            bpm: AtomicF64::new(bpm),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn store(&self, snap: TransportSnapshot) {
        let (loop_start, loop_end) = snap.loop_samples.unwrap_or_default();
        self.sample_position.store(snap.sample_position, Ordering::Relaxed);
        self.sample_rate.store(snap.sample_rate, Ordering::Relaxed);
        self.bpm.store(snap.bpm, Ordering::Relaxed);
        self.loop_start.store(loop_start, Ordering::Relaxed);
        self.loop_end.store(loop_end, Ordering::Relaxed);
        self.is_recording.store(snap.is_recording, Ordering::Relaxed);
        let phase = match (snap.is_playing, snap.counting_in) {
            (true, _) => PLAYING,
            (false, true) => COUNTING_IN,
            (false, false) => STOPPED,
        };
        self.phase.store(phase, Ordering::Release);
    }

    #[inline]
    pub fn snapshot(&self) -> TransportSnapshot {
        let phase = self.phase.load(Ordering::Acquire);
        let loop_start = self.loop_start.load(Ordering::Relaxed);
        let loop_end = self.loop_end.load(Ordering::Relaxed);
        TransportSnapshot {
            is_playing: phase == PLAYING,
            counting_in: phase == COUNTING_IN,
            is_recording: self.is_recording.load(Ordering::Relaxed),
            sample_position: self.sample_position.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            bpm: self.bpm.load(Ordering::Relaxed),
            loop_samples: (loop_end > loop_start).then_some((loop_start, loop_end)),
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

    fn move_to(&mut self, device_id: DeviceId, index: usize) {
        let devices = &mut self.slots[..self.len];
        let is_wanted = |slot: &Option<DeviceNode>| slot.as_ref().is_some_and(|d| d.id == device_id);
        let Some(from) = devices.iter().position(is_wanted) else {
            return;
        };
        let to = index.min(devices.len() - 1);
        if from < to {
            devices[from..=to].rotate_left(1);
        } else {
            devices[to..=from].rotate_right(1);
        }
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

    /// Queue an automation value on a device's processor. Returns `false` if not found.
    fn set_parameter(&mut self, device_id: DeviceId, param_id: u32, normalized: f64) -> bool {
        for node in self.slots[..self.len].iter_mut().flatten() {
            if node.id == device_id {
                node.processor.set_parameter(param_id, normalized);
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
        midi_buf: &mut Vec<MidiEvent>,
        midi_out_buf: &mut MidiBuffer,
        context: &ProcessContext,
        flushing_all_notes_off: bool,
    ) -> bool {
        let mut midi_replaced = false;
        for node in self.slots[..self.len].iter_mut().flatten() {
            if !node.bypassed {
                midi_out_buf.clear();
                node.processor.process(
                    left,
                    right,
                    midi_buf,
                    midi_out_buf,
                    context,
                );
                if midi_out_buf.is_replaced() {
                    midi_replaced = true;
                    // On a Stop/Seek All-Notes-Off flush, ensure downstream synths
                    // still receive CC 123 (All Notes Off) even if an upstream MIDI FX
                    // replaced this block's MIDI stream.
                    if flushing_all_notes_off
                        && !midi_out_buf.as_slice().iter().any(|e| {
                            matches!(
                                e.kind,
                                MidiEventKind::ControlChange {
                                    controller: 123,
                                    ..
                                }
                            )
                        })
                    {
                        midi_out_buf.push(MidiEvent {
                            sample_offset: 0,
                            kind: MidiEventKind::ControlChange {
                                channel: 0,
                                controller: 123,
                                value: 0,
                            },
                        });
                    }
                    midi_out_buf.sort_by_offset();
                    midi_out_buf.swap_events(midi_buf);
                }
            }
        }
        midi_replaced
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
/// Click-free mute/solo linear gain ramp duration in seconds (5 ms).
const MUTE_RAMP_SECS: f32 = 0.005;

/// Pre-resolved per-track routing indices recomputed only when topology changes
/// (`SyncTracks` / `SetTrackRouting`), giving O(1) routing lookups in `process_chunk`.
#[derive(Debug, Clone, Copy, Default)]
struct ResolvedRouting {
    audio_in_slot: Option<usize>,
    audio_in_track_idx: Option<usize>,
    audio_out_track_idx: Option<usize>,
    midi_in_track_idx: Option<usize>,
    midi_out_track_idx: Option<usize>,
}

struct TrackNode {
    state: TrackRuntimeState,
    devices: DeviceChain,
    resolved: ResolvedRouting,
    /// Click-free smoothed output gain for Master/ExtOut/Sends (`0.0..=1.0`).
    mute_gain: f32,
    /// Click-free smoothed routing gain for inter-track feeds (`0.0..=1.0`).
    route_gain: f32,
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
    /// Automation overrides for the current block (`None` = manual mixer value).
    auto_volume: Option<f32>,
    auto_pan: Option<f32>,
    auto_muted: Option<bool>,
    /// Send level overrides indexed like `state.sends`.
    auto_sends: [Option<f32>; MAX_RETURNS],
    /// Last normalized value pushed to each device-parameter lane (NaN = not yet sent).
    auto_last_sent: [f32; MAX_AUTOMATION_LANES],
    auto_engaged: bool,
    /// Volume x pan output gains reached at the end of the previous block, ramped
    /// per-sample toward the new target so fader moves and automation never zipper.
    gain_l: f32,
    gain_r: f32,
    gain_init: bool,
    /// Smoothed meter levels (~180ms decay) maintained on the RT thread.
    meter_l: f32,
    meter_r: f32,
}

impl TrackNode {
    fn new(state: TrackRuntimeState) -> Self {
        let initial_gain = if state.muted { 0.0 } else { 1.0 };
        Self {
            state,
            devices: DeviceChain::new(),
            resolved: ResolvedRouting::default(),
            mute_gain: initial_gain,
            route_gain: initial_gain,
            active_notes: [0, 0],
            pending_all_notes_off: false,
            live_midi: [None; MAX_LIVE_MIDI_EVENTS],
            live_midi_len: 0,
            routed_midi: [None; MAX_LIVE_MIDI_EVENTS],
            routed_midi_len: 0,
            last_midi: [None; MAX_LIVE_MIDI_EVENTS],
            last_midi_len: 0,
            auto_volume: None,
            auto_pan: None,
            auto_muted: None,
            auto_sends: [None; MAX_RETURNS],
            auto_last_sent: [f32::NAN; MAX_AUTOMATION_LANES],
            auto_engaged: false,
            gain_l: 1.0,
            gain_r: 1.0,
            gain_init: false,
            meter_l: 0.0,
            meter_r: 0.0,
        }
    }

    /// Effective mute state (Mute automation overrides the manual button).
    #[inline]
    fn eff_muted(&self) -> bool {
        self.auto_muted.unwrap_or(self.state.muted)
    }

    #[inline]
    fn eff_volume(&self) -> f32 {
        self.auto_volume.unwrap_or(self.state.volume)
    }

    #[inline]
    fn eff_pan(&self) -> f32 {
        self.auto_pan.unwrap_or(self.state.pan)
    }

    /// Effective post-fader send amount for `state.sends[idx]`.
    #[inline]
    fn eff_send(&self, idx: usize) -> f32 {
        self.auto_sends
            .get(idx)
            .copied()
            .flatten()
            .unwrap_or_else(|| self.state.sends.get(idx).map(|s| s.amount).unwrap_or(0.0))
    }

    /// Evaluate all active automation lanes at `beat`, setting mixer overrides and pushing
    /// changed plugin parameter values to their processors (allocation-free).
    fn apply_automation(&mut self, beat: f64) {
        if self.state.automation.is_empty() {
            if self.auto_engaged {
                self.clear_automation();
            }
            return;
        }
        self.auto_engaged = true;
        for (lane_idx, lane) in self.state.automation.iter().enumerate() {
            let Some(v) = lane.value_at(beat) else {
                continue;
            };
            match lane.target {
                AutomationTarget::Mixer(param @ MixerParam::Volume) => {
                    self.auto_volume = Some(param.denormalize(v));
                }
                AutomationTarget::Mixer(param @ MixerParam::Pan) => {
                    self.auto_pan = Some(param.denormalize(v));
                }
                AutomationTarget::Mixer(param @ MixerParam::Mute) => {
                    self.auto_muted = Some(param.denormalize(v) >= 0.5);
                }
                AutomationTarget::Mixer(param @ MixerParam::Send(return_id)) => {
                    if let Some(pos) = self
                        .state
                        .sends
                        .iter()
                        .position(|s| s.return_id == return_id)
                        .filter(|&p| p < MAX_RETURNS)
                    {
                        self.auto_sends[pos] = Some(param.denormalize(v));
                    }
                }
                AutomationTarget::Device {
                    device_id,
                    param_id,
                } => {
                    if lane_idx >= MAX_AUTOMATION_LANES {
                        continue;
                    }
                    let last = self.auto_last_sent[lane_idx];
                    if (last.is_nan() || (last - v).abs() > 1e-6)
                        && self.devices.set_parameter(device_id, param_id, v as f64)
                    {
                        self.auto_last_sent[lane_idx] = v;
                    }
                }
            }
        }
    }

    /// Drop all automation overrides so manual mixer values apply again.
    fn clear_automation(&mut self) {
        self.auto_volume = None;
        self.auto_pan = None;
        self.auto_muted = None;
        self.auto_sends = [None; MAX_RETURNS];
        self.auto_last_sent = [f32::NAN; MAX_AUTOMATION_LANES];
        self.auto_engaged = false;
    }

    /// Per-sample ramp increments from the previous block's gains to the current
    /// volume x pan target. Returns `(start_l, start_r, step_l, step_r)`.
    #[inline]
    fn gain_ramp(&mut self, frames: usize) -> (f32, f32, f32, f32) {
        let (pan_l, pan_r) = pan_gains(self.eff_pan());
        let vol = self.eff_volume();
        let (target_l, target_r) = (vol * pan_l, vol * pan_r);
        let (start_l, start_r) = if self.gain_init {
            (self.gain_l, self.gain_r)
        } else {
            (target_l, target_r)
        };
        self.gain_l = target_l;
        self.gain_r = target_r;
        self.gain_init = true;
        if (target_l - start_l).abs() <= f32::EPSILON && (target_r - start_r).abs() <= f32::EPSILON {
            (target_l, target_r, 0.0, 0.0)
        } else {
            let inv = 1.0 / frames.max(1) as f32;
            (
                start_l,
                start_r,
                (target_l - start_l) * inv,
                (target_r - start_r) * inv,
            )
        }
    }

    /// Synchronize stored volume x pan gains while the track is silent so a later
    /// non-silent block does not ramp from stale fader positions.
    #[inline]
    fn sync_gain_targets(&mut self) {
        let (pan_l, pan_r) = pan_gains(self.eff_pan());
        let vol = self.eff_volume();
        self.gain_l = vol * pan_l;
        self.gain_r = vol * pan_r;
        self.gain_init = true;
    }

    #[inline]
    fn update_meter(&mut self, peak_l: f32, peak_r: f32, decay: f32) -> MeterLevel {
        let mut l = peak_l.max(self.meter_l * decay);
        let mut r = peak_r.max(self.meter_r * decay);
        if l < 1e-4 {
            l = 0.0;
        }
        if r < 1e-4 {
            r = 0.0;
        }
        self.meter_l = l;
        self.meter_r = r;
        MeterLevel { left: l, right: r }
    }

    #[inline]
    fn reset_meter(&mut self) {
        self.meter_l = 0.0;
        self.meter_r = 0.0;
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

/// Advance a click-free linear gain ramp toward `target` by `step` per sample.
#[inline]
fn step_ramp(current: f32, target: f32, step: f32) -> f32 {
    if current < target {
        (current + step).min(target)
    } else if current > target {
        (current - step).max(target)
    } else {
        target
    }
}

/// Analytically advance a linear gain ramp across an entire silent block of `frames` samples.
#[inline]
fn advance_ramp(current: f32, target: f32, step: f32, frames: usize) -> f32 {
    let delta = step * frames as f32;
    if current < target {
        (current + delta).min(target)
    } else if current > target {
        (current - delta).max(target)
    } else {
        target
    }
}

/// Single contiguous flat audio bus slab for `MAX_TRACKS` channels, replacing nested
/// `Vec<Vec<f32>>` (1,024 separate heap allocations -> 8 contiguous slabs).
struct FlatBusSlab {
    data: Vec<f32>,
    stride: usize,
}

impl FlatBusSlab {
    fn new(tracks: usize, block: usize) -> Self {
        Self {
            data: vec![0.0; tracks * block],
            stride: block,
        }
    }

    fn resize(&mut self, tracks: usize, block: usize) {
        self.stride = block;
        self.data.resize(tracks * block, 0.0);
    }

    #[inline]
    fn slice(&self, track_idx: usize, frames: usize) -> &[f32] {
        let base = track_idx * self.stride;
        &self.data[base..base + frames]
    }

    #[inline]
    fn slice_mut(&mut self, track_idx: usize, frames: usize) -> &mut [f32] {
        let base = track_idx * self.stride;
        &mut self.data[base..base + frames]
    }
}

/// Pre-allocated hardware audio input slot with its own lock-free ring buffer and resampler.
struct AudioInputSlot {
    rx: Option<rtrb::Consumer<f32>>,
    channels: usize,
    sample_rate: u32,
    buf: Vec<f32>,
    raw_buf: Vec<f32>,
    resample_phase: f64,
    prev_frame: [f32; MAX_HW_CHANNELS],
}

impl AudioInputSlot {
    fn new(block: usize, sample_rate: u32) -> Self {
        Self {
            rx: None,
            channels: 0,
            sample_rate: sample_rate.max(1),
            buf: vec![0.0; block * MAX_HW_CHANNELS],
            raw_buf: vec![0.0; block * MAX_HW_CHANNELS * 4],
            resample_phase: 0.0,
            prev_frame: [0.0; MAX_HW_CHANNELS],
        }
    }

    fn resize(&mut self, block: usize) {
        self.buf.resize(block * MAX_HW_CHANNELS, 0.0);
        self.raw_buf.resize(block * MAX_HW_CHANNELS * 4, 0.0);
    }

    fn drain_idle(&mut self) {
        if let Some(ref mut rx) = self.rx {
            let avail = rx.slots();
            if avail > 0 {
                if let Ok(chunk) = rx.read_chunk(avail) {
                    chunk.commit_all();
                }
            }
        }
    }

    fn drain_and_resample(&mut self, frames: usize, out_sr: u32) {
        let Some(ref mut rx) = self.rx else {
            return;
        };
        let ext_in_ch = self.channels;
        if ext_in_ch == 0 {
            let avail = rx.slots();
            if avail > 0 {
                if let Ok(chunk) = rx.read_chunk(avail) {
                    chunk.commit_all();
                }
            }
            return;
        }
        let needed = (frames * ext_in_ch).min(self.buf.len());
        self.buf[..needed].fill(0.0);
        let in_sr = self.sample_rate.max(1);
        let out_sr = out_sr.max(1);
        if in_sr == out_sr {
            let to_read = needed.min(rx.slots());
            if to_read > 0 {
                if let Ok(chunk) = rx.read_chunk(to_read) {
                    let (first, second) = chunk.as_slices();
                    let n1 = first.len();
                    self.buf[..n1].copy_from_slice(first);
                    self.buf[n1..to_read].copy_from_slice(second);
                    chunk.commit_all();
                }
            }
        } else {
            let ratio = in_sr as f64 / out_sr as f64;
            let end_pos = self.resample_phase + frames as f64 * ratio;
            let raw_frames_needed =
                (end_pos.ceil() as usize + 1).min(self.raw_buf.len() / ext_in_ch);
            let raw_samples = raw_frames_needed * ext_in_ch;
            let to_read = raw_samples.min(rx.slots());
            if to_read > 0 {
                if let Ok(chunk) = rx.read_chunk(to_read) {
                    let (first, second) = chunk.as_slices();
                    let n1 = first.len();
                    self.raw_buf[..n1].copy_from_slice(first);
                    self.raw_buf[n1..to_read].copy_from_slice(second);
                    chunk.commit_all();
                }
            }
            if to_read < raw_samples {
                self.raw_buf[to_read..raw_samples].fill(0.0);
            }
            let popped = to_read;
            let available_frames = popped / ext_in_ch;
            if available_frames > 0 {
                let mut phase = self.resample_phase;
                for out_i in 0..frames {
                    let idx = phase.floor() as isize;
                    let frac = (phase - idx as f64) as f32;
                    let out_base = out_i * ext_in_ch;
                    for c in 0..ext_in_ch {
                        let s0 = if idx <= 0 {
                            self.prev_frame[c]
                        } else {
                            let f0 = ((idx - 1) as usize).min(available_frames - 1);
                            self.raw_buf[f0 * ext_in_ch + c]
                        };
                        let f1 = (idx.max(0) as usize).min(available_frames - 1);
                        let s1 = self.raw_buf[f1 * ext_in_ch + c];
                        if out_base + c < self.buf.len() {
                            self.buf[out_base + c] = s0 + (s1 - s0) * frac;
                        }
                    }
                    phase += ratio;
                }
                let consumed = (phase.floor() as usize).min(available_frames);
                if consumed > 0 {
                    let last_base = (consumed - 1) * ext_in_ch;
                    for c in 0..ext_in_ch {
                        self.prev_frame[c] = self.raw_buf[last_base + c];
                    }
                }
                self.resample_phase = (phase - consumed as f64).max(0.0);
            }
        }
    }
}

/// Real-time audio graph and mixer executed inside the audio callback thread.
pub struct AudioGraph {
    sample_rate: u32,
    max_block_size: usize,
    bpm: f64,
    is_playing: bool,
    /// Samples of count-in still to click before playback starts at `sample_position`.
    count_in_left: u64,
    metronome: Metronome,
    preview: PreviewPlayer,
    is_recording: bool,
    sample_position: u64,
    stop_at_sample: Option<u64>,
    loop_enabled: bool,
    loop_start_beat: f64,
    loop_end_beat: f64,
    midi_rng_generation: u64,

    tracks: Vec<TrackNode>,
    returns: Vec<TrackNode>,
    master: TrackNode,
    saved_devices: Vec<(TrackId, DeviceChain, [u64; 2], f32, f32)>,
    /// Cached topological processing order of `tracks` (recomputed only on `SyncTracks`/`SetTrackRouting`).
    track_order: [usize; MAX_TRACKS],
    track_order_len: usize,
    /// Whether any downstream track taps this track's buses (cached in `rebuild_routing_plan`).
    pre_fx_tapped: [bool; MAX_TRACKS],
    post_fx_tapped: [bool; MAX_TRACKS],
    post_mixer_tapped: [bool; MAX_TRACKS],
    has_in_bus_source: [bool; MAX_TRACKS],
    midi_tapped: [bool; MAX_TRACKS],
    send_return_idx: [[Option<u8>; MAX_RETURNS]; MAX_TRACKS],
    return_has_audio: [bool; MAX_RETURNS],
    idle_zero_meter_publishes: u8,
    last_decay_frames: usize,
    last_meter_decay: f32,

    track_left: Vec<f32>,
    track_right: Vec<f32>,
    /// Pre-allocated raw input capture buffers for recording (pre-fader, pre-FX).
    rec_track_left: Vec<f32>,
    rec_track_right: Vec<f32>,
    /// Per-track Pre-FX tap bus (for `AudioInputSource::Track` + `TrackTapPoint::PreFx`).
    track_pre_fx_left: FlatBusSlab,
    track_pre_fx_right: FlatBusSlab,
    /// Per-track Post-FX tap bus (for `AudioInputSource::Track` + `TrackTapPoint::PostFx`).
    track_post_fx_left: FlatBusSlab,
    track_post_fx_right: FlatBusSlab,
    /// Per-track Post Mixer output (for `AudioInputSource::Track` + `TrackTapPoint::PostMixer`).
    track_out_left: FlatBusSlab,
    track_out_right: FlatBusSlab,
    /// Per-track routed input bus (for `AudioOutputDest::Track`).
    track_in_bus_left: FlatBusSlab,
    track_in_bus_right: FlatBusSlab,
    return_left: [Vec<f32>; MAX_RETURNS],
    return_right: [Vec<f32>; MAX_RETURNS],
    master_left: Vec<f32>,
    master_right: Vec<f32>,
    midi_buf: Vec<MidiEvent>,
    midi_out_buf: MidiBuffer,
    rec_midi_buf: Vec<MidiEvent>,

    /// Pre-allocated hardware audio input slots (slot 0 = global default `Ext. In`,
    /// slots 1..MAX_AUDIO_IN_SLOTS = additional per-track input devices).
    ext_in_slots: [AudioInputSlot; MAX_AUDIO_IN_SLOTS],

    /// Optional lock-free external MIDI input/output ring buffers.
    midi_in_rx: Option<rtrb::Consumer<IncomingMidiEvent>>,
    midi_in_frame: Vec<IncomingMidiEvent>,
    midi_out_tx: Option<rtrb::Producer<OutgoingMidiEvent>>,

    /// Optional lock-free recording capture outputs (RT -> UI thread).
    rec_audio_tx: Option<rtrb::Producer<RecordedAudioChunk>>,
    rec_midi_tx: Option<rtrb::Producer<RecordedMidiEvent>>,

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
            routing: RtTrackRouting::from(&TrackRouting::default_for(TrackKind::Master)),
            audio_in_slot: None,
            midi_in_port: None,
            midi_out_port: None,
            clips: Vec::new(),
            sends: Vec::new(),
            automation: Vec::new(),
        };

        let graph = Self {
            sample_rate: sample_rate.max(1),
            max_block_size: block,
            bpm: 120.0,
            is_playing: false,
            count_in_left: 0,
            metronome: Metronome::new(),
            preview: PreviewPlayer::new(),
            is_recording: false,
            sample_position: 0,
            stop_at_sample: None,
            loop_enabled: false,
            loop_start_beat: 0.0,
            loop_end_beat: Project::DEFAULT_LOOP_LENGTH_BEATS,
            midi_rng_generation: 1,
            tracks: Vec::with_capacity(MAX_TRACKS),
            returns: Vec::with_capacity(MAX_RETURNS),
            master: TrackNode::new(master_state),
            saved_devices: Vec::with_capacity(MAX_TRACKS),
            track_order: [0; MAX_TRACKS],
            track_order_len: 0,
            pre_fx_tapped: [false; MAX_TRACKS],
            post_fx_tapped: [false; MAX_TRACKS],
            post_mixer_tapped: [false; MAX_TRACKS],
            has_in_bus_source: [false; MAX_TRACKS],
            midi_tapped: [false; MAX_TRACKS],
            send_return_idx: [[None; MAX_RETURNS]; MAX_TRACKS],
            return_has_audio: [false; MAX_RETURNS],
            idle_zero_meter_publishes: 0,
            last_decay_frames: 0,
            last_meter_decay: 0.0,
            track_left: vec![0.0; block],
            track_right: vec![0.0; block],
            rec_track_left: vec![0.0; block],
            rec_track_right: vec![0.0; block],
            track_pre_fx_left: FlatBusSlab::new(MAX_TRACKS, block),
            track_pre_fx_right: FlatBusSlab::new(MAX_TRACKS, block),
            track_post_fx_left: FlatBusSlab::new(MAX_TRACKS, block),
            track_post_fx_right: FlatBusSlab::new(MAX_TRACKS, block),
            track_out_left: FlatBusSlab::new(MAX_TRACKS, block),
            track_out_right: FlatBusSlab::new(MAX_TRACKS, block),
            track_in_bus_left: FlatBusSlab::new(MAX_TRACKS, block),
            track_in_bus_right: FlatBusSlab::new(MAX_TRACKS, block),
            return_left: std::array::from_fn(|_| vec![0.0; block]),
            return_right: std::array::from_fn(|_| vec![0.0; block]),
            master_left: vec![0.0; block],
            master_right: vec![0.0; block],
            midi_buf: Vec::with_capacity(MAX_MIDI_EVENTS),
            midi_out_buf: MidiBuffer::with_capacity(MAX_MIDI_EVENTS),
            rec_midi_buf: Vec::with_capacity(MAX_MIDI_EVENTS),
            ext_in_slots: std::array::from_fn(|_| AudioInputSlot::new(block, sample_rate.max(1))),
            midi_in_rx: None,
            midi_in_frame: Vec::with_capacity(MAX_EXT_MIDI_PER_BLOCK),
            midi_out_tx: None,
            rec_audio_tx: None,
            rec_midi_tx: None,
            cmd_rx,
            drop_tx,
            meter_tx,
            transport,
        };
        graph.publish_transport();
        graph
    }

    /// Attach the primary external hardware audio input ring buffer (slot 0).
    pub fn set_audio_input(&mut self, rx: rtrb::Consumer<f32>, channels: usize, sample_rate: u32) {
        self.set_audio_input_slot(0, Some(rx), channels, sample_rate);
    }

    /// Attach or detach a hardware audio input ring buffer at `slot` (`0..MAX_AUDIO_IN_SLOTS`).
    pub fn set_audio_input_slot(
        &mut self,
        slot: usize,
        rx: Option<rtrb::Consumer<f32>>,
        channels: usize,
        sample_rate: u32,
    ) {
        if slot >= MAX_AUDIO_IN_SLOTS {
            if let Some(r) = rx {
                let _ = self.drop_tx.push(RetiredResource::AudioInputRx(r));
            }
            return;
        }
        let s = &mut self.ext_in_slots[slot];
        if let Some(old_rx) = s.rx.take() {
            let _ = self.drop_tx.push(RetiredResource::AudioInputRx(old_rx));
        }
        s.rx = rx;
        s.channels = if s.rx.is_some() {
            channels.clamp(1, MAX_HW_CHANNELS)
        } else {
            0
        };
        s.sample_rate = if sample_rate > 0 {
            sample_rate
        } else {
            self.sample_rate
        };
        s.resample_phase = 0.0;
        s.prev_frame = [0.0; MAX_HW_CHANNELS];
    }

    /// Attach lock-free recording capture ring buffers (called off the RT thread before streaming).
    pub fn set_recording_outputs(
        &mut self,
        audio_tx: rtrb::Producer<RecordedAudioChunk>,
        midi_tx: rtrb::Producer<RecordedMidiEvent>,
    ) {
        self.rec_audio_tx = Some(audio_tx);
        self.rec_midi_tx = Some(midi_tx);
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
        self.rec_track_left.resize(block, 0.0);
        self.rec_track_right.resize(block, 0.0);
        self.track_pre_fx_left.resize(MAX_TRACKS, block);
        self.track_pre_fx_right.resize(MAX_TRACKS, block);
        self.track_post_fx_left.resize(MAX_TRACKS, block);
        self.track_post_fx_right.resize(MAX_TRACKS, block);
        self.track_out_left.resize(MAX_TRACKS, block);
        self.track_out_right.resize(MAX_TRACKS, block);
        self.track_in_bus_left.resize(MAX_TRACKS, block);
        self.track_in_bus_right.resize(MAX_TRACKS, block);
        for slot in &mut self.ext_in_slots {
            slot.resize(block);
        }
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
        self.publish_transport();
    }

    #[inline]
    fn publish_transport(&self) {
        self.transport.store(TransportSnapshot {
            is_playing: self.is_playing,
            counting_in: self.count_in_left > 0,
            is_recording: self.is_recording,
            sample_position: self.sample_position,
            sample_rate: self.sample_rate,
            bpm: self.bpm,
            loop_samples: self.loop_samples(),
        });
    }

    /// The loop playback goes round in. Playing up to a stop position ignores the loop.
    fn loop_samples(&self) -> Option<(u64, u64)> {
        if !self.loop_enabled || self.stop_at_sample.is_some() {
            return None;
        }
        let sr = self.sample_rate as f64;
        let start = beats_to_samples(self.loop_start_beat, sr, self.bpm);
        let end = beats_to_samples(self.loop_end_beat, sr, self.bpm);
        (end > start).then_some((start, end))
    }

    fn start_playing(&mut self) {
        self.is_playing = true;
        self.count_in_left = 0;
        self.midi_rng_generation = self.midi_rng_generation.wrapping_add(1);
        self.idle_zero_meter_publishes = 0;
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
        incoming: &mut Vec<TrackRuntimeState>,
        saved: &mut Vec<(TrackId, DeviceChain, [u64; 2], f32, f32)>,
        drop_tx: &mut rtrb::Producer<RetiredResource>,
    ) {
        saved.clear();
        // 1. Extract existing device chains and ramp/note state into `saved`, keeping old
        //    `TrackRuntimeState`s in `dest` temporarily so we can swap them into `incoming`.
        for node in dest.iter_mut() {
            let devices = std::mem::replace(&mut node.devices, DeviceChain::new());
            if saved.len() < saved.capacity() {
                saved.push((
                    node.state.id,
                    devices,
                    node.active_notes,
                    node.mute_gain,
                    node.route_gain,
                ));
            } else {
                let mut devs = devices;
                devs.retire_all(drop_tx);
            }
        }

        // 2. Swap incoming states into `dest` and move old states into `incoming` (reusing
        //    `incoming`'s heap buffer so the entire batch retires in one `SyncPayload` push).
        let common = dest.len().min(incoming.len());
        for i in 0..common {
            std::mem::swap(&mut dest[i].state, &mut incoming[i]);
            dest[i].clear_automation();
            dest[i].live_midi_len = 0;
            dest[i].routed_midi_len = 0;
            dest[i].last_midi_len = 0;
            dest[i].resolved = ResolvedRouting::default();
            dest[i].reset_meter();
        }
        if incoming.len() > common {
            for state in incoming.drain(common..) {
                if dest.len() < dest.capacity() {
                    dest.push(TrackNode::new(state));
                } else {
                    retire_track_state_vecs(state, drop_tx);
                }
            }
        } else {
            while dest.len() > common {
                if let Some(old_node) = dest.pop() {
                    if incoming.len() < incoming.capacity() {
                        incoming.push(old_node.state);
                    } else {
                        retire_track_state_vecs(old_node.state, drop_tx);
                    }
                }
            }
        }

        // 3. Re-attach preserved device chains and smooth gain/note state by TrackId.
        for node in dest.iter_mut() {
            let default_gain = if node.state.muted { 0.0 } else { 1.0 };
            if let Some(pos) = saved.iter().position(|(id, _, _, _, _)| *id == node.state.id) {
                let (_, devs, notes, mg, rg) = saved.swap_remove(pos);
                node.devices = devs;
                node.active_notes = notes;
                node.mute_gain = mg;
                node.route_gain = rg;
            } else {
                node.active_notes = [0, 0];
                node.mute_gain = default_gain;
                node.route_gain = default_gain;
            }
        }

        // 4. Retire any processors that belonged to removed tracks.
        while let Some((_, mut devs, _, _, _)) = saved.pop() {
            devs.retire_all(drop_tx);
        }
    }

    /// Precompute resolved per-track routing indices and topological processing order.
    /// Called only on topology changes (`SyncTracks` / `SetTrackRouting`), zero heap allocations.
    fn rebuild_routing_plan(&mut self) {
        let track_count = self.tracks.len().min(MAX_TRACKS);
        let active_returns = self.returns.len().min(MAX_RETURNS);
        let mut in_degree = [0u16; MAX_TRACKS];
        self.pre_fx_tapped = [false; MAX_TRACKS];
        self.post_fx_tapped = [false; MAX_TRACKS];
        self.post_mixer_tapped = [false; MAX_TRACKS];
        self.has_in_bus_source = [false; MAX_TRACKS];
        self.midi_tapped = [false; MAX_TRACKS];
        self.send_return_idx = [[None; MAX_RETURNS]; MAX_TRACKS];

        // 1. Resolve all track-index, return-send, and hardware-slot references once.
        for i in 0..track_count {
            for (s_idx, send) in self.tracks[i].state.sends.iter().take(MAX_RETURNS).enumerate() {
                self.send_return_idx[i][s_idx] = self.returns[..active_returns]
                    .iter()
                    .position(|r| r.state.id == send.return_id)
                    .map(|idx| idx as u8);
            }
            let tid = self.tracks[i].state.id;
            let audio_in_slot = match self.tracks[i].state.routing.audio_in {
                RtAudioInputSource::ExtIn => Some(
                    self.tracks[i]
                        .state
                        .audio_in_slot
                        .unwrap_or(0)
                        .min(MAX_AUDIO_IN_SLOTS - 1),
                ),
                RtAudioInputSource::Device => self.tracks[i]
                    .state
                    .audio_in_slot
                    .filter(|&s| s < MAX_AUDIO_IN_SLOTS),
                RtAudioInputSource::NoInput | RtAudioInputSource::Track(_) => None,
            };
            let audio_in_track_idx = match self.tracks[i].state.routing.audio_in {
                RtAudioInputSource::Track(src_id) if src_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == src_id),
                _ => None,
            };
            let audio_out_track_idx = match self.tracks[i].state.routing.audio_out {
                AudioOutputDest::Track(dst_id) if dst_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == dst_id),
                _ => None,
            };
            let midi_in_track_idx = match self.tracks[i].state.routing.midi_in {
                RtMidiInputSource::Track(src_id) if src_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == src_id),
                _ => None,
            };
            let midi_out_track_idx = match self.tracks[i].state.routing.midi_out {
                RtMidiOutputDest::Track(dst_id) if dst_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == dst_id),
                _ => None,
            };

            self.tracks[i].resolved = ResolvedRouting {
                audio_in_slot,
                audio_in_track_idx,
                audio_out_track_idx,
                midi_in_track_idx,
                midi_out_track_idx,
            };

            if let Some(src_idx) = audio_in_track_idx {
                in_degree[i] = in_degree[i].saturating_add(1);
                match self.tracks[i].state.routing.audio_in_tap {
                    TrackTapPoint::PreFx => self.pre_fx_tapped[src_idx] = true,
                    TrackTapPoint::PostFx => self.post_fx_tapped[src_idx] = true,
                    TrackTapPoint::PostMixer => self.post_mixer_tapped[src_idx] = true,
                }
            }
            if let Some(src_idx) = midi_in_track_idx {
                in_degree[i] = in_degree[i].saturating_add(1);
                self.midi_tapped[src_idx] = true;
            }
            if let Some(dst_idx) = audio_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_add(1);
                self.has_in_bus_source[dst_idx] = true;
                self.post_mixer_tapped[i] = true;
            }
            if let Some(dst_idx) = midi_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_add(1);
                self.midi_tapped[i] = true;
            }
        }

        // 2. Kahn's topological sort into `self.track_order` (breaks cycles deterministically).
        let mut visited = [false; MAX_TRACKS];
        let mut order_len = 0usize;
        while order_len < track_count {
            let next = (0..track_count)
                .find(|&i| !visited[i] && in_degree[i] == 0)
                .or_else(|| (0..track_count).find(|&i| !visited[i]));
            let Some(u) = next else {
                break;
            };
            visited[u] = true;
            self.track_order[order_len] = u;
            order_len += 1;

            for v in 0..track_count {
                if visited[v] {
                    continue;
                }
                let rv = self.tracks[v].resolved;
                if rv.audio_in_track_idx == Some(u) {
                    in_degree[v] = in_degree[v].saturating_sub(1);
                }
                if rv.midi_in_track_idx == Some(u) {
                    in_degree[v] = in_degree[v].saturating_sub(1);
                }
            }
            let ru = self.tracks[u].resolved;
            if let Some(dst_idx) = ru.audio_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_sub(1);
            }
            if let Some(dst_idx) = ru.midi_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_sub(1);
            }
        }
        self.track_order_len = order_len;
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                EngineCommand::Play => self.start_playing(),
                EngineCommand::PlayAfterCountIn { bars } => {
                    if self.is_playing {
                        self.is_playing = false;
                        self.mark_all_midi_notes_off();
                    }
                    self.count_in_left = self.metronome.count_in_samples(
                        bars,
                        self.sample_position,
                        self.sample_rate as f64,
                        self.bpm,
                    );
                    if self.count_in_left == 0 {
                        self.start_playing();
                    }
                }
                EngineCommand::Stop => {
                    self.count_in_left = 0;
                    self.is_recording = false;
                    self.stop_at_sample = None;
                    if self.is_playing {
                        self.is_playing = false;
                        self.mark_all_midi_notes_off();
                    }
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SetStopAtSample(stop_at) => {
                    self.stop_at_sample = stop_at;
                }
                EngineCommand::SetRecording(recording) => {
                    self.is_recording = recording;
                }
                EngineCommand::SeekSamples(pos) => {
                    self.sample_position = pos;
                    self.mark_all_midi_notes_off();
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SetBpm(bpm) => {
                    if bpm.is_finite() && bpm > 0.0 {
                        let previous = self.bpm;
                        self.bpm = bpm.clamp(20.0, 999.0);
                        if self.count_in_left > 0 && self.bpm != previous {
                            let left = self.count_in_left as f64 * previous / self.bpm;
                            self.count_in_left = (left.round() as u64).max(1);
                        }
                    }
                }
                EngineCommand::SetBeatsPerBar(beats) => {
                    self.metronome.beats_per_bar = beats.max(1);
                }
                EngineCommand::SetMetronome(config) => {
                    self.metronome.config = config;
                }
                EngineCommand::PlayPreview {
                    buffer,
                    start_frame,
                } => {
                    self.preview.play(buffer, start_frame, &mut self.drop_tx);
                }
                EngineCommand::StopPreview => self.preview.stop(&mut self.drop_tx),
                EngineCommand::SetPreviewGain(gain) => self.preview.gain = gain,
                EngineCommand::SetLoop {
                    enabled,
                    start_beat,
                    end_beat,
                } => {
                    self.loop_enabled = enabled;
                    if start_beat.is_finite() && end_beat.is_finite() {
                        let start = start_beat.max(0.0);
                        let end = end_beat.max(start);
                        self.loop_start_beat = start;
                        self.loop_end_beat = end;
                    }
                }
                EngineCommand::SyncTracks(mut payload) => {
                    std::mem::swap(&mut self.master.state, &mut payload.master);
                    self.master.clear_automation();

                    Self::sync_track_list(
                        &mut self.tracks,
                        &mut payload.tracks,
                        &mut self.saved_devices,
                        &mut self.drop_tx,
                    );
                    Self::sync_track_list(
                        &mut self.returns,
                        &mut payload.returns,
                        &mut self.saved_devices,
                        &mut self.drop_tx,
                    );
                    let _ = self.drop_tx.push(RetiredResource::SyncPayload(payload));
                    self.rebuild_routing_plan();
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SyncTrackClips { track_id, clips } => {
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.state.id == track_id) {
                        let old = std::mem::replace(&mut t.state.clips, clips);
                        let _ = self.drop_tx.push(RetiredResource::Clips(old));
                    } else {
                        let _ = self.drop_tx.push(RetiredResource::Clips(clips));
                    }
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
                EngineCommand::SetTrackRouting(payload) => {
                    if let Some(t) = self.find_track_mut(payload.track_id) {
                        t.state.routing = payload.routing;
                        t.state.audio_in_slot = payload.audio_in_slot;
                        t.state.midi_in_port = payload.midi_in_port;
                        t.state.midi_out_port = payload.midi_out_port;
                    }
                    let _ = self.drop_tx.push(RetiredResource::TrackRouting(payload));
                    self.rebuild_routing_plan();
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SetAudioInputSlot {
                    slot,
                    rx,
                    channels,
                    sample_rate,
                } => {
                    self.set_audio_input_slot(slot, rx, channels, sample_rate);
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
                    processor,
                } => {
                    // `processor.prepare(...)` is executed on the UI thread in `AudioEngine::send`
                    // so the real-time audio thread never locks, allocates, or activates plugins.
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
                EngineCommand::MoveDevice {
                    track_id,
                    device_id,
                    index,
                } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.devices.move_to(device_id, index);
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
                EngineCommand::SetTrackAutomation { track_id, lanes } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        let old = std::mem::replace(&mut t.state.automation, lanes);
                        t.clear_automation();
                        let _ = self.drop_tx.push(RetiredResource::Automation(old));
                    } else {
                        let _ = self.drop_tx.push(RetiredResource::Automation(lanes));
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
            self.publish_transport();
            return;
        }

        // Fast idle path: near-0% CPU when stopped and no active devices or monitoring tracks.
        if !self.is_playing
            && self.count_in_left == 0
            && !self.metronome.is_sounding()
            && !self.preview.is_active()
            && !self.has_any_active_device()
            && !self.has_any_monitoring_track()
        {
            // Drain any unread external audio/MIDI inputs so ring buffers stay fresh.
            for slot in &mut self.ext_in_slots {
                slot.drain_idle();
            }
            if let Some(ref mut rx) = self.midi_in_rx {
                while rx.pop().is_ok() {}
            }
            out_interleaved.fill(0.0);
            for t in &mut self.tracks {
                t.active_notes = [0, 0];
                t.pending_all_notes_off = false;
                t.reset_meter();
            }
            if self.idle_zero_meter_publishes < 3 {
                for r in &mut self.returns {
                    r.reset_meter();
                }
                self.master.reset_meter();
                self.publish_zero_meters();
                self.idle_zero_meter_publishes += 1;
            }
            self.publish_transport();
            return;
        }

        let total_frames = out_interleaved.len() / channels;
        let mut frame_offset = 0;

        let loop_bounds = self.loop_samples();

        while frame_offset < total_frames {
            let mut frames = (total_frames - frame_offset).min(self.max_block_size);
            let mut wrap_to_loop_start: Option<u64> = None;
            let mut stop_after_chunk = false;

            if self.is_playing {
                if let Some(stop_at) = self.stop_at_sample {
                    if self.sample_position >= stop_at {
                        self.is_playing = false;
                        self.is_recording = false;
                        self.stop_at_sample = None;
                        self.mark_all_midi_notes_off();
                    } else {
                        let to_stop = (stop_at - self.sample_position) as usize;
                        if to_stop <= frames {
                            frames = to_stop;
                            stop_after_chunk = true;
                        }
                    }
                }
            }

            if self.is_playing {
                if let Some((loop_start, loop_end)) = loop_bounds {
                    if self.sample_position == loop_end {
                        self.sample_position = loop_start;
                        self.midi_rng_generation = self.midi_rng_generation.wrapping_add(1);
                        self.mark_all_midi_notes_off();
                    }
                    if self.sample_position < loop_end {
                        let to_end = (loop_end - self.sample_position) as usize;
                        if to_end <= frames {
                            frames = to_end;
                            wrap_to_loop_start = Some(loop_start);
                        }
                    }
                }
            }

            let counting_in = self.count_in_left > 0;
            if counting_in {
                frames = frames.min(self.count_in_left as usize);
            }

            let slice_start = frame_offset * channels;
            let slice_end = (frame_offset + frames) * channels;
            self.process_chunk(&mut out_interleaved[slice_start..slice_end], frames, channels);
            frame_offset += frames;

            if counting_in {
                self.count_in_left -= frames as u64;
                if self.count_in_left == 0 {
                    self.start_playing();
                }
            } else if stop_after_chunk {
                self.is_playing = false;
                self.is_recording = false;
                self.stop_at_sample = None;
                self.mark_all_midi_notes_off();
            } else if let Some(loop_start) = wrap_to_loop_start {
                self.sample_position = loop_start;
                self.midi_rng_generation = self.midi_rng_generation.wrapping_add(1);
                self.mark_all_midi_notes_off();
            }
        }

        self.publish_transport();
    }

    fn process_chunk(&mut self, out_interleaved: &mut [f32], frames: usize, channels: usize) {
        self.idle_zero_meter_publishes = 0;
        let sr = self.sample_rate as f64;
        let bpm = self.bpm;
        let is_playing = self.is_playing;
        let block_start = self.sample_position;
        let block_end = block_start + frames as u64;
        let context = ProcessContext {
            sample_rate: sr,
            sample_position: block_start,
            bpm,
            beats_per_bar: self.metronome.beats_per_bar,
            is_playing,
            loop_beats: self
                .loop_enabled
                .then_some((self.loop_start_beat, self.loop_end_beat)),
        };
        if self.last_decay_frames != frames {
            self.last_decay_frames = frames;
            self.last_meter_decay =
                (-(frames as f32) / (0.180 * self.sample_rate.max(1) as f32)).exp();
        }
        let meter_decay = self.last_meter_decay;

        // Zero output and master bus; return buses are lazily zeroed only if written to or holding devices.
        out_interleaved.fill(0.0);
        self.master_left[..frames].fill(0.0);
        self.master_right[..frames].fill(0.0);
        let active_returns = self.returns.len().min(MAX_RETURNS);
        self.return_has_audio = [false; MAX_RETURNS];

        // Drain & resample all active hardware audio input slots into their scratch buffers.
        let out_sr = self.sample_rate;
        for slot in &mut self.ext_in_slots {
            slot.drain_and_resample(frames, out_sr);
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

        // Evaluate automation envelopes for this block (manual values apply while stopped).
        if is_playing {
            let beat = samples_to_beats(block_start, sr, bpm);
            for t in &mut self.tracks {
                t.apply_automation(beat);
            }
            for r in &mut self.returns {
                r.apply_automation(beat);
            }
            self.master.apply_automation(beat);
        } else {
            for t in self.tracks.iter_mut().chain(self.returns.iter_mut()) {
                if t.auto_engaged {
                    t.clear_automation();
                }
            }
            if self.master.auto_engaged {
                self.master.clear_automation();
            }
        }

        let any_track_soloed = self.tracks.iter().any(|t| t.state.soloed);
        let any_return_soloed = self.returns.iter().any(|r| r.state.soloed);
        let ramp_step = 1.0 / (MUTE_RAMP_SECS * self.sample_rate.max(1) as f32).max(1.0);

        let meter_buf = self.meter_tx.input_buffer_mut();
        meter_buf.track_meters.clear();
        meter_buf.return_meters.clear();

        // 1. Process Audio & MIDI tracks using the cached topological routing order.
        let order_len = self.track_order_len.min(self.tracks.len()).min(MAX_TRACKS);
        let global_recording = is_playing && self.is_recording;

        // O(N) reverse-topological transitive solo propagation:
        // Only source tracks that actually feed a soloed downstream track keep producing signal
        // when Solo is active; unrelated tracks are completely pruned.
        let mut solo_needed = [false; MAX_TRACKS];
        if any_track_soloed {
            for order_pos in (0..order_len).rev() {
                let u = self.track_order[order_pos];
                let r = self.tracks[u].resolved;
                let mut needed =
                    solo_needed[u] || (self.tracks[u].state.soloed && !self.tracks[u].eff_muted());
                if !needed {
                    if let Some(dst) = r.audio_out_track_idx {
                        if solo_needed[dst] {
                            needed = true;
                        }
                    }
                }
                if !needed {
                    if let Some(dst) = r.midi_out_track_idx {
                        if solo_needed[dst] {
                            needed = true;
                        }
                    }
                }
                if needed && !self.tracks[u].eff_muted() {
                    solo_needed[u] = true;
                    if let Some(src) = r.audio_in_track_idx {
                        solo_needed[src] = true;
                    }
                    if let Some(src) = r.midi_in_track_idx {
                        solo_needed[src] = true;
                    }
                }
            }
        }

        for order_pos in 0..order_len {
            let track_idx = self.track_order[order_pos];
            let resolved = self.tracks[track_idx].resolved;
            let audible = !self.tracks[track_idx].eff_muted()
                && (!any_track_soloed || self.tracks[track_idx].state.soloed);
            // A track produces inter-track signal when audible OR transitively feeding a soloed track.
            let produces_signal = audible
                || (any_track_soloed
                    && !self.tracks[track_idx].eff_muted()
                    && solo_needed[track_idx]);
            let has_devices = self.tracks[track_idx].devices.has_active();
            let monitoring = self.tracks[track_idx].is_monitoring();
            let recording_track = global_recording && self.tracks[track_idx].state.armed;
            let tapped_pre_mixer = self.pre_fx_tapped[track_idx] || self.post_fx_tapped[track_idx];
            let ramping_out = self.tracks[track_idx].mute_gain > 0.0
                || self.tracks[track_idx].route_gain > 0.0;

            if !produces_signal
                && !has_devices
                && !monitoring
                && !recording_track
                && !tapped_pre_mixer
                && !ramping_out
            {
                if self.pre_fx_tapped[track_idx] {
                    self.track_pre_fx_left.slice_mut(track_idx, frames).fill(0.0);
                    self.track_pre_fx_right.slice_mut(track_idx, frames).fill(0.0);
                }
                if self.post_fx_tapped[track_idx] {
                    self.track_post_fx_left.slice_mut(track_idx, frames).fill(0.0);
                    self.track_post_fx_right.slice_mut(track_idx, frames).fill(0.0);
                }
                if self.post_mixer_tapped[track_idx] {
                    self.track_out_left.slice_mut(track_idx, frames).fill(0.0);
                    self.track_out_right.slice_mut(track_idx, frames).fill(0.0);
                }
                if self.has_in_bus_source[track_idx] {
                    self.track_in_bus_left.slice_mut(track_idx, frames).fill(0.0);
                    self.track_in_bus_right.slice_mut(track_idx, frames).fill(0.0);
                }
                self.tracks[track_idx].last_midi_len = 0;
                self.tracks[track_idx].reset_meter();
                if meter_buf.track_meters.len() < meter_buf.track_meters.capacity() {
                    meter_buf
                        .track_meters
                        .push((self.tracks[track_idx].state.id, MeterLevel::default()));
                }
                continue;
            }

            let t_l = &mut self.track_left[..frames];
            let t_r = &mut self.track_right[..frames];
            // Seed from inter-track `AudioOutputDest::Track` bus only if any upstream track targets us.
            let mut has_in_bus = false;
            let mut buf_zeroed = false;
            if self.has_in_bus_source[track_idx] {
                let in_bus_l = self.track_in_bus_left.slice_mut(track_idx, frames);
                let in_bus_r = self.track_in_bus_right.slice_mut(track_idx, frames);
                for i in 0..frames {
                    let l = in_bus_l[i];
                    let r = in_bus_r[i];
                    t_l[i] = l;
                    t_r[i] = r;
                    if l != 0.0 || r != 0.0 {
                        has_in_bus = true;
                    }
                }
                in_bus_l.fill(0.0);
                in_bus_r.fill(0.0);
                buf_zeroed = true;
            }
            let mut has_audio = has_in_bus;

            self.midi_buf.clear();
            self.rec_midi_buf.clear();

            let flushed_all_notes_off = self.tracks[track_idx].pending_all_notes_off;
            if flushed_all_notes_off {
                self.tracks[track_idx].flush_active_notes_to_midi(&mut self.midi_buf);
            }

            if self.tracks[track_idx].live_midi_len > 0 {
                if produces_signal || has_devices || recording_track {
                    self.tracks[track_idx].drain_live_midi_to(&mut self.rec_midi_buf);
                    if produces_signal || has_devices {
                        for &ev in &self.rec_midi_buf {
                            push_midi(&mut self.midi_buf, ev);
                        }
                    }
                } else {
                    self.tracks[track_idx].live_midi_len = 0;
                }
            }

            // Drain any MIDI pushed to this track via another track's `MidiOutputDest::Track`.
            if self.tracks[track_idx].routed_midi_len > 0 {
                if produces_signal || has_devices || monitoring || recording_track {
                    let prev_len = self.rec_midi_buf.len();
                    self.tracks[track_idx].drain_routed_midi_to(&mut self.rec_midi_buf);
                    if produces_signal || has_devices || monitoring {
                        for &ev in &self.rec_midi_buf[prev_len..] {
                            push_midi(&mut self.midi_buf, ev);
                        }
                    }
                } else {
                    self.tracks[track_idx].routed_midi_len = 0;
                }
            }

            let track_kind = self.tracks[track_idx].state.kind;
            let track_id = self.tracks[track_idx].state.id;

            // Input monitoring & recording capture (Audio From / MIDI From).
            // Recording captures the dry pre-fader/pre-FX input even when MonitorMode::Off.
            if monitoring || recording_track {
                match track_kind {
                    TrackKind::Audio => {
                        let rec_l = &mut self.rec_track_left[..frames];
                        let rec_r = &mut self.rec_track_right[..frames];
                        rec_l.fill(0.0);
                        rec_r.fill(0.0);

                        let has_audio_input = match self.tracks[track_idx].state.routing.audio_in {
                            RtAudioInputSource::ExtIn | RtAudioInputSource::Device => {
                                if let Some(slot_idx) = resolved.audio_in_slot {
                                    if let Some(slot) = self.ext_in_slots.get(slot_idx) {
                                        if slot.channels > 0 {
                                            mix_ext_audio_in(
                                                &slot.buf,
                                                slot.channels,
                                                self.tracks[track_idx]
                                                    .state
                                                    .routing
                                                    .audio_in_channel,
                                                rec_l,
                                                rec_r,
                                                frames,
                                            );
                                        }
                                    }
                                }
                                true
                            }
                            RtAudioInputSource::Track(_) => {
                                if let Some(src_idx) = resolved.audio_in_track_idx {
                                    let (s_l, s_r) = match self.tracks[track_idx]
                                        .state
                                        .routing
                                        .audio_in_tap
                                    {
                                        TrackTapPoint::PreFx => (
                                            self.track_pre_fx_left.slice(src_idx, frames),
                                            self.track_pre_fx_right.slice(src_idx, frames),
                                        ),
                                        TrackTapPoint::PostFx => (
                                            self.track_post_fx_left.slice(src_idx, frames),
                                            self.track_post_fx_right.slice(src_idx, frames),
                                        ),
                                        TrackTapPoint::PostMixer => (
                                            self.track_out_left.slice(src_idx, frames),
                                            self.track_out_right.slice(src_idx, frames),
                                        ),
                                    };
                                    for i in 0..frames {
                                        rec_l[i] += s_l[i];
                                        rec_r[i] += s_r[i];
                                    }
                                }
                                true
                            }
                            RtAudioInputSource::NoInput => false,
                        };

                        // Mix configured `Audio From` source into track audio when monitoring,
                        // BEFORE merging `in_bus` into `rec_l/rec_r` (avoids double-counting `in_bus`).
                        if monitoring && has_audio_input {
                            if !buf_zeroed {
                                t_l.fill(0.0);
                                t_r.fill(0.0);
                                buf_zeroed = true;
                            }
                            for i in 0..frames {
                                t_l[i] += rec_l[i];
                                t_r[i] += rec_r[i];
                            }
                            has_audio = true;
                        }

                        if recording_track && (has_audio_input || has_in_bus) {
                            if has_in_bus {
                                // `t_l/t_r` contains `in_bus` (plus `rec_l/rec_r` if monitoring).
                                // When not monitoring, `t_l/t_r` is purely `in_bus`; when monitoring,
                                // `t_l/t_r` is already `in_bus + audio_in`.
                                if monitoring && has_audio_input {
                                    rec_l.copy_from_slice(t_l);
                                    rec_r.copy_from_slice(t_r);
                                } else {
                                    for i in 0..frames {
                                        rec_l[i] += t_l[i];
                                        rec_r[i] += t_r[i];
                                    }
                                }
                            }
                            if let Some(ref mut rec_tx) = self.rec_audio_tx {
                                let mut off = 0usize;
                                while off < frames {
                                    let n = (frames - off).min(RECORD_AUDIO_CHUNK_FRAMES);
                                    if let Ok(mut chunk) = rec_tx.write_chunk_uninit(1) {
                                        let (first, _) = chunk.as_mut_slices();
                                        let slot_ptr = first[0].as_mut_ptr();
                                        // Initialize RecordedAudioChunk directly inside the ring buffer
                                        // to avoid 2 KiB stack zeroing + triple memcpy per chunk.
                                        unsafe {
                                            std::ptr::addr_of_mut!((*slot_ptr).track_id)
                                                .write(track_id);
                                            std::ptr::addr_of_mut!((*slot_ptr).start_sample)
                                                .write(block_start + off as u64);
                                            std::ptr::addr_of_mut!((*slot_ptr).frames)
                                                .write(n as u16);
                                            let dst_l = std::ptr::addr_of_mut!((*slot_ptr).left)
                                                as *mut f32;
                                            let dst_r = std::ptr::addr_of_mut!((*slot_ptr).right)
                                                as *mut f32;
                                            std::ptr::copy_nonoverlapping(
                                                rec_l.as_ptr().add(off),
                                                dst_l,
                                                n,
                                            );
                                            std::ptr::copy_nonoverlapping(
                                                rec_r.as_ptr().add(off),
                                                dst_r,
                                                n,
                                            );
                                            if n < RECORD_AUDIO_CHUNK_FRAMES {
                                                let rem = RECORD_AUDIO_CHUNK_FRAMES - n;
                                                std::ptr::write_bytes(dst_l.add(n), 0, rem);
                                                std::ptr::write_bytes(dst_r.add(n), 0, rem);
                                            }
                                            chunk.commit_all();
                                        }
                                    }
                                    off += n;
                                }
                            }
                        }
                    }
                    TrackKind::Midi => {
                        let ch_filter = self.tracks[track_idx].state.routing.midi_in_channel;
                        let prev_len = self.rec_midi_buf.len();
                        match self.tracks[track_idx].state.routing.midi_in {
                            RtMidiInputSource::AllIns => {
                                for incoming in &self.midi_in_frame {
                                    if ch_filter
                                        .matches_zero_based(incoming.event.channel())
                                    {
                                        push_midi(
                                            &mut self.rec_midi_buf,
                                            MidiEvent {
                                                sample_offset: 0,
                                                kind: incoming.event,
                                            },
                                        );
                                    }
                                }
                            }
                            RtMidiInputSource::Device => {
                                if let Some(target_port) = self.tracks[track_idx].state.midi_in_port
                                {
                                    for incoming in &self.midi_in_frame {
                                        if incoming.port_idx == target_port
                                            && ch_filter.matches_zero_based(incoming.event.channel())
                                        {
                                            push_midi(
                                                &mut self.rec_midi_buf,
                                                MidiEvent {
                                                    sample_offset: 0,
                                                    kind: incoming.event,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            RtMidiInputSource::Track(_) => {
                                if let Some(src_idx) = resolved.midi_in_track_idx {
                                    let len = self.tracks[src_idx].last_midi_len;
                                    for i in 0..len {
                                        if let Some(ev) = self.tracks[src_idx].last_midi[i] {
                                            if ch_filter
                                                .matches_zero_based(ev.kind.channel())
                                            {
                                                push_midi(&mut self.rec_midi_buf, ev);
                                            }
                                        }
                                    }
                                }
                            }
                            RtMidiInputSource::NoInput => {}
                        }

                        if monitoring {
                            for &ev in &self.rec_midi_buf[prev_len..] {
                                push_midi(&mut self.midi_buf, ev);
                            }
                        }

                        if recording_track {
                            if let Some(ref mut rec_tx) = self.rec_midi_tx {
                                for &ev in &self.rec_midi_buf {
                                    let _ = rec_tx.push(RecordedMidiEvent {
                                        track_id,
                                        sample_position: block_start + ev.sample_offset as u64,
                                        event: ev.kind,
                                    });
                                }
                            }
                        }
                    }
                    TrackKind::Return | TrackKind::Master => {}
                }
            }

            // Clip playback (Ableton Live rules):
            // - Monitor::In: clips are always muted.
            // - Monitor::Auto: clips play back even when armed, and are only muted while actively recording.
            // - Monitor::Off: clips play back unless actively recording.
            // - Tracks with active devices keep receiving clips/MIDI even when muted/un-soloed so
            //   delays, reverbs, and synth notes stay seamless when unmuted/unsoloed (post-FX mute).
            // - Tracks ramping down (`ramping_out`) keep rendering their audio for the 5ms fade-out.
            let monitor_in = self.tracks[track_idx].state.routing.monitor == MonitorMode::In
                && self.tracks[track_idx].state.routing.has_input(track_kind);
            if is_playing
                && (produces_signal || has_devices || tapped_pre_mixer || ramping_out)
                && !monitor_in
                && !recording_track
            {
                match track_kind {
                    TrackKind::Audio => {
                        if mix_audio_clips(
                            &self.tracks[track_idx].state.clips,
                            t_l,
                            t_r,
                            &mut buf_zeroed,
                            block_start,
                            block_end,
                            self.sample_rate,
                            bpm,
                        ) {
                            has_audio = true;
                        }
                    }
                    TrackKind::Midi => {
                        if has_devices
                            || self.midi_tapped[track_idx]
                            || !matches!(
                                self.tracks[track_idx].state.routing.midi_out,
                                RtMidiOutputDest::NoOutput
                            )
                        {
                            collect_midi_events(
                                &mut self.tracks[track_idx],
                                &mut self.midi_buf,
                                block_start,
                                block_end,
                                sr,
                                bpm,
                                self.midi_rng_generation,
                            );
                        }
                    }
                    TrackKind::Return | TrackKind::Master => {}
                }
            }

            // Capture Pre-FX tap before running this track's device chain (only when tapped).
            if self.pre_fx_tapped[track_idx] {
                if buf_zeroed {
                    self.track_pre_fx_left
                        .slice_mut(track_idx, frames)
                        .copy_from_slice(t_l);
                    self.track_pre_fx_right
                        .slice_mut(track_idx, frames)
                        .copy_from_slice(t_r);
                } else {
                    self.track_pre_fx_left.slice_mut(track_idx, frames).fill(0.0);
                    self.track_pre_fx_right.slice_mut(track_idx, frames).fill(0.0);
                }
            }

            if has_devices {
                if !buf_zeroed {
                    t_l.fill(0.0);
                    t_r.fill(0.0);
                }
                let midi_replaced = self.tracks[track_idx].devices.process_in_place(
                    t_l,
                    t_r,
                    &mut self.midi_buf,
                    &mut self.midi_out_buf,
                    &context,
                    flushed_all_notes_off,
                );
                if midi_replaced && track_kind == TrackKind::Midi && !flushed_all_notes_off {
                    let active = &mut self.tracks[track_idx].active_notes;
                    for ev in &self.midi_buf {
                        match ev.kind {
                            MidiEventKind::NoteOn { note, velocity, .. } if velocity > 0 => {
                                let p = (note & 0x7F) as usize;
                                active[p / 64] |= 1u64 << (p % 64);
                            }
                            MidiEventKind::NoteOff { note, .. }
                            | MidiEventKind::NoteOn { note, velocity: 0, .. } => {
                                let p = (note & 0x7F) as usize;
                                active[p / 64] &= !(1u64 << (p % 64));
                            }
                            MidiEventKind::ControlChange { controller: 123, .. } => {
                                *active = [0, 0];
                            }
                            _ => {}
                        }
                    }
                }
                has_audio = true;
            }

            // Record post-device MIDI events on this track only when a downstream track taps `MIDI From`.
            if track_kind == TrackKind::Midi {
                if self.midi_tapped[track_idx] {
                    self.tracks[track_idx].record_last_midi(&self.midi_buf);
                } else {
                    self.tracks[track_idx].last_midi_len = 0;
                }
            }

            // Capture Post-FX tap after devices, before volume/pan/mute (only when tapped).
            if self.post_fx_tapped[track_idx] {
                if has_audio {
                    self.track_post_fx_left
                        .slice_mut(track_idx, frames)
                        .copy_from_slice(t_l);
                    self.track_post_fx_right
                        .slice_mut(track_idx, frames)
                        .copy_from_slice(t_r);
                } else {
                    self.track_post_fx_left
                        .slice_mut(track_idx, frames)
                        .fill(0.0);
                    self.track_post_fx_right
                        .slice_mut(track_idx, frames)
                        .fill(0.0);
                }
            }

            // MIDI To routing (when a MIDI track has no audio devices or routes MIDI out)
            if track_kind == TrackKind::Midi && produces_signal && !self.midi_buf.is_empty() {
                let out_ch = self.tracks[track_idx]
                    .state
                    .routing
                    .midi_out_channel
                    .clamp(1, 16)
                    - 1;
                match self.tracks[track_idx].state.routing.midi_out {
                    RtMidiOutputDest::Device => {
                        if audible {
                            if let (Some(port_idx), Some(ref mut tx)) = (
                                self.tracks[track_idx].state.midi_out_port,
                                self.midi_out_tx.as_mut(),
                            ) {
                                for ev in &self.midi_buf {
                                    let _ = tx.push(OutgoingMidiEvent {
                                        port_idx,
                                        event: ev.kind.with_channel(out_ch),
                                    });
                                }
                            }
                        }
                    }
                    RtMidiOutputDest::Track(_) => {
                        if let Some(dest_idx) = resolved.midi_out_track_idx {
                            for ev in &self.midi_buf {
                                self.tracks[dest_idx].push_routed_midi(MidiEvent {
                                    sample_offset: ev.sample_offset,
                                    kind: ev.kind.with_channel(out_ch),
                                });
                            }
                        }
                    }
                    RtMidiOutputDest::NoOutput => {}
                }
            }

            let target_mute = if audible { 1.0f32 } else { 0.0f32 };
            let target_route = if produces_signal { 1.0f32 } else { 0.0f32 };
            let mut cur_mute = self.tracks[track_idx].mute_gain;
            let mut cur_route = self.tracks[track_idx].route_gain;
            let active_mute = audible || cur_mute > 0.0;
            let active_route = produces_signal || cur_route > 0.0;

            if !has_audio {
                // Silent audio track or uninstrumented MIDI track: advance gain ramps analytically
                // without running any per-sample mix/pan/send loops.
                self.tracks[track_idx].mute_gain =
                    advance_ramp(cur_mute, target_mute, ramp_step, frames);
                self.tracks[track_idx].route_gain =
                    advance_ramp(cur_route, target_route, ramp_step, frames);
                self.tracks[track_idx].sync_gain_targets();
                if self.post_mixer_tapped[track_idx] {
                    self.track_out_left.slice_mut(track_idx, frames).fill(0.0);
                    self.track_out_right.slice_mut(track_idx, frames).fill(0.0);
                }
                let meter = if active_mute || active_route {
                    self.tracks[track_idx].update_meter(0.0, 0.0, meter_decay)
                } else {
                    self.tracks[track_idx].reset_meter();
                    MeterLevel::default()
                };
                if meter_buf.track_meters.len() < meter_buf.track_meters.capacity() {
                    meter_buf
                        .track_meters
                        .push((self.tracks[track_idx].state.id, meter));
                }
                continue;
            }

            let mut peak_l = 0.0f32;
            let mut peak_r = 0.0f32;

            if active_mute || active_route {
                let (mut gain_l, mut gain_r, step_l, step_r) =
                    self.tracks[track_idx].gain_ramp(frames);
                let is_master_out = matches!(
                    self.tracks[track_idx].state.routing.audio_out,
                    AudioOutputDest::Master
                );
                let settled = step_l == 0.0
                    && step_r == 0.0
                    && cur_mute == target_mute
                    && cur_route == target_route;
                let has_active_sends = active_mute
                    && self.tracks[track_idx]
                        .state
                        .sends
                        .iter()
                        .enumerate()
                        .any(|(s_idx, _)| {
                            s_idx < MAX_RETURNS
                                && self.send_return_idx[track_idx][s_idx].is_some()
                                && self.tracks[track_idx].eff_send(s_idx) > 0.0
                        });

                if settled
                    && active_mute
                    && !self.post_mixer_tapped[track_idx]
                    && is_master_out
                {
                    let eff_gl = gain_l * cur_mute;
                    let eff_gr = gain_r * cur_mute;
                    let m_l = &mut self.master_left[..frames];
                    let m_r = &mut self.master_right[..frames];
                    if !has_active_sends {
                        for i in 0..frames {
                            let l = t_l[i] * eff_gl;
                            let r = t_r[i] * eff_gr;
                            m_l[i] += l;
                            m_r[i] += r;
                            peak_l = peak_l.max(l.abs());
                            peak_r = peak_r.max(r.abs());
                        }
                    } else {
                        for i in 0..frames {
                            let l = t_l[i] * eff_gl;
                            let r = t_r[i] * eff_gr;
                            t_l[i] = l;
                            t_r[i] = r;
                            m_l[i] += l;
                            m_r[i] += r;
                            peak_l = peak_l.max(l.abs());
                            peak_r = peak_r.max(r.abs());
                        }
                        let send_count = self.tracks[track_idx].state.sends.len().min(MAX_RETURNS);
                        for send_idx in 0..send_count {
                            let amt = self.tracks[track_idx].eff_send(send_idx);
                            if amt <= 0.0 {
                                continue;
                            }
                            if let Some(ret_idx) = self.send_return_idx[track_idx][send_idx] {
                                let ret_idx = ret_idx as usize;
                                if !self.return_has_audio[ret_idx] {
                                    self.return_left[ret_idx][..frames].fill(0.0);
                                    self.return_right[ret_idx][..frames].fill(0.0);
                                    self.return_has_audio[ret_idx] = true;
                                }
                                let r_l = &mut self.return_left[ret_idx][..frames];
                                let r_r = &mut self.return_right[ret_idx][..frames];
                                for i in 0..frames {
                                    r_l[i] += t_l[i] * amt;
                                    r_r[i] += t_r[i] * amt;
                                }
                            }
                        }
                    }
                } else {
                    let out_l = self.track_out_left.slice_mut(track_idx, frames);
                    let out_r = self.track_out_right.slice_mut(track_idx, frames);
                    for i in 0..frames {
                        cur_mute = step_ramp(cur_mute, target_mute, ramp_step);
                        cur_route = step_ramp(cur_route, target_route, ramp_step);
                        gain_l += step_l;
                        gain_r += step_r;
                        let base_l = t_l[i] * gain_l;
                        let base_r = t_r[i] * gain_r;
                        let routed_l = base_l * cur_route;
                        let routed_r = base_r * cur_route;
                        let main_l = base_l * cur_mute;
                        let main_r = base_r * cur_mute;
                        out_l[i] = routed_l;
                        out_r[i] = routed_r;
                        t_l[i] = main_l;
                        t_r[i] = main_r;
                        peak_l = peak_l.max(routed_l.abs());
                        peak_r = peak_r.max(routed_r.abs());
                    }
                    self.tracks[track_idx].mute_gain = cur_mute;
                    self.tracks[track_idx].route_gain = cur_route;

                    // Route main audio output according to `AudioOutputDest`.
                    match self.tracks[track_idx].state.routing.audio_out {
                        AudioOutputDest::Master => {
                            if active_mute {
                                for i in 0..frames {
                                    self.master_left[i] += t_l[i];
                                    self.master_right[i] += t_r[i];
                                }
                            }
                        }
                        AudioOutputDest::SendsOnly => {
                            // Intentionally bypasses Master; sends below still receive signal.
                        }
                        AudioOutputDest::ExtOut => {
                            if active_mute {
                                add_to_hw_out(
                                    out_interleaved,
                                    channels,
                                    self.tracks[track_idx].state.routing.audio_out_channel,
                                    t_l,
                                    t_r,
                                    frames,
                                );
                            }
                        }
                        AudioOutputDest::Track(_) => {
                            if active_route {
                                if let Some(dest_idx) = resolved.audio_out_track_idx {
                                    let d_l = self.track_in_bus_left.slice_mut(dest_idx, frames);
                                    let d_r = self.track_in_bus_right.slice_mut(dest_idx, frames);
                                    let s_l = self.track_out_left.slice(track_idx, frames);
                                    let s_r = self.track_out_right.slice(track_idx, frames);
                                    for i in 0..frames {
                                        d_l[i] += s_l[i];
                                        d_r[i] += s_r[i];
                                    }
                                }
                            }
                        }
                    }

                    // Post-fader sends to Return buses (smoothed with `mute_gain`).
                    if has_active_sends {
                        let send_count = self.tracks[track_idx].state.sends.len().min(MAX_RETURNS);
                        for send_idx in 0..send_count {
                            let amt = self.tracks[track_idx].eff_send(send_idx);
                            if amt <= 0.0 {
                                continue;
                            }
                            if let Some(ret_idx) = self.send_return_idx[track_idx][send_idx] {
                                let ret_idx = ret_idx as usize;
                                if !self.return_has_audio[ret_idx] {
                                    self.return_left[ret_idx][..frames].fill(0.0);
                                    self.return_right[ret_idx][..frames].fill(0.0);
                                    self.return_has_audio[ret_idx] = true;
                                }
                                let r_l = &mut self.return_left[ret_idx][..frames];
                                let r_r = &mut self.return_right[ret_idx][..frames];
                                for i in 0..frames {
                                    r_l[i] += t_l[i] * amt;
                                    r_r[i] += t_r[i] * amt;
                                }
                            }
                        }
                    }
                }
            } else if self.post_mixer_tapped[track_idx] {
                self.track_out_left.slice_mut(track_idx, frames).fill(0.0);
                self.track_out_right.slice_mut(track_idx, frames).fill(0.0);
            }

            let meter = if active_mute || active_route {
                self.tracks[track_idx].update_meter(peak_l, peak_r, meter_decay)
            } else {
                self.tracks[track_idx].reset_meter();
                MeterLevel::default()
            };
            if meter_buf.track_meters.len() < meter_buf.track_meters.capacity() {
                meter_buf
                    .track_meters
                    .push((self.tracks[track_idx].state.id, meter));
            }
        }

        // 2. Process Return tracks (with click-free 5ms mute/solo ramp & idle culling).
        for ret_idx in 0..active_returns {
            let ret = &mut self.returns[ret_idx];
            let audible = !ret.eff_muted() && (!any_return_soloed || ret.state.soloed);
            let target_mute = if audible { 1.0f32 } else { 0.0f32 };
            let ret_devices = ret.devices.has_active();
            let has_ret_audio = self.return_has_audio[ret_idx];

            if !has_ret_audio && !ret_devices {
                ret.mute_gain = advance_ramp(ret.mute_gain, target_mute, ramp_step, frames);
                ret.sync_gain_targets();
                let meter = if audible || ret.mute_gain > 0.0 {
                    ret.update_meter(0.0, 0.0, meter_decay)
                } else {
                    ret.reset_meter();
                    MeterLevel::default()
                };
                if meter_buf.return_meters.len() < meter_buf.return_meters.capacity() {
                    meter_buf.return_meters.push((ret.state.id, meter));
                }
                continue;
            }

            let r_l = &mut self.return_left[ret_idx][..frames];
            let r_r = &mut self.return_right[ret_idx][..frames];
            if !has_ret_audio {
                r_l.fill(0.0);
                r_r.fill(0.0);
            }

            if ret_devices {
                self.midi_buf.clear();
                ret.devices.process_in_place(
                    r_l,
                    r_r,
                    &mut self.midi_buf,
                    &mut self.midi_out_buf,
                    &context,
                    false,
                );
            }

            let mut peak_l = 0.0f32;
            let mut peak_r = 0.0f32;
            let mut cur_mute = ret.mute_gain;

            if audible || cur_mute > 0.0 {
                let (mut gain_l, mut gain_r, step_l, step_r) = ret.gain_ramp(frames);
                let settled = step_l == 0.0 && step_r == 0.0 && cur_mute == target_mute;
                if settled && matches!(ret.state.routing.audio_out, AudioOutputDest::Master) {
                    let eff_gl = gain_l * cur_mute;
                    let eff_gr = gain_r * cur_mute;
                    let m_l = &mut self.master_left[..frames];
                    let m_r = &mut self.master_right[..frames];
                    for i in 0..frames {
                        let l = r_l[i] * eff_gl;
                        let r = r_r[i] * eff_gr;
                        m_l[i] += l;
                        m_r[i] += r;
                        peak_l = peak_l.max(l.abs());
                        peak_r = peak_r.max(r.abs());
                    }
                } else {
                    for i in 0..frames {
                        cur_mute = step_ramp(cur_mute, target_mute, ramp_step);
                        gain_l += step_l;
                        gain_r += step_r;
                        let l = r_l[i] * gain_l * cur_mute;
                        let r = r_r[i] * gain_r * cur_mute;
                        r_l[i] = l;
                        r_r[i] = r;
                        peak_l = peak_l.max(l.abs());
                        peak_r = peak_r.max(r.abs());
                    }
                    ret.mute_gain = cur_mute;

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
            }

            let meter = if audible || cur_mute > 0.0 {
                ret.update_meter(peak_l, peak_r, meter_decay)
            } else {
                ret.reset_meter();
                MeterLevel::default()
            };
            if meter_buf.return_meters.len() < meter_buf.return_meters.capacity() {
                meter_buf.return_meters.push((ret.state.id, meter));
            }
        }

        // 3. Process Master track (with click-free 5ms mute ramp).
        let m_l = &mut self.master_left[..frames];
        let m_r = &mut self.master_right[..frames];

        if self.master.devices.has_active() {
            self.midi_buf.clear();
            self.master.devices.process_in_place(
                m_l,
                m_r,
                &mut self.midi_buf,
                &mut self.midi_out_buf,
                &context,
                false,
            );
        }

        let mut master_peak_l = 0.0f32;
        let mut master_peak_r = 0.0f32;
        let master_audible = !self.master.eff_muted();
        let target_master = if master_audible { 1.0f32 } else { 0.0f32 };
        let mut cur_master = self.master.mute_gain;

        if master_audible || cur_master > 0.0 {
            let (mut gain_l, mut gain_r, step_l, step_r) = self.master.gain_ramp(frames);
            if step_l == 0.0 && step_r == 0.0 && cur_master == target_master {
                let eff_gl = gain_l * cur_master;
                let eff_gr = gain_r * cur_master;
                if (eff_gl - 1.0).abs() > f32::EPSILON || (eff_gr - 1.0).abs() > f32::EPSILON {
                    for i in 0..frames {
                        let l = m_l[i] * eff_gl;
                        let r = m_r[i] * eff_gr;
                        m_l[i] = l;
                        m_r[i] = r;
                        master_peak_l = master_peak_l.max(l.abs());
                        master_peak_r = master_peak_r.max(r.abs());
                    }
                } else {
                    for i in 0..frames {
                        master_peak_l = master_peak_l.max(m_l[i].abs());
                        master_peak_r = master_peak_r.max(m_r[i].abs());
                    }
                }
            } else {
                for i in 0..frames {
                    cur_master = step_ramp(cur_master, target_master, ramp_step);
                    gain_l += step_l;
                    gain_r += step_r;
                    let l = m_l[i] * gain_l * cur_master;
                    let r = m_r[i] * gain_r * cur_master;
                    m_l[i] = l;
                    m_r[i] = r;
                    master_peak_l = master_peak_l.max(l.abs());
                    master_peak_r = master_peak_r.max(r.abs());
                }
                self.master.mute_gain = cur_master;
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

        // Metronome: straight to the output, so the master fader, effects and meters ignore it.
        let config = self.metronome.config;
        let counting_in = self.count_in_left > 0;
        let ticking = config.enabled
            && (counting_in
                || (is_playing && (self.is_recording || !config.only_while_recording)));
        if ticking || self.metronome.is_sounding() {
            let start = ticking.then(|| block_start as i64 - self.count_in_left as i64);
            let click = &mut self.track_left[..frames];
            self.metronome.render(click, start, sr, bpm);
            add_to_hw_out(
                out_interleaved,
                channels,
                self.master.state.routing.audio_out_channel,
                click,
                click,
                frames,
            );
        }

        // Sample preview, bypassing the mixer like the metronome.
        if self.preview.is_active() {
            let left = &mut self.track_left[..frames];
            let right = &mut self.track_right[..frames];
            self.preview
                .render(left, right, self.sample_rate, &mut self.drop_tx);
            add_to_hw_out(
                out_interleaved,
                channels,
                self.master.state.routing.audio_out_channel,
                left,
                right,
                frames,
            );
        }

        // Final output safety clamp across all hardware output channels.
        for s in out_interleaved.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }

        meter_buf.master_meter = if master_audible || cur_master > 0.0 {
            self.master
                .update_meter(master_peak_l, master_peak_r, meter_decay)
        } else {
            self.master.reset_meter();
            MeterLevel::default()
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
    buf_zeroed: &mut bool,
    block_start: u64,
    block_end: u64,
    engine_sr: u32,
    bpm: f64,
) -> bool {
    let sr_f64 = engine_sr as f64;
    let mut wrote_any = false;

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
        if start_frame >= end_frame {
            continue;
        }

        let gain = audio.effective_gain();
        if gain <= 1e-6 {
            continue;
        }
        let unity_gain = (gain - 1.0).abs() < 1e-6;

        let offset_secs = audio.playback_offset_secs(bpm);
        let offset_engine_f64 = offset_secs * sr_f64;
        let offset_engine_round = offset_engine_f64.round();
        let exact_one_to_one = buf.sample_rate == engine_sr
            && (offset_engine_f64 - offset_engine_round).abs() < 1e-6;

        if exact_one_to_one {
            // Span-split 1:1 copy path (zero `%` modulo per sample, vectorizes across slices).
            let offset_samples = offset_engine_round as i64;
            let mut f = start_frame;
            while f < end_frame {
                let rel = block_start + f as u64 - clip_start;
                let (rel_loop, max_loop_span) = if looped {
                    let r = (rel % loop_len_samples) as usize;
                    (r, (loop_len_samples as usize).saturating_sub(r))
                } else {
                    (rel as usize, usize::MAX)
                };
                let remaining = end_frame - f;
                let src_i64 = offset_samples + rel_loop as i64;
                if src_i64 < 0 {
                    let lead_silence = (-src_i64) as usize;
                    let skip = remaining.min(max_loop_span).min(lead_silence);
                    if skip == 0 {
                        break;
                    }
                    f += skip;
                    continue;
                }
                let src_idx = src_i64 as usize;
                if src_idx >= buf_frames {
                    if looped && max_loop_span > 0 {
                        f += remaining.min(max_loop_span);
                        continue;
                    }
                    break;
                }
                let avail_buf = buf_frames - src_idx;
                let span = remaining.min(max_loop_span).min(avail_buf);
                if span == 0 {
                    break;
                }
                if !*buf_zeroed {
                    out_l.fill(0.0);
                    out_r.fill(0.0);
                    *buf_zeroed = true;
                }
                wrote_any = true;
                let src_l = &buf.left[src_idx..src_idx + span];
                let src_r = &buf.right[src_idx..src_idx + span];
                if unity_gain {
                    for (d, &s) in out_l[f..f + span].iter_mut().zip(src_l) {
                        *d += s;
                    }
                    for (d, &s) in out_r[f..f + span].iter_mut().zip(src_r) {
                        *d += s;
                    }
                } else {
                    for (d, &s) in out_l[f..f + span].iter_mut().zip(src_l) {
                        *d += s * gain;
                    }
                    for (d, &s) in out_r[f..f + span].iter_mut().zip(src_r) {
                        *d += s * gain;
                    }
                }
                f += span;
            }
        } else {
            // Span-split linear interpolation (sample-rate mismatch or sub-sample offset),
            // also zero `%` per sample across each contiguous loop span.
            let buf_sr = buf.sample_rate as f64;
            let ratio = buf_sr / sr_f64;
            let offset_src = offset_secs * buf_sr;
            let last_idx = buf_frames - 1;
            let buf_l = &buf.left;
            let buf_r = &buf.right;

            let mut f = start_frame;
            while f < end_frame {
                let rel = block_start + f as u64 - clip_start;
                let (rel_loop, max_loop_span) = if looped {
                    let r = rel % loop_len_samples;
                    (r, (loop_len_samples - r) as usize)
                } else {
                    (rel, usize::MAX)
                };
                let remaining = end_frame - f;
                let span = remaining.min(max_loop_span);
                if span == 0 {
                    break;
                }
                let mut src_pos = offset_src + (rel_loop as f64) * ratio;
                if src_pos < 0.0 {
                    let lead_frames = ((-src_pos) / ratio).ceil().max(1.0) as usize;
                    let skip = span.min(lead_frames);
                    f += skip;
                    continue;
                }
                if (src_pos as usize) >= buf_frames {
                    if looped {
                        f += span;
                        continue;
                    }
                    break;
                }
                if !*buf_zeroed {
                    out_l.fill(0.0);
                    out_r.fill(0.0);
                    *buf_zeroed = true;
                }
                wrote_any = true;
                for dst_idx in f..f + span {
                    let idx0 = src_pos as usize;
                    if idx0 >= buf_frames {
                        break;
                    }
                    let frac = (src_pos - idx0 as f64) as f32;
                    let idx1 = (idx0 + 1).min(last_idx);
                    out_l[dst_idx] += (buf_l[idx0] + (buf_l[idx1] - buf_l[idx0]) * frac) * gain;
                    out_r[dst_idx] += (buf_r[idx0] + (buf_r[idx1] - buf_r[idx0]) * frac) * gain;
                    src_pos += ratio;
                }
                f += span;
            }
        }
    }

    wrote_any
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[inline]
fn note_triggers_with_probability(
    rng_generation: u64,
    clip_id: u64,
    iter: u64,
    note_start_beat: f64,
    pitch: u8,
    probability: f32,
) -> bool {
    if probability >= 1.0 {
        return true;
    }
    if probability <= 0.0 {
        return false;
    }
    let mut h = splitmix64(rng_generation ^ clip_id.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    h = splitmix64(h ^ iter.wrapping_mul(0x517C_C1B7_2722_0A95));
    h = splitmix64(h ^ note_start_beat.to_bits() ^ ((pitch as u64) << 56));
    let u = ((h >> 40) as f32) * (1.0 / 16_777_216.0);
    u < probability
}

fn collect_midi_events(
    track: &mut TrackNode,
    midi_buf: &mut Vec<MidiEvent>,
    block_start: u64,
    block_end: u64,
    sr_f64: f64,
    bpm: f64,
    rng_generation: u64,
) {
    let mut active_notes = track.active_notes;

    let block_start_beat = samples_to_beats(block_start, sr_f64, bpm);
    let block_end_beat = samples_to_beats(block_end, sr_f64, bpm);

    for clip in &track.state.clips {
        let ClipKind::Midi(midi_clip) = &clip.kind else {
            continue;
        };
        if midi_clip.notes.is_empty() {
            continue;
        }
        let clip_start = beats_to_samples(clip.start_beat, sr_f64, bpm);
        let clip_end = clip_start.saturating_add(beats_to_samples(clip.length_beats, sr_f64, bpm));
        if clip_end <= block_start || clip_start >= block_end {
            continue;
        }

        let stats = midi_clip.notes.stats();
        let sorted = &stats.sorted;
        let max_dur = stats.max_duration_beats.max(0.0);

        let clip_end_beat = clip.start_beat + clip.length_beats;
        let loop_len = clip.loop_length_beats.max(0.0625);
        let region_start = midi_clip.offset_beats.max(0.0);
        let region_end = region_start + loop_len;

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

            let rel_lo =
                (region_start + block_start_beat - iter_start_beat - max_dur - 1e-6).max(region_start);
            let rel_hi = (region_start + block_end_beat - iter_start_beat + 1e-6).min(region_end);
            let start_idx = sorted.partition_point(|n| n.start_beat < rel_lo);

            for note in &sorted[start_idx..] {
                if note.start_beat >= region_end || note.start_beat > rel_hi {
                    break;
                }
                let note_start_beat = iter_start_beat + (note.start_beat - region_start);
                if note_start_beat >= iter_end_beat {
                    continue;
                }
                let note_end_beat = (note_start_beat + note.duration_beats).min(iter_end_beat);
                let on_sample = beats_to_samples(note_start_beat, sr_f64, bpm);
                let off_sample = beats_to_samples(note_end_beat, sr_f64, bpm);

                let on_in_block = on_sample >= block_start && on_sample < block_end;
                let off_in_block = off_sample >= block_start && off_sample < block_end;
                if (on_in_block || off_in_block)
                    && !note_triggers_with_probability(
                        rng_generation,
                        clip.id.0,
                        iter,
                        note.start_beat,
                        note.pitch,
                        note.probability,
                    )
                {
                    continue;
                }

                if on_in_block {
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

                if off_in_block {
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
        #[inline]
        fn midi_sort_key(e: &MidiEvent) -> (u32, u8) {
            let order = match e.kind {
                MidiEventKind::NoteOff { .. } => 0u8,
                MidiEventKind::ControlChange { .. } => 1u8,
                MidiEventKind::NoteOn { .. } => 2u8,
            };
            (e.sample_offset, order)
        }
        if !midi_buf.is_sorted_by_key(midi_sort_key) {
            // Order NoteOff before NoteOn when both occur on the exact same sample (clean loop retrigger).
            midi_buf.sort_unstable_by_key(midi_sort_key);
        }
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
    use daw_core::{AudioProcessor, MidiBuffer, MidiEvent, MidiEventKind, ProcessContext};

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
            _midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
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
            _midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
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

    fn dc_audio_clip(level: f32, frames: usize, sr: u32) -> Clip {
        Clip {
            id: ClipId(900),
            name: "DC".into(),
            start_beat: 0.0,
            length_beats: 64.0,
            loop_length_beats: 64.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip::new(
                Arc::new(AudioBuffer::from_stereo(
                    sr,
                    vec![level; frames],
                    vec![level; frames],
                )),
                "dc.wav".into(),
                None,
            )),
        }
    }

    fn mixer_lane(param: MixerParam, points: &[(f64, f32)]) -> AutomationLane {
        let mut lane = AutomationLane::new(
            AutomationTarget::Mixer(param),
            "lane",
            param.value_kind(),
            0.5,
        );
        for &(beat, value) in points {
            lane.insert_point(beat, value);
        }
        lane
    }

    #[test]
    fn volume_automation_overrides_fader_while_playing_and_ramps_smoothly() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        // Normalized 1/1.5 == unity gain at beat 0, ramping to silence at beat 1.
        let lane = mixer_lane(
            MixerParam::Volume,
            &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME), (1.0, 0.0)],
        );
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![TrackRuntimeState {
                    clips: vec![dc_audio_clip(0.5, sr as usize * 4, sr)],
                    volume: 0.1, // manual fader value, overridden by automation
                    automation: vec![lane],
                    ..simple_track(TrackId(2), TrackKind::Audio)
                }],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);
        assert!((out[2] - 0.5).abs() < 1e-3, "unity at start, got {}", out[2]);

        // Half a beat later (120 BPM -> 12000 samples) the gain is ~0.5 of unity.
        cmd_tx.push(EngineCommand::SeekSamples(12_000)).unwrap();
        let mut prev = f32::MAX;
        for _ in 0..4 {
            graph.process_block(&mut out, 2);
            // Gain only falls (smooth ramp, no jumps above the previous block's level).
            let last = out[out.len() - 2];
            assert!(last <= prev + 1e-4);
            prev = last;
        }
        assert!((prev - 0.25).abs() < 0.02, "expected ~0.25 mid-ramp, got {prev}");

        // Stopping releases the override: the manual 0.1 fader applies again.
        cmd_tx.push(EngineCommand::Stop).unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(2),
                device_id: DeviceId(77),
                processor: Box::new(GainDevice { gain: 1.0 }),
            })
            .unwrap();
        graph.process_block(&mut out, 2);
        assert!(graph.tracks[0].auto_volume.is_none());
        assert!((graph.tracks[0].eff_volume() - 0.1).abs() < 1e-6);
    }

    #[test]
    fn mute_automation_mutes_and_live_updates_swap_lanes() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, mut drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![TrackRuntimeState {
                    clips: vec![dc_audio_clip(0.5, sr as usize * 4, sr)],
                    automation: vec![mixer_lane(MixerParam::Mute, &[(0.0, 1.0)])],
                    ..simple_track(TrackId(2), TrackKind::Audio)
                }],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();
        let mut out = vec![0.0f32; 128 * 2];
        for _ in 0..4 {
            graph.process_block(&mut out, 2);
        }
        assert!(out.iter().all(|s| s.abs() < 1e-6), "mute on must silence the track");

        cmd_tx
            .push(EngineCommand::SetTrackAutomation {
                track_id: TrackId(2),
                lanes: vec![mixer_lane(MixerParam::Mute, &[(0.0, 0.0)])],
            })
            .unwrap();
        for _ in 0..4 {
            graph.process_block(&mut out, 2);
        }
        assert!((out[out.len() - 2] - 0.5).abs() < 1e-3);
        assert!(drop_rx.pop().is_ok(), "old lanes are retired to the UI thread");
    }

    #[test]
    fn device_parameter_automation_reaches_processor_only_on_change() {
        use std::sync::atomic::AtomicUsize;

        struct ParamProbe {
            calls: Arc<AtomicUsize>,
            last: Arc<AtomicU32>,
        }
        impl AudioProcessor for ParamProbe {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _: &mut [f32],
                _: &mut [f32],
                _: &[MidiEvent],
                _: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {}
            fn set_parameter(&mut self, param_id: u32, normalized: f64) {
                assert_eq!(param_id, 7);
                self.calls.fetch_add(1, Ordering::Relaxed);
                self.last.store((normalized as f32).to_bits(), Ordering::Relaxed);
            }
        }

        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let mut lane = AutomationLane::new(
            AutomationTarget::Device {
                device_id: DeviceId(40),
                param_id: 7,
            },
            "Cutoff",
            daw_core::AutomationValueKind::Continuous,
            0.0,
        );
        lane.insert_point(0.0, 0.75);
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![TrackRuntimeState {
                    automation: vec![lane],
                    ..simple_track(TrackId(2), TrackKind::Audio)
                }],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let last = Arc::new(AtomicU32::new(0));
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(2),
                device_id: DeviceId(40),
                processor: Box::new(ParamProbe {
                    calls: Arc::clone(&calls),
                    last: Arc::clone(&last),
                }),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();
        let mut out = vec![0.0f32; 128 * 2];
        for _ in 0..5 {
            graph.process_block(&mut out, 2);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1, "constant value is sent once");
        assert_eq!(f32::from_bits(last.load(Ordering::Relaxed)), 0.75);
    }

    #[test]
    fn devices_are_told_the_time_signature_and_the_loop() {
        struct ContextProbe(Arc<parking_lot::Mutex<ProcessContext>>);
        impl AudioProcessor for ContextProbe {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _: &mut [f32],
                _: &mut [f32],
                _: &[MidiEvent],
                _: &mut MidiBuffer,
                context: &ProcessContext,
            ) {
                *self.0.lock() = *context;
            }
        }

        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(48_000, 128);
        let seen = Arc::new(parking_lot::Mutex::new(ProcessContext::default()));
        for command in [
            EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![simple_track(TrackId(2), TrackKind::Audio)],
                returns: Vec::new(),
                master: simple_master(),
            })),
            EngineCommand::InsertDevice {
                track_id: TrackId(2),
                device_id: DeviceId(40),
                processor: Box::new(ContextProbe(Arc::clone(&seen))),
            },
            EngineCommand::SetBpm(120.0),
            EngineCommand::SetBeatsPerBar(3),
            EngineCommand::SetLoop {
                enabled: true,
                start_beat: 3.0,
                end_beat: 9.0,
            },
            EngineCommand::SeekSamples(96_000),
            EngineCommand::Play,
        ] {
            assert!(cmd_tx.push(command).is_ok());
        }
        graph.process_block(&mut [0.0; 256], 2);

        let context = *seen.lock();
        assert!(context.is_playing);
        assert_eq!(context.position_beats(), 4.0);
        assert_eq!(context.bar(), (1, 3.0));
        assert_eq!(context.loop_beats, Some((3.0, 9.0)));
    }

    #[test]
    fn devices_move_within_their_chain() {
        let mut chain = DeviceChain::new();
        for id in 1..=4 {
            chain.insert(DeviceNode {
                id: DeviceId(id),
                bypassed: false,
                processor: Box::new(GainDevice { gain: 1.0 }),
            });
        }
        let ids = |chain: &DeviceChain| -> Vec<u64> {
            chain.slots.iter().flatten().map(|d| d.id.0).collect()
        };
        chain.move_to(DeviceId(4), 1);
        assert_eq!(ids(&chain), [1, 4, 2, 3]);
        chain.move_to(DeviceId(1), 2);
        assert_eq!(ids(&chain), [4, 2, 1, 3]);
        chain.move_to(DeviceId(4), 99);
        assert_eq!(ids(&chain), [2, 1, 3, 4]);
        chain.move_to(DeviceId(9), 0);
        assert_eq!(ids(&chain), [2, 1, 3, 4]);
    }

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
            routing: RtTrackRouting::default_for(TrackKind::Master),
            audio_in_slot: None,
            midi_in_port: None,
            midi_out_port: None,
            clips: Vec::new(),
            sends: Vec::new(),
            automation: Vec::new(),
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
            routing: RtTrackRouting::default_for(kind),
            audio_in_slot: None,
            midi_in_port: None,
            midi_out_port: None,
            clips: Vec::new(),
            sends: Vec::new(),
            automation: Vec::new(),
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
            kind: ClipKind::Audio(AudioClip::new(audio_buf, "dc.wav".into(), None)),
        };

        let midi_clip = Clip {
            id: ClipId(2),
            name: "Midi".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[1],
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                pitch: 69, // A4 = 440Hz
                velocity: 127,
                start_beat: 0.0,
                duration_beats: 2.0,
                probability: 1.0,
            }])),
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
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: tracks.clone(),
                returns: returns.clone(),
                master: simple_master(),
            })))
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

        // Solo audio track -> MIDI track ramps out click-free over 5ms (240 samples),
        // leaving Audio + Return (= 0.50) by the end of the 256-frame block.
        cmd_tx
            .push(EngineCommand::SetSolo {
                track_id: audio_track_id,
                soloed: true,
            })
            .unwrap();
        graph.process_block(&mut out, 2);
        let settled = out[255 * 2];
        assert!(
            (settled - 0.5).abs() < 1e-4,
            "expected 0.25 + 0.25 = 0.5 after 5ms ramp, got {settled}"
        );

        // Re-sync tracks: loaded devices must be preserved and old TrackRuntimeStates retired!
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks,
                returns,
                master: simple_master(),
            })))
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
            kind: ClipKind::Audio(AudioClip::new(buf, "ramp.wav".into(), None)),
        };

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![TrackRuntimeState {
                    clips: vec![clip],
                    ..simple_track(TrackId(2), TrackKind::Audio)
                }],
                returns: Vec::new(),
                master: simple_master(),
            })))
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
            kind: ClipKind::Audio(AudioClip::new(audio_buf, "loop.wav".into(), None)),
        };

        let midi_clip = Clip {
            id: ClipId(2),
            name: "LoopMidi".into(),
            start_beat: 0.0,
            length_beats: 0.5,
            loop_length_beats: 0.25,
            color: TrackColor::PALETTE[1],
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                pitch: 69,
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 0.125,
                probability: 1.0,
            }])),
        };

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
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
            })))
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
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![simple_track(TrackId(2), TrackKind::Midi)],
                returns: Vec::new(),
                master: simple_master(),
            })))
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
            kind: ClipKind::Audio(AudioClip::new(audio_buf, "dc.wav".into(), None)),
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
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![t],
                returns: vec![simple_track(ret_id, TrackKind::Return)],
                master: simple_master(),
            })))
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
        graph.set_audio_input(ext_rx, 2, 48_000);

        let mut t = simple_track(TrackId(10), TrackKind::Audio);
        t.routing.audio_in = RtAudioInputSource::ExtIn;
        t.routing.audio_in_channel = AudioChannel::Stereo(1);
        t.routing.monitor = MonitorMode::Auto;
        t.armed = false;

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![t],
                returns: Vec::new(),
                master: simple_master(),
            })))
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
        t.routing.midi_in = RtMidiInputSource::AllIns;
        t.routing.midi_in_channel = daw_core::MidiChannelFilter::Channel(2); // 0-based ch 1
        t.routing.midi_out = RtMidiOutputDest::Device;
        t.routing.midi_out_channel = 5; // 0-based ch 4
        t.midi_out_port = Some(0);

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![t],
                returns: Vec::new(),
                master: simple_master(),
            })))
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

    #[test]
    fn recording_captures_audio_and_midi_even_with_monitor_off_and_resamples_input() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, transport) = make_graph(sr, 128);
        let (mut ext_tx, ext_rx) = rtrb::RingBuffer::new(2048);
        // Simulate a 24 kHz mono microphone feeding a 48 kHz engine!
        graph.set_audio_input(ext_rx, 1, 24_000);

        let (mut midi_in_tx, midi_in_rx) = rtrb::RingBuffer::new(64);
        let (midi_out_tx, _midi_out_rx) = rtrb::RingBuffer::new(64);
        graph.set_midi_io(midi_in_rx, midi_out_tx);

        let (rec_audio_tx, mut rec_audio_rx) = rtrb::RingBuffer::new(64);
        let (rec_midi_tx, mut rec_midi_rx) = rtrb::RingBuffer::new(64);
        graph.set_recording_outputs(rec_audio_tx, rec_midi_tx);

        let mut audio_t = simple_track(TrackId(10), TrackKind::Audio);
        audio_t.armed = true;
        audio_t.routing.monitor = MonitorMode::Off; // Must STILL record even when Monitor is Off!
        audio_t.routing.audio_in = RtAudioInputSource::ExtIn;

        let mut midi_t = simple_track(TrackId(11), TrackKind::Midi);
        midi_t.armed = true;
        midi_t.routing.monitor = MonitorMode::Off;
        midi_t.routing.midi_in = RtMidiInputSource::AllIns;

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![audio_t, midi_t],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::SetRecording(true)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        // Push 128 mono samples of 0.5 at 24 kHz (enough for 128 output frames at 48 kHz).
        for _ in 0..128 {
            ext_tx.push(0.5).unwrap();
        }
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

        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);

        // Output should be silent (MonitorMode::Off), but transport.is_recording is true.
        assert!(transport.snapshot().is_recording);
        assert!(out.iter().all(|&s| s.abs() < 1e-6));

        // Recorded audio chunk should contain the resampled 0.5 mono signal on both L and R.
        let chunk = rec_audio_rx.pop().expect("expected recorded audio chunk");
        assert_eq!(chunk.track_id, TrackId(10));
        assert_eq!(chunk.start_sample, 0);
        assert_eq!(chunk.frames, 128);
        assert!((chunk.left[64] - 0.5).abs() < 1e-4);
        assert!((chunk.right[64] - 0.5).abs() < 1e-4);

        // Recorded MIDI event should be captured with sample_position 0.
        let rec_midi = rec_midi_rx.pop().expect("expected recorded MIDI event");
        assert_eq!(rec_midi.track_id, TrackId(11));
        assert_eq!(rec_midi.sample_position, 0);
        assert_eq!(
            rec_midi.event,
            MidiEventKind::NoteOn {
                channel: 0,
                note: 60,
                velocity: 100
            }
        );

        // Stopping clears is_recording.
        cmd_tx.push(EngineCommand::Stop).unwrap();
        graph.process_block(&mut out, 2);
        assert!(!transport.snapshot().is_recording);
    }

    #[test]
    fn auto_monitor_plays_clips_when_armed_and_mutes_only_when_recording() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let (mut ext_tx, ext_rx) = rtrb::RingBuffer::new(1024);
        graph.set_audio_input(ext_rx, 2, sr);

        let clip_buf = Arc::new(AudioBuffer::from_stereo(
            sr,
            vec![0.4; 4096],
            vec![0.4; 4096],
        ));
        let mut t = simple_track(TrackId(10), TrackKind::Audio);
        t.armed = true;
        t.routing.monitor = MonitorMode::Auto;
        t.routing.audio_in = RtAudioInputSource::ExtIn;
        t.clips.push(Clip {
            id: ClipId(1),
            name: "Take".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip::new(clip_buf, "take.wav".into(), None)),
        });

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![t],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        // 1. Playing (not recording) while armed in Monitor::Auto -> plays clip (0.4) + monitored input (0.2) = 0.6
        for _ in 0..128 {
            ext_tx.push(0.2).unwrap();
            ext_tx.push(0.2).unwrap();
        }
        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);
        assert!(
            (out[0] - 0.6).abs() < 1e-4,
            "expected clip + monitored input = 0.6, got {}",
            out[0]
        );

        // 2. While actively recording -> mutes existing clip, monitors live input (0.2) only
        cmd_tx.push(EngineCommand::SetRecording(true)).unwrap();
        for _ in 0..128 {
            ext_tx.push(0.2).unwrap();
            ext_tx.push(0.2).unwrap();
        }
        graph.process_block(&mut out, 2);
        assert!(
            (out[0] - 0.2).abs() < 1e-4,
            "expected monitored input only = 0.2 while recording, got {}",
            out[0]
        );

        // 3. Monitor::In (not recording) -> mutes existing clip, monitors live input (0.2) only
        cmd_tx.push(EngineCommand::SetRecording(false)).unwrap();
        cmd_tx
            .push(EngineCommand::SetMonitorMode {
                track_id: TrackId(10),
                monitor: MonitorMode::In,
            })
            .unwrap();
        for _ in 0..128 {
            ext_tx.push(0.2).unwrap();
            ext_tx.push(0.2).unwrap();
        }
        graph.process_block(&mut out, 2);
        assert!(
            (out[0] - 0.2).abs() < 1e-4,
            "expected monitored input only = 0.2 in Monitor::In, got {}",
            out[0]
        );
    }

    #[test]
    fn concurrent_multi_device_audio_recording_keeps_tracks_isolated() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let (mut dev_a_tx, dev_a_rx) = rtrb::RingBuffer::new(1024);
        let (mut dev_b_tx, dev_b_rx) = rtrb::RingBuffer::new(1024);
        graph.set_audio_input_slot(0, Some(dev_a_rx), 2, sr);
        graph.set_audio_input_slot(1, Some(dev_b_rx), 1, sr);

        let (rec_audio_tx, mut rec_audio_rx) = rtrb::RingBuffer::new(64);
        let (rec_midi_tx, _rec_midi_rx) = rtrb::RingBuffer::new(64);
        graph.set_recording_outputs(rec_audio_tx, rec_midi_tx);

        let mut t1 = simple_track(TrackId(10), TrackKind::Audio);
        t1.armed = true;
        t1.routing.audio_in = RtAudioInputSource::Device;
        t1.audio_in_slot = Some(0);

        let mut t2 = simple_track(TrackId(11), TrackKind::Audio);
        t2.armed = true;
        t2.routing.audio_in = RtAudioInputSource::Device;
        t2.audio_in_slot = Some(1);

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![t1, t2],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::SetRecording(true)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        for _ in 0..128 {
            dev_a_tx.push(0.25).unwrap();
            dev_a_tx.push(0.25).unwrap();
            dev_b_tx.push(-0.75).unwrap();
        }

        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);

        let c1 = rec_audio_rx.pop().expect("chunk for track 10");
        let c2 = rec_audio_rx.pop().expect("chunk for track 11");
        assert_eq!(c1.track_id, TrackId(10));
        assert!((c1.left[0] - 0.25).abs() < 1e-5);
        assert_eq!(c2.track_id, TrackId(11));
        assert!((c2.left[0] + 0.75).abs() < 1e-5);
        assert!((c2.right[0] + 0.75).abs() < 1e-5);
    }

    #[test]
    fn audio_from_track_works_regardless_of_track_order_and_when_soloed() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, mut meter_rx, _transport) = make_graph(sr, 128);
        let (rec_audio_tx, mut rec_audio_rx) = rtrb::RingBuffer::new(64);
        let (rec_midi_tx, _rec_midi_rx) = rtrb::RingBuffer::new(64);
        graph.set_recording_outputs(rec_audio_tx, rec_midi_tx);

        // Track 1 (index 0, ABOVE Track 2!) is an Audio track tapping `Audio From = Track 2`,
        // soloed and armed with Monitor::In.
        let mut dst_audio = simple_track(TrackId(10), TrackKind::Audio);
        dst_audio.soloed = true;
        dst_audio.armed = true;
        dst_audio.routing.monitor = MonitorMode::In;
        dst_audio.routing.audio_in = RtAudioInputSource::Track(TrackId(20));

        // Track 2 (index 1, BELOW Track 1!) is a MIDI synth track (NOT soloed).
        let mut src_midi = simple_track(TrackId(20), TrackKind::Midi);
        src_midi.clips.push(Clip {
            id: ClipId(1),
            name: "Lead".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                pitch: 60,
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 2.0,
                probability: 1.0,
            }])),
        });

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![dst_audio, src_midi],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(20),
                device_id: DeviceId(1),
                processor: Box::new(test_support::TestToneSynth::new()),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::SetRecording(true)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);

        // Master output must contain the synth audio routed through Track 1 on the very first block!
        let peak = out.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(
            peak > 0.1,
            "expected Track 1 (Audio From Track 2) to output audio even when above Track 2 and soloed, got {peak}"
        );

        // Track 1's meter must show the incoming signal.
        let meters = meter_rx.read();
        let dst_peak = meters
            .track_meters
            .iter()
            .find(|(id, _)| *id == TrackId(10))
            .map(|(_, m)| m.left)
            .unwrap_or(0.0);
        assert!(dst_peak > 0.1, "expected Track 1 meter > 0.1, got {dst_peak}");

        // Recorded audio chunk for Track 1 must also contain the synth signal.
        let chunk = rec_audio_rx.pop().expect("expected recorded chunk for Track 1");
        assert_eq!(chunk.track_id, TrackId(10));
        let rec_peak = chunk.left[..chunk.frames as usize]
            .iter()
            .map(|s| s.abs())
            .fold(0.0f32, f32::max);
        assert!(rec_peak > 0.1, "expected recorded audio peak > 0.1, got {rec_peak}");
    }

    #[test]
    fn post_fx_mute_keeps_synth_running_and_ramps_click_free() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 256);

        // MIDI track starts MUTED with a long note starting at beat 0.
        let mut midi_t = simple_track(TrackId(10), TrackKind::Midi);
        midi_t.muted = true;
        midi_t.clips.push(Clip {
            id: ClipId(1),
            name: "Pad".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                pitch: 60,
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 4.0,
                probability: 1.0,
            }])),
        });

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![midi_t],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(10),
                device_id: DeviceId(1),
                processor: Box::new(test_support::TestToneSynth::new()),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        // Block 1: muted -> NoteOn at beat 0 still feeds the synth, output is silent.
        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);
        assert!(out.iter().all(|&s| s.abs() < 1e-6));

        // Block 2: unmute mid-note -> synth is ALREADY sounding and ramps in smoothly over 5ms (240 samples)!
        cmd_tx
            .push(EngineCommand::SetMute {
                track_id: TrackId(10),
                muted: false,
            })
            .unwrap();
        graph.process_block(&mut out, 2);

        // First sample should be near 0 (click-free ramp start), last sample should be full level!
        assert!(
            out[0].abs() < 0.02,
            "expected click-free ramp start near 0, got {}",
            out[0]
        );
        let tail_peak = out[240 * 2..]
            .iter()
            .map(|s| s.abs())
            .fold(0.0f32, f32::max);
        assert!(
            tail_peak > 0.1,
            "expected synth pad already sounding seamlessly after unmute, got {tail_peak}"
        );
    }

    #[test]
    fn transitive_solo_pruning_keeps_upstream_chain_and_prunes_unrelated_pair() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, mut meter_rx, _transport) = make_graph(sr, 256);

        let make_const_clip = |val: f32| Clip {
            id: ClipId(1),
            name: "Tone".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip::new(
                Arc::new(AudioBuffer::from_stereo(
                    sr,
                    vec![val; 4096],
                    vec![val; 4096],
                )),
                "tone.wav".into(),
                None,
            )),
        };

        // Chain A: T1 -> T2 -> T3 (soloed)
        let mut t1 = simple_track(TrackId(1), TrackKind::Audio);
        t1.clips.push(make_const_clip(0.3));
        let mut t2 = simple_track(TrackId(2), TrackKind::Audio);
        t2.routing.audio_in = RtAudioInputSource::Track(TrackId(1));
        t2.routing.monitor = MonitorMode::In;
        let mut t3 = simple_track(TrackId(3), TrackKind::Audio);
        t3.soloed = true;
        t3.routing.audio_in = RtAudioInputSource::Track(TrackId(2));
        t3.routing.monitor = MonitorMode::In;

        // Unrelated Chain B: T4 -> T5 (neither soloed -> must be pruned!)
        let mut t4 = simple_track(TrackId(4), TrackKind::Audio);
        t4.clips.push(make_const_clip(0.5));
        let mut t5 = simple_track(TrackId(5), TrackKind::Audio);
        t5.routing.audio_in = RtAudioInputSource::Track(TrackId(4));
        t5.routing.monitor = MonitorMode::In;

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![t3, t2, t1, t5, t4], // intentionally reversed order!
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        // Process 2 blocks so the 5ms ramp finishes settling for T4/T5 (which started at 1.0 -> 0.0).
        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);
        graph.process_block(&mut out, 2);

        // Master output should have exactly T3's signal (0.3 from T1 -> T2 -> T3).
        assert!(
            (out[0] - 0.3).abs() < 1e-4,
            "expected transitive solo chain output 0.3, got {}",
            out[0]
        );

        // Unrelated T4 and T5 should have 0 meter after ramp finishes.
        let meters = meter_rx.read();
        let t4_peak = meters
            .track_meters
            .iter()
            .find(|(id, _)| *id == TrackId(4))
            .map(|(_, m)| m.left)
            .unwrap_or(-1.0);
        let t5_peak = meters
            .track_meters
            .iter()
            .find(|(id, _)| *id == TrackId(5))
            .map(|(_, m)| m.left)
            .unwrap_or(-1.0);
        assert!(t4_peak < 1e-5, "expected unrelated T4 pruned, got {t4_peak}");
        assert!(t5_peak < 1e-5, "expected unrelated T5 pruned, got {t5_peak}");
    }

    #[test]
    fn audio_from_track_respects_pre_fx_post_fx_and_post_mixer_taps() {
        struct GainFx(f32);
        impl AudioProcessor for GainFx {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                left: &mut [f32],
                right: &mut [f32],
                _midi: &[MidiEvent],
                _midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                for s in left.iter_mut() {
                    *s *= self.0;
                }
                for s in right.iter_mut() {
                    *s *= self.0;
                }
            }
        }

        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 256);

        // Source track: constant 0.2 clip -> 2x GainFx (= 0.4 Post FX) -> volume 0.5 (= 0.2 Post Mixer),
        // AND muted! Pre FX & Post FX must still tap 0.2 and 0.4 respectively, while Post Mixer is 0.0!
        let mut src = simple_track(TrackId(10), TrackKind::Audio);
        src.volume = 0.5;
        src.muted = true;
        src.clips.push(Clip {
            id: ClipId(1),
            name: "Dry".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip::new(
                Arc::new(AudioBuffer::from_stereo(
                    sr,
                    vec![0.2; 4096],
                    vec![0.2; 4096],
                )),
                "dry.wav".into(),
                None,
            )),
        });

        let mut dst_pre = simple_track(TrackId(20), TrackKind::Audio);
        dst_pre.routing.audio_in = RtAudioInputSource::Track(TrackId(10));
        dst_pre.routing.audio_in_tap = TrackTapPoint::PreFx;
        dst_pre.routing.monitor = MonitorMode::In;
        dst_pre.routing.audio_out = AudioOutputDest::SendsOnly; // keep off master

        let mut dst_post_fx = simple_track(TrackId(30), TrackKind::Audio);
        dst_post_fx.routing.audio_in = RtAudioInputSource::Track(TrackId(10));
        dst_post_fx.routing.audio_in_tap = TrackTapPoint::PostFx;
        dst_post_fx.routing.monitor = MonitorMode::In;
        dst_post_fx.routing.audio_out = AudioOutputDest::SendsOnly;

        let mut dst_post_mix = simple_track(TrackId(40), TrackKind::Audio);
        dst_post_mix.routing.audio_in = RtAudioInputSource::Track(TrackId(10));
        dst_post_mix.routing.audio_in_tap = TrackTapPoint::PostMixer;
        dst_post_mix.routing.monitor = MonitorMode::In;
        dst_post_mix.routing.audio_out = AudioOutputDest::SendsOnly;

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![src, dst_pre, dst_post_fx, dst_post_mix],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(10),
                device_id: DeviceId(1),
                processor: Box::new(GainFx(2.0)),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);

        // Pre FX = 0.2, Post FX = 0.4, Post Mixer = 0.0 (source is muted)
        assert!((graph.track_out_left.slice(1, 1)[0] - 0.2).abs() < 1e-4);
        assert!((graph.track_out_left.slice(2, 1)[0] - 0.4).abs() < 1e-4);
        assert!(graph.track_out_left.slice(3, 1)[0].abs() < 1e-5);

        // Unmute source -> Post Mixer ramps up to 0.4 * 0.5 = 0.2
        cmd_tx
            .push(EngineCommand::SetMute {
                track_id: TrackId(10),
                muted: false,
            })
            .unwrap();
        graph.process_block(&mut out, 2);
        assert!((graph.track_out_left.slice(3, 256)[255] - 0.2).abs() < 1e-4);
    }

    #[test]
    fn sync_track_clips_swaps_clips_and_retires_old_vec() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, mut drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let t1 = simple_track(TrackId(1), TrackKind::Audio);
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![t1],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        let mut out = vec![0.0f32; 128 * 2];
        graph.process_block(&mut out, 2);
        while drop_rx.pop().is_ok() {}

        let replacement = vec![Clip {
            id: ClipId(99),
            name: "Replaced".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip::new(
                Arc::new(AudioBuffer::from_stereo(sr, vec![0.4; 256], vec![0.4; 256])),
                "rep.wav".into(),
                None,
            )),
        }];
        cmd_tx
            .push(EngineCommand::SyncTrackClips {
                track_id: TrackId(1),
                clips: replacement,
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();
        graph.process_block(&mut out, 2);

        assert!((out[0] - 0.4).abs() < 1e-5);
        assert!(matches!(drop_rx.pop(), Ok(RetiredResource::Clips(_))));
    }

    #[test]
    fn span_split_looped_audio_mix_matches_one_to_one_and_resampled_across_boundaries() {
        // 1:1 non-zero integer offset + loop boundary split mid-block.
        let sr = 48_000u32; // 120 BPM -> 24000 samples/beat -> loop of 0.01 beats = 240 samples
        let ramp_l: Vec<f32> = (0..1000).map(|i| i as f32 * 0.001).collect();
        let ramp_r: Vec<f32> = (0..1000).map(|i| -(i as f32 * 0.001)).collect();
        let buf_1_to_1 = Arc::new(AudioBuffer::from_stereo(sr, ramp_l, ramp_r));
        let offset_samples = 100usize;
        let offset_secs = offset_samples as f64 / sr as f64;
        let clip = Clip {
            id: ClipId(1),
            name: "Loop".into(),
            start_beat: 0.0,
            length_beats: 0.1,
            loop_length_beats: 0.01, // 240 samples @ 48kHz 120 BPM
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio({
                let mut c = AudioClip::new(Arc::clone(&buf_1_to_1), "loop.wav".into(), None);
                c.offset_secs = offset_secs;
                c
            }),
        };
        let mut out_l = vec![0.0f32; 512];
        let mut out_r = vec![0.0f32; 512];
        let mut zeroed = true;
        assert!(mix_audio_clips(
            &[clip],
            &mut out_l,
            &mut out_r,
            &mut zeroed,
            100,
            612,
            sr,
            120.0,
        ));
        for f in 0..512 {
            let rel = (100 + f) % 240;
            let expected = (offset_samples + rel) as f32 * 0.001;
            assert!(
                (out_l[f] - expected).abs() < 1e-6,
                "1:1 mismatch at frame {f}: got {}, expected {expected}",
                out_l[f]
            );
            assert!((out_r[f] + expected).abs() < 1e-6);
        }

        // Resampled clip (44.1kHz -> 48kHz) wrapping multiple loop boundaries inside one block.
        let clip_resamp = Clip {
            id: ClipId(2),
            name: "Resamp".into(),
            start_beat: 0.0,
            length_beats: 0.1,
            loop_length_beats: 0.01,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio({
                let mut c = AudioClip::new(
                    Arc::new(AudioBuffer::from_stereo(
                        44_100,
                        (0..1000).map(|i| i as f32 * 0.001).collect(),
                        (0..1000).map(|i| i as f32 * 0.001).collect(),
                    )),
                    "resamp.wav".into(),
                    None,
                );
                c.offset_secs = 0.0025;
                c
            }),
        };
        out_l.fill(0.0);
        out_r.fill(0.0);
        zeroed = true;
        assert!(mix_audio_clips(
            &[clip_resamp],
            &mut out_l,
            &mut out_r,
            &mut zeroed,
            100,
            612,
            sr,
            120.0,
        ));
        let ratio = 44_100.0 / 48_000.0;
        let off_src = 0.0025 * 44_100.0;
        for f in 0..512 {
            let rel = ((100 + f) % 240) as f64;
            let pos = off_src + rel * ratio;
            let idx0 = pos as usize;
            let frac = (pos - idx0 as f64) as f32;
            let expected = (idx0 as f32 * 0.001) + 0.001 * frac;
            assert!(
                (out_l[f] - expected).abs() < 1e-5,
                "resamp mismatch at frame {f}: got {}, expected {expected}",
                out_l[f]
            );
        }
    }

    #[test]
    fn binary_search_midi_collection_matches_dense_looped_and_long_notes() {
        let mut notes = Vec::new();
        // Long overlapping note starting at beat 0.25 with duration 6.0 (spans into later loop blocks)
        notes.push(MidiNote {
            pitch: 48,
            velocity: 110,
            start_beat: 0.25,
            duration_beats: 6.0,
            probability: 1.0,
        });
        // Add 500 dense short notes unsorted
        for i in (0..500).rev() {
            notes.push(MidiNote {
                pitch: 60 + (i % 12) as u8,
                velocity: 90,
                start_beat: (i as f64) * 0.015,
                duration_beats: 0.01,
                probability: 1.0,
            });
        }
        let mut track = TrackNode::new(TrackRuntimeState {
            clips: vec![Clip {
                id: ClipId(1),
                name: "Dense".into(),
                start_beat: 0.0,
                length_beats: 32.0,
                loop_length_beats: 8.0,
                color: TrackColor::PALETTE[0],
                kind: ClipKind::Midi(MidiClip::new(notes)),
            }],
            ..simple_track(TrackId(1), TrackKind::Midi)
        });
        let sr = 48_000.0;
        let bpm = 120.0;
        // Block covering beat [6.20..6.30) in iter 0, then [14.20..14.30) in iter 1
        // Note at start_beat=0.25 duration=6.0 ends at 6.25 -> must fire NoteOff!
        let b0 = beats_to_samples(6.20, sr, bpm);
        let b1 = beats_to_samples(6.30, sr, bpm);
        let mut midi_buf = Vec::with_capacity(512);
        collect_midi_events(&mut track, &mut midi_buf, b0, b1, sr, bpm, 1);
        assert!(
            midi_buf.iter().any(|e| matches!(
                e.kind,
                MidiEventKind::NoteOff { note: 48, .. }
            )),
            "expected NoteOff for long overlapping note at beat 6.25"
        );
        assert!(
            midi_buf.iter().any(|e| matches!(
                e.kind,
                MidiEventKind::NoteOn { .. }
            )),
            "expected dense NoteOns in [6.20..6.30)"
        );
    }

    #[test]
    fn meter_decay_and_idle_three_publish_cap() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, mut meter_rx, _transport) = make_graph(sr, 256);

        let mut audio_t = simple_track(TrackId(1), TrackKind::Audio);
        // Impulse only in first 256 samples (beat 0..0.01067), silence afterward.
        audio_t.clips.push(Clip {
            id: ClipId(1),
            name: "Hit".into(),
            start_beat: 0.0,
            length_beats: 0.01, // 240 samples @ 48kHz 120 BPM
            loop_length_beats: 0.01,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(AudioClip::new(
                Arc::new(AudioBuffer::from_stereo(sr, vec![0.8; 256], vec![0.8; 256])),
                "hit.wav".into(),
                None,
            )),
        });
        let midi_silent = simple_track(TrackId(2), TrackKind::Midi);
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![audio_t, midi_silent],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);
        let peak1 = meter_rx.read().track_meters[0].1.left;
        assert!((peak1 - 0.8).abs() < 1e-4);

        // Next block has no clip audio -> meter should smoothly decay (~0.777), NOT drop to 0!
        graph.process_block(&mut out, 2);
        let peak2 = meter_rx.read().track_meters[0].1.left;
        assert!(peak2 > 0.7 && peak2 < 0.8, "expected smoothed meter decay, got {peak2}");

        // Stop playback -> idle fast path publishes zero meters 3 times then stops republishing.
        cmd_tx.push(EngineCommand::Stop).unwrap();
        for _ in 0..5 {
            graph.process_block(&mut out, 2);
        }
        assert_eq!(graph.idle_zero_meter_publishes, 3);
        assert_eq!(meter_rx.read().master_meter.left, 0.0);
    }

    #[test]
    fn return_and_master_automation_modulate_audio_and_reset_on_stop() {
        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let ret_id = TrackId(100);
        let user_id = TrackId(2);

        // Route user track solely via sends (`SendsOnly`) so Master output reflects Return A + Master.
        let mut src = simple_track(user_id, TrackKind::Audio);
        src.volume = 1.0;
        src.routing.audio_out = daw_core::AudioOutputDest::SendsOnly;
        src.clips.push(dc_audio_clip(0.5, sr as usize * 4, sr));
        src.sends.push(daw_core::SendLevel {
            return_id: ret_id,
            amount: 1.0,
        });

        // Return A: volume automates from 1.0 down to 0.0 over beats 0..1; mute automates on at beat >= 2.
        let ret = TrackRuntimeState {
            id: ret_id,
            kind: TrackKind::Return,
            volume: 1.0,
            automation: vec![
                mixer_lane(
                    MixerParam::Volume,
                    &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME), (1.0, 0.0)],
                ),
                mixer_lane(MixerParam::Mute, &[(0.0, 0.0), (2.0, 1.0)]),
            ],
            ..simple_track(ret_id, TrackKind::Return)
        };

        let mut master = simple_master();
        master.automation = vec![
            mixer_lane(
                MixerParam::Volume,
                &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME)],
            ),
            mixer_lane(MixerParam::Pan, &[(0.0, 0.5), (1.5, 1.0)]),
        ];

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![src],
                returns: vec![ret],
                master,
            })))
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 128 * 2];
        // Beat 0: Return vol ~ 1.0, Master vol = 1.0, Master pan = 0.0 -> L ≈ 0.5, R ≈ 0.5
        graph.process_block(&mut out, 2);
        assert!(
            (out[out.len() - 2] - 0.5).abs() < 0.05 && (out[out.len() - 1] - 0.5).abs() < 0.05,
            "expected Return + Master unity at beat 0, got L={} R={}",
            out[out.len() - 2],
            out[out.len() - 1]
        );

        // Beat 0.5 (12000 samples): Return vol ~ 0.5 -> output drops substantially
        cmd_tx.push(EngineCommand::SeekSamples(12_000)).unwrap();
        for _ in 0..4 {
            graph.process_block(&mut out, 2);
        }
        let mid_r = out[out.len() - 1];
        assert!(mid_r > 0.15 && mid_r < 0.35, "expected Return ramp ~0.25, got {mid_r}");

        // Beat 2.0 (48000 samples): Return Mute triggers (mute = 1.0)
        cmd_tx.push(EngineCommand::SeekSamples(48_000)).unwrap();
        for _ in 0..4 {
            graph.process_block(&mut out, 2);
        }
        assert!(
            out[out.len() - 2].abs() < 1e-4 && out[out.len() - 1].abs() < 1e-4,
            "expected Return mute automation to silence output at beat 2, got L={} R={}",
            out[out.len() - 2],
            out[out.len() - 1]
        );

        // Live-update Master automation to Pan=1.0 (full right) while keeping Return vol at 1.0
        cmd_tx
            .push(EngineCommand::SetTrackAutomation {
                track_id: ret_id,
                lanes: vec![mixer_lane(
                    MixerParam::Volume,
                    &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME)],
                )],
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::SetTrackAutomation {
                track_id: Project::MASTER_ID,
                lanes: vec![mixer_lane(MixerParam::Pan, &[(0.0, 1.0)])],
            })
            .unwrap();
        cmd_tx.push(EngineCommand::SeekSamples(0)).unwrap();
        for _ in 0..8 {
            graph.process_block(&mut out, 2);
        }
        assert!(
            out[out.len() - 2].abs() < 0.01 && out[out.len() - 1] > 0.45,
            "expected Master Pan automation full right, got L={} R={}",
            out[out.len() - 2],
            out[out.len() - 1]
        );

        // SyncTracks clears active automation override cleanly on Master as well as Return.
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: Vec::new(),
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        graph.process_block(&mut out, 2);
        assert!(graph.master.auto_volume.is_none());
        assert!(graph.master.auto_pan.is_none());
    }

    #[test]
    fn arrangement_loop_wraps_sample_accurately_mid_block() {
        // 48 kHz, 120 BPM => 24,000 samples/beat.
        // Loop region: [0.01, 0.02] beats => [240, 480] samples (240-sample loop).
        let (mut cmd_tx, cmd_rx) = rtrb::RingBuffer::new(32);
        let (drop_tx, _drop_rx) = rtrb::RingBuffer::new(32);
        let (meter_tx, _meter_rx) = create_meter_triple_buffer();
        let transport = Arc::new(SharedTransport::new(48_000, 120.0));
        let mut graph = AudioGraph::new(48_000, 512, cmd_rx, drop_tx, meter_tx, transport.clone());

        // Audio clip from beat 0.0 to 1.0 whose sample value encodes its timeline sample index % 1000.
        let mut ramp = Vec::with_capacity(48_000);
        for i in 0..48_000 {
            ramp.push(((i % 1000) as f32) * 0.001);
        }
        let buf = Arc::new(AudioBuffer::from_stereo(48_000, ramp.clone(), ramp));
        let track = TrackRuntimeState {
            id: TrackId(10),
            kind: TrackKind::Audio,
            volume: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            armed: false,
            routing: RtTrackRouting::default_for(TrackKind::Audio),
            audio_in_slot: None,
            midi_in_port: None,
            midi_out_port: None,
            clips: vec![Clip {
                id: ClipId(1),
                name: "Ramp".into(),
                start_beat: 0.0,
                length_beats: 1.0,
                loop_length_beats: 1.0,
                color: TrackColor::PALETTE[0],
                kind: ClipKind::Audio(AudioClip::new(buf, "ramp.wav".into(), None)),
            }],
            sends: Vec::new(),
            automation: Vec::new(),
        };
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![track],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx
            .push(EngineCommand::SetLoop {
                enabled: true,
                start_beat: 0.01,
                end_beat: 0.02,
            })
            .unwrap();
        // Start at sample 300 (inside [240, 480]) and process 256 frames:
        // 180 frames [300..480) + wrap to 240 + 76 frames [240..316) => ends at sample 316.
        cmd_tx.push(EngineCommand::SeekSamples(300)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);

        assert_eq!(transport.snapshot().sample_position, 316);
        assert_eq!(transport.snapshot().loop_samples, Some((240, 480)));
        // Frame 179 should be sample 479 (0.479), frame 180 should wrap to sample 240 (0.240).
        assert!(
            (out[179 * 2] - 0.479).abs() < 1e-3,
            "expected pre-wrap sample 0.479, got {}",
            out[179 * 2]
        );
        assert!(
            (out[180 * 2] - 0.240).abs() < 1e-3,
            "expected post-wrap sample 0.240, got {}",
            out[180 * 2]
        );

        // Disabling loop lets playback advance past loop_end without wrapping.
        cmd_tx
            .push(EngineCommand::SetLoop {
                enabled: false,
                start_beat: 0.01,
                end_beat: 0.02,
            })
            .unwrap();
        graph.process_block(&mut out, 2);
        assert_eq!(transport.snapshot().sample_position, 316 + 256);
    }

    /// Render `blocks` stereo blocks of 256 frames and return the left channel.
    fn render_left(graph: &mut AudioGraph, blocks: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; 256 * 2];
        let mut left = Vec::with_capacity(blocks * 256);
        for _ in 0..blocks {
            graph.process_block(&mut out, 2);
            left.extend(out.iter().step_by(2));
        }
        left
    }

    /// First sample of every click in `left`: sound after at least 10 ms of silence.
    fn click_starts(left: &[f32]) -> Vec<usize> {
        let mut starts = Vec::new();
        let mut silent = 480;
        for (i, s) in left.iter().enumerate() {
            if *s == 0.0 {
                silent += 1;
            } else {
                if silent >= 480 {
                    // A click starts with the zero crossing before its first audible sample.
                    starts.push(i - 1);
                }
                silent = 0;
            }
        }
        starts
    }

    fn metronome(only_while_recording: bool) -> EngineCommand {
        EngineCommand::SetMetronome(daw_core::MetronomeConfig {
            enabled: true,
            only_while_recording,
            volume: 0.5,
            ..Default::default()
        })
    }

    #[test]
    fn metronome_clicks_on_beats_past_the_master_fader_and_meters() {
        let (mut graph, mut cmd_tx, _drop_rx, mut meter_rx, _transport) = make_graph(48_000, 256);
        let mut master = simple_master();
        master.volume = 0.0;
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: Vec::new(),
                returns: Vec::new(),
                master,
            })))
            .unwrap();
        cmd_tx.push(metronome(false)).unwrap();
        cmd_tx.push(EngineCommand::SetBeatsPerBar(3)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let left = render_left(&mut graph, 400);
        assert_eq!(click_starts(&left), [0, 24_000, 48_000, 72_000, 96_000]);
        let peak = left.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!((0.4..=0.5).contains(&peak), "peak {peak}");
        assert_eq!(meter_rx.read().master_meter.left, 0.0);

        // The first beat of each 3-beat bar is higher: more zero crossings.
        let crossings = |start: usize| {
            left[start + 1..start + 960]
                .windows(2)
                .filter(|w| w[0].signum() != w[1].signum())
                .count()
        };
        assert!(crossings(0) > crossings(24_000));
        assert_eq!(crossings(0), crossings(72_000));
        assert_eq!(crossings(24_000), crossings(48_000));
    }

    #[test]
    fn metronome_can_be_limited_to_recording() {
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(48_000, 256);
        cmd_tx.push(metronome(true)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();
        assert!(click_starts(&render_left(&mut graph, 100)).is_empty());
        cmd_tx.push(EngineCommand::SetRecording(true)).unwrap();
        assert!(!click_starts(&render_left(&mut graph, 100)).is_empty());
    }

    #[test]
    fn count_in_holds_the_transport_then_plays_sample_accurately() {
        // 130 BPM: a beat is not a whole number of samples (22_153.8).
        let bpm = 130.0;
        for beat in [0.0, 5.0] {
            let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, transport) = make_graph(48_000, 256);
            let mut track = simple_track(TrackId(1), TrackKind::Audio);
            track.clips = vec![dc_audio_clip(0.25, 48_000 * 8, 48_000)];
            cmd_tx
                .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                    tracks: vec![track],
                    returns: Vec::new(),
                    master: simple_master(),
                })))
                .unwrap();
            let start = beats_to_samples(beat, 48_000.0, bpm);
            cmd_tx.push(EngineCommand::SetBpm(bpm)).unwrap();
            cmd_tx.push(metronome(false)).unwrap();
            cmd_tx.push(EngineCommand::SeekSamples(start)).unwrap();
            cmd_tx
                .push(EngineCommand::PlayAfterCountIn { bars: 1 })
                .unwrap();

            let count_in = beats_to_samples(4.0, 48_000.0, bpm) as usize;
            let held = render_left(&mut graph, count_in / 256);
            let snap = transport.snapshot();
            assert!(snap.counting_in && !snap.is_playing);
            assert_eq!(snap.sample_position, start);
            let starts = click_starts(&held);
            assert_eq!(starts.len(), 4, "beat {beat}: {starts:?}");
            assert_eq!(starts[0], 0);
            // Nothing but clicks: the clip is silent between them.
            assert_eq!(held[starts[1] - 1], 0.0);

            render_left(&mut graph, 1);
            let snap = transport.snapshot();
            assert!(snap.is_playing && !snap.counting_in);
            let played = (held.len() + 256).abs_diff(count_in) as i64;
            let moved = (snap.sample_position - start) as i64;
            assert!((played - moved).abs() <= 1, "played {played}, moved {moved}");
        }
    }

    #[test]
    fn count_in_records_nothing_and_can_be_stopped() {
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, transport) = make_graph(48_000, 256);
        let (audio_tx, mut audio_rx) = rtrb::RingBuffer::new(1024);
        let (midi_tx, _midi_rx) = rtrb::RingBuffer::new(16);
        graph.set_recording_outputs(audio_tx, midi_tx);
        let mut track = simple_track(TrackId(1), TrackKind::Audio);
        track.armed = true;
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![track],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx.push(metronome(true)).unwrap();
        cmd_tx.push(EngineCommand::SeekSamples(24_000)).unwrap();
        cmd_tx.push(EngineCommand::SetRecording(true)).unwrap();
        cmd_tx
            .push(EngineCommand::PlayAfterCountIn { bars: 1 })
            .unwrap();

        // 96_000 samples of count-in = 375 blocks.
        assert_eq!(click_starts(&render_left(&mut graph, 375)).len(), 4);
        assert!(audio_rx.pop().is_err());
        render_left(&mut graph, 1);
        assert_eq!(audio_rx.pop().unwrap().start_sample, 24_000);

        cmd_tx
            .push(EngineCommand::PlayAfterCountIn { bars: 1 })
            .unwrap();
        render_left(&mut graph, 10);
        assert!(transport.snapshot().counting_in);
        cmd_tx.push(EngineCommand::Stop).unwrap();
        render_left(&mut graph, 400);
        let snap = transport.snapshot();
        assert!(!snap.counting_in && !snap.is_playing);
        assert_eq!(snap.sample_position, 24_256);
    }

    #[test]
    fn count_in_follows_tempo_changes_and_keeps_its_length_on_sync() {
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, transport) = make_graph(48_000, 256);
        cmd_tx.push(metronome(false)).unwrap();
        cmd_tx
            .push(EngineCommand::PlayAfterCountIn { bars: 1 })
            .unwrap();
        render_left(&mut graph, 175);
        for _ in 0..10 {
            cmd_tx.push(EngineCommand::SetBpm(120.0)).unwrap();
        }
        // 200 blocks were left; at double tempo, 100.
        cmd_tx.push(EngineCommand::SetBpm(240.0)).unwrap();
        render_left(&mut graph, 99);
        assert!(transport.snapshot().counting_in);
        render_left(&mut graph, 2);
        assert!(transport.snapshot().is_playing);
        assert_eq!(transport.snapshot().sample_position, 256);
    }

    #[test]
    fn stop_at_sample_stops_sample_accurately_mid_block_even_with_loop_enabled() {
        let (mut cmd_tx, cmd_rx) = rtrb::RingBuffer::new(32);
        let (drop_tx, _drop_rx) = rtrb::RingBuffer::new(32);
        let (meter_tx, _meter_rx) = create_meter_triple_buffer();
        let transport = Arc::new(SharedTransport::new(48_000, 120.0));
        let mut graph = AudioGraph::new(48_000, 256, cmd_rx, drop_tx, meter_tx, transport.clone());
        let buf = Arc::new(AudioBuffer::from_stereo(
            48_000,
            vec![0.5; 48_000],
            vec![0.5; 48_000],
        ));
        let track = TrackRuntimeState {
            id: TrackId(1),
            kind: TrackKind::Audio,
            volume: 1.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            armed: false,
            routing: RtTrackRouting::default_for(TrackKind::Audio),
            audio_in_slot: None,
            midi_in_port: None,
            midi_out_port: None,
            clips: vec![Clip {
                id: ClipId(1),
                name: "Const".into(),
                start_beat: 0.0,
                length_beats: 2.0,
                loop_length_beats: 2.0,
                color: TrackColor::PALETTE[0],
                kind: ClipKind::Audio(AudioClip::new(buf, "const.wav".into(), None)),
            }],
            sends: Vec::new(),
            automation: Vec::new(),
        };
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![track],
                returns: Vec::new(),
                master: simple_master(),
            })))
            .unwrap();
        cmd_tx
            .push(EngineCommand::SetLoop {
                enabled: true,
                start_beat: 0.0,
                end_beat: 0.005,
            })
            .unwrap();
        cmd_tx.push(EngineCommand::SeekSamples(20)).unwrap();
        cmd_tx
            .push(EngineCommand::SetStopAtSample(Some(120)))
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256 * 2];
        graph.process_block(&mut out, 2);

        let snap = transport.snapshot();
        assert!(!snap.is_playing, "expected engine to auto-stop at sample 120");
        assert_eq!(snap.sample_position, 120);
        // Frames 0..100 played [20..120), frames 100..256 are silent after stop.
        assert!(out[99 * 2].abs() > 0.1);
        assert!(out[100 * 2].abs() < 1e-6);
        assert!(out[255 * 2].abs() < 1e-6);
    }

    #[test]
    fn midi_clip_region_offset_plays_only_active_region_and_loops_cleanly() {
        let sr = 48_000.0;
        let bpm = 120.0; // 0.5s = 24_000 samples per beat
        let mut midi = MidiClip::new(vec![
            MidiNote {
                pitch: 60, // before region [2.0, 4.0) -> must not play
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 0.5,
                probability: 1.0,
            },
            MidiNote {
                pitch: 64, // at region start (2.0) -> plays at beat 0.0 and beat 2.0 (loop)
                velocity: 100,
                start_beat: 2.0,
                duration_beats: 0.5,
                probability: 1.0,
            },
            MidiNote {
                pitch: 67, // at region end (4.0) -> must not play
                velocity: 100,
                start_beat: 4.0,
                duration_beats: 0.5,
                probability: 1.0,
            },
        ]);
        midi.offset_beats = 2.0;

        let track_state = TrackRuntimeState {
            clips: vec![Clip {
                id: ClipId(1),
                name: "Region".into(),
                start_beat: 0.0,
                length_beats: 4.0, // 2 loops of 2.0 beats
                loop_length_beats: 2.0,
                color: TrackColor::PALETTE[0],
                kind: ClipKind::Midi(midi),
            }],
            ..simple_track(TrackId(1), TrackKind::Midi)
        };
        let mut rt = TrackNode::new(track_state);
        let mut events = Vec::with_capacity(64);

        // Collect across all 4 beats (96_000 samples).
        let spb = 24_000u64;
        collect_midi_events(&mut rt, &mut events, 0, spb * 4, sr, bpm, 1);

        let note_ons: Vec<(u32, u8)> = events
            .iter()
            .filter_map(|e| match e.kind {
                MidiEventKind::NoteOn { note, .. } => Some((e.sample_offset, note)),
                _ => None,
            })
            .collect();
        assert_eq!(note_ons, vec![(0, 64), ((spb * 2) as u32, 64)]);
    }

    #[test]
    fn midi_note_probability_gates_events_and_pairs_note_on_off_across_blocks() {
        let sr = 48_000.0;
        let bpm = 120.0; // 24_000 samples per beat
        let spb = 24_000u64;

        let midi = MidiClip::new(vec![
            MidiNote {
                pitch: 60,
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 0.5,
                probability: 0.0, // never triggers
            },
            MidiNote {
                pitch: 64,
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 0.5,
                probability: 1.0, // always triggers
            },
            MidiNote {
                pitch: 67,
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 0.5,
                probability: 0.5, // ~50% triggers across 64 loops
            },
        ]);

        let track_state = TrackRuntimeState {
            clips: vec![Clip {
                id: ClipId(7),
                name: "Prob".into(),
                start_beat: 0.0,
                length_beats: 64.0,
                loop_length_beats: 1.0,
                color: TrackColor::PALETTE[0],
                kind: ClipKind::Midi(midi),
            }],
            ..simple_track(TrackId(1), TrackKind::Midi)
        };
        let mut rt = TrackNode::new(track_state);

        // Process in 512-sample blocks so NoteOn (beat 0.0) and NoteOff (beat 0.5 = 12_000 samples)
        // always land in separate blocks.
        let mut on_60 = 0usize;
        let mut off_60 = 0usize;
        let mut on_64 = 0usize;
        let mut off_64 = 0usize;
        let mut on_67 = 0usize;
        let mut off_67 = 0usize;
        let mut events = Vec::with_capacity(64);
        let total_samples = spb * 64;
        let mut pos = 0u64;
        while pos < total_samples {
            let next = (pos + 512).min(total_samples);
            events.clear();
            collect_midi_events(&mut rt, &mut events, pos, next, sr, bpm, 42);
            for ev in &events {
                match ev.kind {
                    MidiEventKind::NoteOn { note: 60, .. } => on_60 += 1,
                    MidiEventKind::NoteOff { note: 60, .. } => off_60 += 1,
                    MidiEventKind::NoteOn { note: 64, .. } => on_64 += 1,
                    MidiEventKind::NoteOff { note: 64, .. } => off_64 += 1,
                    MidiEventKind::NoteOn { note: 67, .. } => on_67 += 1,
                    MidiEventKind::NoteOff { note: 67, .. } => off_67 += 1,
                    _ => {}
                }
            }
            pos = next;
        }

        assert_eq!(on_60, 0);
        assert_eq!(off_60, 0);
        assert_eq!(on_64, 64);
        assert_eq!(off_64, 64);
        assert_eq!(on_67, off_67, "every triggered NoteOn must pair with a NoteOff");
        assert!(
            (15..=49).contains(&on_67),
            "expected ~32 triggers at 50% over 64 loops, got {on_67}"
        );
    }

    #[test]
    fn midi_effects_chain_in_series_with_passthrough_bypass_and_suppression() {
        use std::sync::Mutex;

        /// MIDI effect that transposes every NoteOn/NoteOff by `semitones` (replaces MIDI stream).
        struct TransposeFx {
            semitones: i8,
        }
        impl AudioProcessor for TransposeFx {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                midi_in: &[MidiEvent],
                midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                midi_out.mark_replaced();
                for ev in midi_in {
                    let kind = match ev.kind {
                        MidiEventKind::NoteOn {
                            channel,
                            note,
                            velocity,
                        } => MidiEventKind::NoteOn {
                            channel,
                            note: (note as i16 + self.semitones as i16).clamp(0, 127) as u8,
                            velocity,
                        },
                        MidiEventKind::NoteOff {
                            channel,
                            note,
                            velocity,
                        } => MidiEventKind::NoteOff {
                            channel,
                            note: (note as i16 + self.semitones as i16).clamp(0, 127) as u8,
                            velocity,
                        },
                        other => other,
                    };
                    midi_out.push(MidiEvent {
                        sample_offset: ev.sample_offset,
                        kind,
                    });
                }
            }
        }

        /// MIDI effect that duplicates each NoteOn into root + interval (like a simple chord/arp step).
        struct IntervalFx {
            interval: i8,
        }
        impl AudioProcessor for IntervalFx {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                midi_in: &[MidiEvent],
                midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                midi_out.mark_replaced();
                for ev in midi_in {
                    midi_out.push(*ev);
                    if let MidiEventKind::NoteOn {
                        channel,
                        note,
                        velocity,
                    } = ev.kind
                    {
                        midi_out.push(MidiEvent {
                            sample_offset: ev.sample_offset,
                            kind: MidiEventKind::NoteOn {
                                channel,
                                note: (note as i16 + self.interval as i16).clamp(0, 127) as u8,
                                velocity,
                            },
                        });
                    }
                }
            }
        }

        /// MIDI effect that swallows input MIDI (like an arpeggiator holding between steps).
        struct SuppressFx;
        impl AudioProcessor for SuppressFx {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                _midi_in: &[MidiEvent],
                midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                midi_out.mark_replaced();
            }
        }

        /// Captures every MidiEvent it receives.
        struct MidiProbe(Arc<Mutex<Vec<MidiEvent>>>);
        impl AudioProcessor for MidiProbe {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                midi_in: &[MidiEvent],
                _midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                self.0.lock().unwrap().extend_from_slice(midi_in);
            }
        }

        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let received = Arc::new(Mutex::new(Vec::<MidiEvent>::new()));

        let mut track = simple_track(TrackId(1), TrackKind::Midi);
        track.clips.push(Clip {
            id: ClipId(1),
            name: "C4".into(),
            start_beat: 0.0,
            length_beats: 1.0,
            loop_length_beats: 1.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                pitch: 60,
                start_beat: 0.0,
                duration_beats: 0.5,
                velocity: 100,
                probability: 1.0,
            }])),
        });
        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![track],
                returns: vec![],
                master: simple_track(TrackId(0), TrackKind::Master),
            })))
            .unwrap();

        // Chain: Transpose(+12) -> pure audio GainFx(pass-through) -> Interval(+7) -> MidiProbe
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(1),
                processor: Box::new(TransposeFx { semitones: 12 }),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(2),
                processor: Box::new(GainDevice { gain: 1.0 }),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(3),
                processor: Box::new(IntervalFx { interval: 7 }),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(4),
                processor: Box::new(MidiProbe(Arc::clone(&received))),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256];
        graph.process_block(&mut out, 2);

        // Input C4 (60) -> +12 => 72 -> pass-through -> +0/+7 => [72, 79]. Raw 60 must NOT leak.
        let pitches: Vec<u8> = received
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e.kind {
                MidiEventKind::NoteOn { note, .. } => Some(note),
                _ => None,
            })
            .collect();
        assert_eq!(pitches, vec![72, 79]);

        // Stopping must flush AllNotesOff (CC 123) through upstream MIDI FX to the downstream probe.
        received.lock().unwrap().clear();
        cmd_tx.push(EngineCommand::Stop).unwrap();
        graph.process_block(&mut out, 2);
        assert!(
            received.lock().unwrap().iter().any(|e| matches!(
                e.kind,
                MidiEventKind::ControlChange { controller: 123, .. }
            )),
            "Stop must still deliver CC 123 (All Notes Off) past upstream MIDI FX"
        );

        // Bypass TransposeFx -> SeekSamples(0) + Play -> probe should receive [60, 67].
        received.lock().unwrap().clear();
        cmd_tx
            .push(EngineCommand::SetDeviceBypass {
                track_id: TrackId(1),
                device_id: DeviceId(1),
                bypassed: true,
            })
            .unwrap();
        cmd_tx.push(EngineCommand::SeekSamples(0)).unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();
        graph.process_block(&mut out, 2);
        let bypassed_pitches: Vec<u8> = received
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e.kind {
                MidiEventKind::NoteOn { note, .. } => Some(note),
                _ => None,
            })
            .collect();
        assert_eq!(bypassed_pitches, vec![60, 67]);

        // SuppressFx replaces MIDI stream with empty -> downstream probe receives 0 NoteOns.
        let (mut graph2, mut cmd_tx2, _d2, _m2, _t2) = make_graph(sr, 128);
        let received2 = Arc::new(Mutex::new(Vec::<MidiEvent>::new()));
        cmd_tx2
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![simple_track(TrackId(1), TrackKind::Midi)],
                returns: vec![],
                master: simple_track(TrackId(0), TrackKind::Master),
            })))
            .unwrap();
        cmd_tx2
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(10),
                processor: Box::new(SuppressFx),
            })
            .unwrap();
        cmd_tx2
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(11),
                processor: Box::new(MidiProbe(Arc::clone(&received2))),
            })
            .unwrap();
        cmd_tx2
            .push(EngineCommand::LiveMidiEvent {
                track_id: TrackId(1),
                event: MidiEventKind::NoteOn {
                    channel: 0,
                    note: 60,
                    velocity: 100,
                },
            })
            .unwrap();
        graph2.process_block(&mut out, 2);
        assert!(
            received2.lock().unwrap().is_empty(),
            "MIDI FX that replaces stream with 0 events must suppress raw input"
        );
    }

    #[test]
    fn midi_routing_forwards_post_midi_fx_events() {
        use std::sync::Mutex;

        struct AddOctaveFx;
        impl AudioProcessor for AddOctaveFx {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                midi_in: &[MidiEvent],
                midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                midi_out.mark_replaced();
                for ev in midi_in {
                    if let MidiEventKind::NoteOn {
                        channel,
                        note,
                        velocity,
                    } = ev.kind
                    {
                        midi_out.push(MidiEvent {
                            sample_offset: ev.sample_offset,
                            kind: MidiEventKind::NoteOn {
                                channel,
                                note: note.saturating_add(12),
                                velocity,
                            },
                        });
                    }
                }
            }
        }

        struct MidiProbe(Arc<Mutex<Vec<u8>>>);
        impl AudioProcessor for MidiProbe {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                midi_in: &[MidiEvent],
                _midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                for ev in midi_in {
                    if let MidiEventKind::NoteOn { note, .. } = ev.kind {
                        self.0.lock().unwrap().push(note);
                    }
                }
            }
        }

        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let dst_pitches = Arc::new(Mutex::new(Vec::<u8>::new()));

        let mut src = simple_track(TrackId(1), TrackKind::Midi);
        src.routing.midi_out = RtMidiOutputDest::Track(TrackId(2));
        let dst = simple_track(TrackId(2), TrackKind::Midi);

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![src, dst],
                returns: vec![],
                master: simple_track(TrackId(0), TrackKind::Master),
            })))
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(1),
                processor: Box::new(AddOctaveFx),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(2),
                device_id: DeviceId(2),
                processor: Box::new(MidiProbe(Arc::clone(&dst_pitches))),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::LiveMidiEvent {
                track_id: TrackId(1),
                event: MidiEventKind::NoteOn {
                    channel: 0,
                    note: 60,
                    velocity: 100,
                },
            })
            .unwrap();

        let mut out = vec![0.0f32; 256];
        graph.process_block(&mut out, 2);

        assert_eq!(*dst_pitches.lock().unwrap(), vec![72]);
    }

    #[test]
    fn stop_flush_cc123_remains_sorted_before_later_midi_fx_events() {
        use std::sync::Mutex;

        /// Emits a scheduled NoteOff at `sample_offset: 32` without CC 123 when flushed.
        struct ScheduledReleaseFx;
        impl AudioProcessor for ScheduledReleaseFx {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                midi_in: &[MidiEvent],
                midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                midi_out.mark_replaced();
                if midi_in
                    .iter()
                    .any(|e| matches!(e.kind, MidiEventKind::ControlChange { controller: 123, .. }))
                {
                    midi_out.push(MidiEvent {
                        sample_offset: 32,
                        kind: MidiEventKind::NoteOff {
                            channel: 0,
                            note: 60,
                            velocity: 0,
                        },
                    });
                } else {
                    for &ev in midi_in {
                        midi_out.push(ev);
                    }
                }
            }
        }

        struct EventLogProbe(Arc<Mutex<Vec<MidiEvent>>>);
        impl AudioProcessor for EventLogProbe {
            fn prepare(&mut self, _sr: f64, _max_block: usize) {}
            fn process(
                &mut self,
                _left: &mut [f32],
                _right: &mut [f32],
                midi_in: &[MidiEvent],
                _midi_out: &mut MidiBuffer,
                _context: &ProcessContext,
            ) {
                self.0.lock().unwrap().extend_from_slice(midi_in);
            }
        }

        let sr = 48_000;
        let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
        let log = Arc::new(Mutex::new(Vec::<MidiEvent>::new()));

        let mut track = simple_track(TrackId(1), TrackKind::Midi);
        track.clips.push(Clip {
            id: ClipId(1),
            name: "Note".into(),
            start_beat: 0.0,
            length_beats: 1.0,
            loop_length_beats: 1.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                pitch: 60,
                start_beat: 0.0,
                duration_beats: 0.5,
                velocity: 100,
                probability: 1.0,
            }])),
        });

        cmd_tx
            .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
                tracks: vec![track],
                returns: vec![],
                master: simple_track(TrackId(0), TrackKind::Master),
            })))
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(1),
                processor: Box::new(ScheduledReleaseFx),
            })
            .unwrap();
        cmd_tx
            .push(EngineCommand::InsertDevice {
                track_id: TrackId(1),
                device_id: DeviceId(2),
                processor: Box::new(EventLogProbe(Arc::clone(&log))),
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut out = vec![0.0f32; 256];
        graph.process_block(&mut out, 2);

        log.lock().unwrap().clear();
        cmd_tx.push(EngineCommand::Stop).unwrap();
        graph.process_block(&mut out, 2);

        let flushed = log.lock().unwrap().clone();
        assert_eq!(flushed.len(), 2, "expected CC 123 + NoteOff, got {flushed:?}");
        assert_eq!(flushed[0].sample_offset, 0);
        assert!(matches!(
            flushed[0].kind,
            MidiEventKind::ControlChange {
                controller: 123,
                ..
            }
        ));
        assert_eq!(flushed[1].sample_offset, 32);
        assert!(matches!(flushed[1].kind, MidiEventKind::NoteOff { note: 60, .. }));
    }

    #[test]
    fn warped_audio_clip_leading_silence_plays_after_start_beat() {
        // 1.0s buffer at 48 kHz = 48_000 frames, shifted so warp.start_beat() == 1.0 (0.5s at 120 BPM)
        // while offset_beats == 0.0 => playback_offset_secs == -0.5s (-24_000 frames leading silence).
        let sr = 48_000u32;
        let bpm = 120.0;
        let src = Arc::new(AudioBuffer::from_stereo(
            sr,
            vec![0.75; sr as usize],
            vec![-0.5; sr as usize],
        ));
        let mut audio = AudioClip::new(src, "shifted.wav".into(), None);
        audio.warp.enabled = true;
        audio.warp.seg_bpm = 120.0;
        audio.warp.markers = vec![daw_core::WarpMarker::new(0.0, 1.0)];
        audio.offset_beats = 0.0;
        assert!((audio.playback_offset_secs(bpm) - (-0.5)).abs() < 1e-9);

        let clip = Clip {
            id: ClipId(1),
            name: "Shifted".into(),
            start_beat: 0.0,
            length_beats: 4.0,
            loop_length_beats: 4.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(audio),
        };

        // Block spanning frames 23_900..24_100 crosses the exact 24_000 boundary!
        let mut out_l = vec![0.0f32; 200];
        let mut out_r = vec![0.0f32; 200];
        let mut zeroed = true;
        let wrote = mix_audio_clips(
            &[clip],
            &mut out_l,
            &mut out_r,
            &mut zeroed,
            23_900,
            24_100,
            sr,
            bpm,
        );
        assert!(wrote);
        for i in 0..100 {
            assert_eq!(out_l[i], 0.0, "expected leading silence at frame {}", 23_900 + i);
            assert_eq!(out_r[i], 0.0);
        }
        for i in 100..200 {
            assert!((out_l[i] - 0.75).abs() < 1e-6, "expected audio at frame {}", 23_900 + i);
            assert!((out_r[i] - (-0.5)).abs() < 1e-6);
        }
    }

    #[test]
    fn retired_resource_stays_compact() {
        let size = std::mem::size_of::<RetiredResource>();
        assert!(
            size <= 40,
            "RetiredResource grew to {size} bytes (budget <= 40 bytes); box large variants"
        );
    }
}
