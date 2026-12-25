//! Lock-free, zero-allocation real-time audio graph and mixer.

mod buses;
mod clips;
mod commands;
mod devices;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod track;

use std::sync::Arc;

use daw_core::{
    AudioChannel, AudioOutputDest, AudioProcessor, AutomationTarget, ClipKind, DeviceId,
    EngineCommand, MeterLevel, MeterSnapshot, MidiBuffer, MidiEvent, MidiEventKind, MixerParam,
    MonitorMode, ProcessContext, Project, RECORD_AUDIO_CHUNK_FRAMES, RecordedAudioChunk,
    RecordedMidiEvent, RtAudioInputSource, RtMidiInputSource, RtMidiOutputDest, RtTrackRouting,
    SharedTransport, TrackId, TrackKind, TrackRouting, TrackRuntimeState, TrackTapPoint,
    TransportSnapshot, beats_to_samples, samples_to_beats,
};

use crate::metronome::Metronome;
use crate::midi::{IncomingMidiEvent, OutgoingMidiEvent};
use crate::preview::PreviewPlayer;
use crate::retired::{RetireQueue, RetiredResource};
use buses::*;
use clips::*;
use devices::*;
use track::*;

pub use track::MAX_HW_CHANNELS;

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
    drop_tx: RetireQueue,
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
            drop_tx: RetireQueue::new(drop_tx),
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
                self.drop_tx.retire(RetiredResource::AudioInputRx(r));
            }
            return;
        }
        let s = &mut self.ext_in_slots[slot];
        if let Some(old_rx) = s.rx.take() {
            self.drop_tx.retire(RetiredResource::AudioInputRx(old_rx));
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
                // Or they would all sound at once when the track is unmuted.
                self.tracks[track_idx].live_midi_len = 0;
                self.tracks[track_idx].routed_midi_len = 0;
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
