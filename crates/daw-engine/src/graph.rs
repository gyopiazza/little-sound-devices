//! Lock-free, zero-allocation real-time audio graph and mixer.

mod buses;
mod cells;
mod clips;
mod commands;
mod devices;
mod mix;
mod render;
mod schedule;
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
use crate::workers::{MAX_TASKS, Workers};
use buses::*;
use cells::*;
use clips::*;
use devices::*;
use render::*;
use schedule::*;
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
    schedule: Schedule,
    idle_zero_meter_publishes: u8,
    last_decay_frames: usize,
    last_meter_decay: f32,

    track_buses: TrackBuses,
    /// Like `TrackBuses::signal`, for the returns.
    return_buses: StereoSlab,
    master_left: Vec<f32>,
    master_right: Vec<f32>,
    /// For the metronome and the sample preview.
    scratch_left: Vec<f32>,
    scratch_right: Vec<f32>,
    track_midi: Vec<TrackMidi>,
    return_midi: Vec<TrackMidi>,
    master_midi: TrackMidi,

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
            schedule: Schedule::new(),
            idle_zero_meter_publishes: 0,
            last_decay_frames: 0,
            last_meter_decay: 0.0,
            track_buses: TrackBuses::new(block),
            return_buses: StereoSlab::new(MAX_RETURNS, block),
            master_left: vec![0.0; block],
            master_right: vec![0.0; block],
            scratch_left: vec![0.0; block],
            scratch_right: vec![0.0; block],
            track_midi: (0..MAX_TRACKS).map(|_| TrackMidi::new()).collect(),
            return_midi: (0..MAX_RETURNS).map(|_| TrackMidi::new()).collect(),
            master_midi: TrackMidi::new(),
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

    /// Threads to render tracks with that do not depend on each other. Without, the thread that
    /// calls [`Self::process_block`] renders all. The output is the same.
    pub(crate) fn set_workers(&mut self, workers: Option<Workers>) {
        self.schedule.set_workers(workers);
    }

    /// Resize pre-allocated scratch buffers and prepare all loaded devices.
    /// Must be called off the audio thread before streaming starts.
    pub fn prepare(&mut self, sample_rate: u32, max_block_size: usize) {
        let sr = sample_rate.max(1);
        let block = max_block_size.max(64);
        self.sample_rate = sr;
        self.max_block_size = block;

        self.track_buses.resize(block);
        self.return_buses.resize(MAX_RETURNS, block);
        for slot in &mut self.ext_in_slots {
            slot.resize(block);
        }
        for buffer in [
            &mut self.master_left,
            &mut self.master_right,
            &mut self.scratch_left,
            &mut self.scratch_right,
        ] {
            buffer.resize(block, 0.0);
        }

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
        self.schedule
            .set_block_time(total_frames as u64 * 1_000_000_000 / self.sample_rate as u64);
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

        out_interleaved.fill(0.0);
        self.master_left[..frames].fill(0.0);
        self.master_right[..frames].fill(0.0);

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

        let block = Block {
            frames,
            start: block_start,
            end: block_end,
            sample_rate: self.sample_rate,
            is_recording: is_playing && self.is_recording,
            midi_rng_generation: self.midi_rng_generation,
            ramp_step: 1.0 / (MUTE_RAMP_SECS * self.sample_rate.max(1) as f32).max(1.0),
            meter_decay,
            context,
        };

        self.update_audibility();
        self.render_tracks_and_returns(block);

        // Always in the same order: the sum of many signals depends on it, if only by a bit.
        self.deliver_tracks(out_interleaved, channels, &block);
        self.deliver_returns(out_interleaved, channels, &block);
        self.render_master(out_interleaved, channels, &block);
        self.add_click_and_preview(out_interleaved, channels, &block);

        // Final output safety clamp across all hardware output channels.
        for s in out_interleaved.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
        self.publish_meters();

        if is_playing {
            self.sample_position = block_end;
        }
    }

    fn render_tracks_and_returns(&mut self, block: Block) {
        let track_order = &self.track_order[..self.track_order_len];
        let tracks = track_order.iter().map(|&idx| &self.tracks[idx]);
        let mut costs = [0.0; MAX_TASKS];
        for (cost, strip) in costs.iter_mut().zip(tracks.chain(&self.returns)) {
            *cost = strip.cost.of_block(block.frames);
        }
        let block_ns = block.frames as f32 * 1e9 / block.sample_rate as f32;

        let senders = self.schedule.senders;
        let renderer = Renderer {
            block,
            any_return_soloed: self.returns.iter().any(|r| r.state.soloed),
            track_order,
            senders: &senders,
            tracks: Cells::new(&mut self.tracks),
            buses: self.track_buses.cells(),
            midi: Cells::new(&mut self.track_midi),
            returns: Cells::new(&mut self.returns),
            return_buses: StereoCells::new(&mut self.return_buses),
            return_midi: Cells::new(&mut self.return_midi),
            audio_in: std::array::from_fn(|idx| HardwareInput {
                samples: &self.ext_in_slots[idx].buf,
                channels: self.ext_in_slots[idx].channels,
            }),
            midi_in: &self.midi_in_frame,
        };
        self.schedule.run(&renderer, &costs, block_ns);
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
