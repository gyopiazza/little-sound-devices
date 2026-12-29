//! High-level UI-thread facade over the lock-free real-time [`AudioGraph`] and [`CpalBackend`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use daw_core::{SharedTransport, 
    AudioConfig, AudioDeviceInfo, AudioInputSource, AudioProcessor, AutomationLane, Clip, ClipKind,
    DeviceId,
    EngineCommand, MeterSnapshot, MidiBuffer, MidiConfig, MidiEvent, MidiInputSource, Scopes,
    MidiOutputDest, MonitorMode,
    ProcessContext, Project, RecordedMidiEvent, RtTrackRouting, SyncTracksPayload, Track,
    TrackId, TrackKind, TrackRuntimeState, TransportSnapshot,
    beats_to_samples, DEFAULT_BPM, DEFAULT_SAMPLE_RATE,
};
use parking_lot::Mutex;

use crate::recorder::{RecordedTake, Recorder, TakeProgress};
use crate::realtime::{Workgroup, recommended_threads};
use crate::retired::RetiredResource;
use crate::workers::Workers;
use crate::backend::CpalBackend;
use crate::graph::{
    create_meter_triple_buffer, AudioGraph, MAX_AUDIO_IN_SLOTS,
};
use crate::load::{AudioLoad, LoadSnapshot};
use crate::midi::{list_midi_input_ports, list_midi_output_ports, MidiRuntime};

const CMD_QUEUE_CAPACITY: usize = 512;
const DROP_QUEUE_CAPACITY: usize = 1024;
const EXT_AUDIO_IN_CAPACITY: usize = 65_536;
/// The app sends what is in it every few hundredths of a second, and MPE is thousands of events
/// per second.
const MIDI_QUEUE_CAPACITY: usize = 4096;
/// Enough for half a second of 8 tracks in the smallest blocks, 64 frames.
const REC_AUDIO_QUEUE_CAPACITY: usize = 4096;
const REC_MIDI_QUEUE_CAPACITY: usize = 8192;

struct ActiveAudioInput {
    _stream: cpal::Stream,
    device_name: String,
    channels: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct AudioBenchOptions {
    /// Of audio.
    pub seconds: f64,
    /// Frames per block.
    pub block_size: usize,
    /// Above 0, every track gets a device that keeps the processor as busy as that many filters.
    pub device_work: usize,
    /// How many threads may render.
    pub threads: usize,
    /// Play on the output device instead of rendering one block right after the other: threads
    /// sleep in between, and macOS decides how fast they run.
    pub is_live: bool,
}

/// Result of [`AudioEngine::bench_project_offline`].
#[derive(Debug, Clone, Copy)]
pub struct AudioBenchResult {
    pub audio_secs: f64,
    pub wall_secs: f64,
    pub cpu_percent: f64,
    /// Share of the available time that single blocks took.
    pub load: LoadSnapshot,
    pub blocks: usize,
    pub peak: f32,
}

/// A second instance of a project device, used to render without disturbing playback.
pub struct OfflineDevice {
    pub track_id: TrackId,
    pub device_id: DeviceId,
    pub bypassed: bool,
    pub processor: Box<dyn AudioProcessor>,
}

/// Stands in for a plugin in benchmarks: costs time, and leaves the audio as it is.
struct BusyDevice {
    filters: Vec<f32>,
}

impl BusyDevice {
    fn new(filters: usize) -> Self {
        Self { filters: vec![0.0; filters] }
    }
}

impl AudioProcessor for BusyDevice {
    fn prepare(&mut self, _sample_rate: f64, _max_block_size: usize) {}

    fn process(
        &mut self,
        left: &mut [f32],
        _right: &mut [f32],
        _midi_in: &[MidiEvent],
        _midi_out: &mut MidiBuffer,
        _context: &ProcessContext,
    ) {
        for state in &mut self.filters {
            for &s in left.iter() {
                *state += 0.1 * (s - *state);
            }
            // Dying away, it would end in numbers that take the processor far longer.
            *state = std::hint::black_box(if state.abs() < 1e-15 { 0.0 } else { *state });
        }
    }
}

/// Threads that render tracks besides the audio callback, as many as are of use on this computer.
/// `DAW_AUDIO_THREADS` sets another number, with 1 for just the callback.
fn start_workers(workgroup: Option<Workgroup>, threads: Option<usize>) -> Option<Workers> {
    let threads = threads
        .or_else(|| std::env::var("DAW_AUDIO_THREADS").ok()?.parse().ok())
        .unwrap_or_else(|| recommended_threads(workgroup.as_ref()));
    if threads <= 1 {
        return None;
    }
    match Workers::start(threads, true) {
        Ok(workers) => {
            if let Some(workgroup) = workgroup {
                workers.handle().set_workgroup(workgroup);
            }
            Some(workers)
        }
        Err(e) => {
            eprintln!("[daw-engine] rendering on one thread: {e}");
            None
        }
    }
}

fn play_time(frames: usize, sample_rate: u32) -> Duration {
    Duration::from_secs_f64(frames as f64 / sample_rate.max(1) as f64)
}

/// UI-thread handle to the running audio engine.
pub struct AudioEngine {
    _stream: Option<cpal::Stream>,
    /// Active hardware audio input streams: slot 0 = global default (`Ext. In`),
    /// slots 1..MAX_AUDIO_IN_SLOTS = additional per-track input devices.
    input_slots: Vec<Option<ActiveAudioInput>>,
    midi_runtime: Option<MidiRuntime>,
    offline_graph: Option<AudioGraph>,
    on_command: Option<Box<dyn Fn() + Send>>,
    cmd_tx: rtrb::Producer<EngineCommand>,
    drop_rx: rtrb::Consumer<RetiredResource>,
    recorder: Recorder,
    rec_midi_rx: rtrb::Consumer<RecordedMidiEvent>,
    meter_rx: Arc<Mutex<triple_buffer::Output<MeterSnapshot>>>,
    scopes: Arc<Scopes>,
    meter_cache: MeterSnapshot,
    load: Arc<AudioLoad>,
    transport: Arc<SharedTransport>,
    desired_audio_config: AudioConfig,
    sample_rate: u32,
    max_block_size: usize,
    buffer_size: Option<u32>,
    output_device_name: String,
    input_device_name: Option<String>,
    input_channels: usize,
    input_sample_rate: u32,
    input_error: Option<String>,
    output_channels: usize,
}

impl AudioEngine {
    /// List available audio output devices across all enabled CPAL hosts.
    pub fn list_output_devices() -> Vec<AudioDeviceInfo> {
        CpalBackend::new().list_output_devices()
    }

    /// List available audio input devices across all enabled CPAL hosts.
    pub fn list_input_devices() -> Vec<AudioDeviceInfo> {
        CpalBackend::new().list_input_devices()
    }

    /// List available system MIDI input port names.
    pub fn list_midi_input_ports() -> Vec<String> {
        list_midi_input_ports()
    }

    /// List available system MIDI output port names.
    pub fn list_midi_output_ports() -> Vec<String> {
        list_midi_output_ports()
    }

    /// Start the audio engine on the default output device, falling back gracefully
    /// to offline/headless mode if no audio output device is available.
    pub fn start(sample_rate_hint: Option<u32>) -> Result<Self, String> {
        let cfg = AudioConfig {
            output_device_name: None,
            input_device_name: None,
            sample_rate: sample_rate_hint,
            buffer_size: None,
        };
        match Self::start_with_configs(&cfg, &MidiConfig::default()) {
            Ok(engine) => Ok(engine),
            Err(_) => Ok(Self::start_offline(sample_rate_hint.unwrap_or(DEFAULT_SAMPLE_RATE).max(1), 512)),
        }
    }

    /// Start the audio engine with explicit audio & MIDI settings.
    pub fn start_with_configs(
        audio_cfg: &AudioConfig,
        midi_cfg: &MidiConfig,
    ) -> Result<Self, String> {
        Self::start_with_threads(audio_cfg, midi_cfg, None)
    }

    /// `threads` render, or as many as are of use on this computer.
    fn start_with_threads(
        audio_cfg: &AudioConfig,
        midi_cfg: &MidiConfig,
        threads: Option<usize>,
    ) -> Result<Self, String> {
        let backend = CpalBackend::new();
        let output = backend.open_output(audio_cfg)?;
        let sample_rate = output.sample_rate;
        let max_block_size = output.max_block_size();

        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(CMD_QUEUE_CAPACITY);
        let (drop_tx, drop_rx) = rtrb::RingBuffer::new(DROP_QUEUE_CAPACITY);
        let (rec_audio_tx, rec_audio_rx) = rtrb::RingBuffer::new(REC_AUDIO_QUEUE_CAPACITY);
        let (rec_midi_tx, rec_midi_rx) = rtrb::RingBuffer::new(REC_MIDI_QUEUE_CAPACITY);
        let (meter_tx, meter_rx) = create_meter_triple_buffer();
        let transport = Arc::new(SharedTransport::new(sample_rate, DEFAULT_BPM));

        let mut graph = AudioGraph::new(
            sample_rate,
            max_block_size,
            cmd_rx,
            drop_tx,
            meter_tx,
            transport.clone(),
        );
        graph.set_recording_outputs(rec_audio_tx, rec_midi_tx);
        let scopes = graph.scopes();

        // Attach external MIDI I/O ring buffers
        let (midi_in_tx, midi_in_rx) = rtrb::RingBuffer::new(MIDI_QUEUE_CAPACITY);
        let (midi_out_tx, midi_out_rx) = rtrb::RingBuffer::new(MIDI_QUEUE_CAPACITY);
        graph.set_midi_io(midi_in_rx, midi_out_tx);
        let workers = start_workers(output.workgroup(), threads);
        let workers_handle = workers.as_ref().map(Workers::handle);
        graph.set_workers(workers);
        let midi_runtime = MidiRuntime::open(midi_cfg, midi_in_tx, midi_out_rx);

        // Probe default input metadata without opening a CoreAudio capture stream at startup;
        // `reconcile_audio_inputs` opens streams lazily only while a track is armed or monitoring.
        let (input_channels, input_sample_rate, input_device_name, input_error) =
            match backend.probe_input_device(audio_cfg.input_device_name.as_deref()) {
                Some((name, ch, in_sr)) => (ch as usize, in_sr, Some(name), None),
                None => (
                    0,
                    0,
                    None,
                    Some("no audio input device detected".to_string()),
                ),
            };

        let load = Arc::new(AudioLoad::default());
        let render = {
            let load = Arc::clone(&load);
            move |data: &mut [f32], channels: usize| {
                let started = Instant::now();
                graph.process_block(data, channels);
                let frames = data.len() / channels.max(1);
                load.record(started.elapsed(), play_time(frames, sample_rate));
            }
        };
        let stream = output.start(render, move |workgroup| {
            if let Some(workers) = &workers_handle {
                workers.set_workgroup(workgroup);
            }
        })?;

        let input_slots: Vec<Option<ActiveAudioInput>> =
            (0..MAX_AUDIO_IN_SLOTS).map(|_| None).collect();

        Ok(Self {
            _stream: Some(stream),
            input_slots,
            midi_runtime: Some(midi_runtime),
            offline_graph: None,
            on_command: None,
            cmd_tx,
            drop_rx,
            recorder: Recorder::new(rec_audio_rx),
            rec_midi_rx,
            meter_rx: Arc::new(Mutex::new(meter_rx)),
            scopes,
            meter_cache: MeterSnapshot::default(),
            load,
            transport,
            desired_audio_config: audio_cfg.clone(),
            sample_rate,
            max_block_size,
            buffer_size: output.buffer_size,
            output_device_name: output.name,
            input_device_name,
            input_channels,
            input_sample_rate,
            input_error,
            output_channels: output.channels as usize,
        })
    }

    /// Start the engine in deterministic offline/headless mode (no hardware audio stream).
    pub fn start_offline(sample_rate: u32, max_block_size: usize) -> Self {
        let sr = sample_rate.max(1);
        let block = max_block_size.max(64);
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(CMD_QUEUE_CAPACITY);
        let (drop_tx, drop_rx) = rtrb::RingBuffer::new(DROP_QUEUE_CAPACITY);
        let (rec_audio_tx, rec_audio_rx) = rtrb::RingBuffer::new(REC_AUDIO_QUEUE_CAPACITY);
        let (rec_midi_tx, rec_midi_rx) = rtrb::RingBuffer::new(REC_MIDI_QUEUE_CAPACITY);
        let (meter_tx, meter_rx) = create_meter_triple_buffer();
        let transport = Arc::new(SharedTransport::new(sr, DEFAULT_BPM));
        let mut graph = AudioGraph::new(sr, block, cmd_rx, drop_tx, meter_tx, transport.clone());
        graph.set_recording_outputs(rec_audio_tx, rec_midi_tx);
        let scopes = graph.scopes();

        Self {
            _stream: None,
            input_slots: (0..MAX_AUDIO_IN_SLOTS).map(|_| None).collect(),
            midi_runtime: None,
            offline_graph: Some(graph),
            on_command: None,
            cmd_tx,
            drop_rx,
            recorder: Recorder::new(rec_audio_rx),
            rec_midi_rx,
            meter_rx: Arc::new(Mutex::new(meter_rx)),
            scopes,
            meter_cache: MeterSnapshot::default(),
            load: Arc::default(),
            transport,
            desired_audio_config: AudioConfig::default(),
            sample_rate: sr,
            max_block_size: block,
            buffer_size: Some(block as u32),
            output_device_name: "Offline (Headless)".to_string(),
            input_device_name: None,
            input_channels: 2,
            input_sample_rate: sr,
            input_error: None,
            output_channels: 2,
        }
    }

    /// Push a lock-free command to the audio thread and drain any retired resources.
    pub fn send(&mut self, mut cmd: EngineCommand) {
        self.drain_retired();
        // Prepare newly inserted plugin processors on the UI thread (may lock/allocate/activate)
        // so the real-time audio thread never calls `processor.prepare()`.
        if let EngineCommand::InsertDevice {
            ref mut processor, ..
        } = cmd
        {
            processor.prepare(self.sample_rate as f64, self.max_block_size);
        }
        let _ = self.cmd_tx.push(cmd);
        if let Some(on_command) = &self.on_command {
            on_command();
        }
    }

    /// Set what to call after every command. The audio thread runs commands a moment later and
    /// only then hands back what they replaced, so the callback should lead to a delayed
    /// [`Self::drain_retired`]; otherwise replaced audio stays in memory until the next command.
    pub fn set_on_command(&mut self, on_command: impl Fn() + Send + 'static) {
        self.on_command = Some(Box::new(on_command));
    }

    /// Drain and drop retired heap resources returned by the audio thread.
    /// Returns the number of retired objects dropped.
    pub fn drain_retired(&mut self) -> usize {
        let mut count = 0;
        while let Ok(retired) = self.drop_rx.pop() {
            drop(retired);
            count += 1;
        }
        count
    }

    /// Read the latest transport state via lock-free atomics.
    #[inline]
    pub fn transport(&self) -> TransportSnapshot {
        self.transport.snapshot()
    }

    /// Share handle to the lock-free atomic transport state (for UI/overlay readers).
    #[inline]
    pub fn shared_transport(&self) -> Arc<SharedTransport> {
        Arc::clone(&self.transport)
    }

    /// Share handle to the triple-buffered meter snapshot output (for UI/overlay readers).
    #[inline]
    pub fn shared_meters(&self) -> Arc<Mutex<triple_buffer::Output<MeterSnapshot>>> {
        Arc::clone(&self.meter_rx)
    }

    /// The waveforms of what the devices of the watched track put out.
    #[inline]
    pub fn shared_scopes(&self) -> Arc<Scopes> {
        Arc::clone(&self.scopes)
    }

    /// Share handle to the time that rendering takes.
    #[inline]
    pub fn shared_load(&self) -> Arc<AudioLoad> {
        Arc::clone(&self.load)
    }

    /// Return `true` if any external MIDI output port is currently enabled and open.
    #[inline]
    pub fn has_active_midi_out(&self) -> bool {
        self.midi_runtime
            .as_ref()
            .is_some_and(MidiRuntime::has_active_outputs)
    }

    /// Read the latest peak meter snapshot via lock-free triple buffer.
    #[inline]
    pub fn meters(&mut self) -> &MeterSnapshot {
        let mut rx = self.meter_rx.lock();
        self.meter_cache.clone_from(rx.read());
        &self.meter_cache
    }

    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[inline]
    pub fn max_block_size(&self) -> usize {
        self.max_block_size
    }

    #[inline]
    pub fn buffer_size(&self) -> Option<u32> {
        self.buffer_size
    }

    #[inline]
    pub fn output_device_name(&self) -> &str {
        &self.output_device_name
    }

    #[inline]
    pub fn input_device_name(&self) -> Option<&str> {
        self.input_device_name.as_deref()
    }

    #[inline]
    pub fn input_channels(&self) -> usize {
        self.input_channels
    }

    #[inline]
    pub fn input_sample_rate(&self) -> u32 {
        self.input_sample_rate
    }

    #[inline]
    pub fn input_error(&self) -> Option<&str> {
        self.input_error.as_deref()
    }

    #[inline]
    pub fn output_channels(&self) -> usize {
        self.output_channels
    }

    /// Record the audio of a track to a new file at `path` from now on, whenever recording is on.
    pub fn start_take(&self, track_id: TrackId, path: PathBuf) -> TakeProgress {
        self.recorder.start(track_id, path, self.sample_rate)
    }

    /// Finish the takes of `track_ids`, but for those without any audio.
    pub fn finish_takes(&self, track_ids: Vec<TrackId>) -> Vec<RecordedTake> {
        self.recorder.finish(track_ids)
    }

    /// Drain all recorded MIDI events produced by the RT thread since the last call.
    pub fn drain_recorded_midi(&mut self, mut on_event: impl FnMut(RecordedMidiEvent)) {
        while let Ok(ev) = self.rec_midi_rx.pop() {
            on_event(ev);
        }
    }

    /// Discard any unread recorded audio/MIDI items left in the capture ring buffers.
    pub fn clear_recorded_buffers(&mut self) {
        self.recorder.begin();
        while self.rec_midi_rx.pop().is_ok() {}
    }

    /// Reconfigure active MIDI input/output port connections without restarting audio.
    pub fn reconfigure_midi(&mut self, midi_cfg: &MidiConfig, project: &Project) {
        if let Some(ref mut rt) = self.midi_runtime {
            rt.reconfigure(midi_cfg);
        }
        self.sync_project(project);
    }

    /// Drain and transmit any outgoing MIDI events queued by the audio thread.
    pub fn flush_midi_out(&mut self) {
        if let Some(ref mut rt) = self.midi_runtime {
            rt.flush_outgoing();
        }
    }

    pub fn resolve_midi_in_port(&self, source: &MidiInputSource) -> Option<usize> {
        match source {
            MidiInputSource::Device(name) => self
                .midi_runtime
                .as_ref()
                .and_then(|rt| rt.resolve_input_port(name)),
            _ => None,
        }
    }

    pub fn resolve_midi_out_port(&self, dest: &MidiOutputDest) -> Option<usize> {
        match dest {
            MidiOutputDest::Device(name) => self
                .midi_runtime
                .as_ref()
                .and_then(|rt| rt.resolve_output_port(name)),
            _ => None,
        }
    }

    #[inline]
    pub fn is_offline(&self) -> bool {
        self._stream.is_none()
    }

    /// Ensure a hardware audio input device is open and attached to an `AudioGraph` slot
    /// without restarting the output stream. Reuses an already-open slot if the device is active.
    pub fn ensure_audio_input_device(&mut self, device_name: &str) -> Result<usize, String> {
        if let Some(idx) = self.find_audio_input_slot_by_name(device_name) {
            return Ok(idx);
        }
        if self.is_offline() {
            return Err("engine is running in offline mode".to_string());
        }
        // Find a free slot in 1..MAX_AUDIO_IN_SLOTS (slot 0 is reserved for the global default).
        let free_slot = (1..self.input_slots.len())
            .find(|&i| self.input_slots[i].is_none())
            .ok_or_else(|| {
                format!("maximum of {MAX_AUDIO_IN_SLOTS} concurrent audio input devices reached")
            })?;

        let cfg = AudioConfig {
            output_device_name: None,
            input_device_name: Some(device_name.to_string()),
            sample_rate: Some(self.sample_rate),
            buffer_size: self.buffer_size,
        };
        let (stream, rx, channels, in_sr, resolved_name) =
            CpalBackend::new().start_input_stream_with_config(
                &cfg,
                self.sample_rate,
                EXT_AUDIO_IN_CAPACITY,
            )?;

        self.input_slots[free_slot] = Some(ActiveAudioInput {
            _stream: stream,
            device_name: resolved_name,
            channels,
        });
        self.send(EngineCommand::SetAudioInputSlot {
            slot: free_slot,
            rx: Some(rx),
            channels,
            sample_rate: in_sr,
        });
        Ok(free_slot)
    }

    /// Release any extra per-track audio input slots (1..N) that are no longer referenced by `project`.
    pub fn prune_unused_audio_inputs(&mut self, project: &Project) {
        for slot in 1..self.input_slots.len() {
            let Some(active) = self.input_slots[slot].as_ref() else {
                continue;
            };
            let still_used = project.tracks.iter().any(|t| {
                matches!(&t.routing.audio_in, AudioInputSource::Device(name) if name == &active.device_name)
            });
            if !still_used {
                self.send(EngineCommand::SetAudioInputSlot {
                    slot,
                    rx: None,
                    channels: 0,
                    sample_rate: self.sample_rate,
                });
                self.input_slots[slot] = None;
            }
        }
    }

    fn find_audio_input_slot_by_name(&self, name: &str) -> Option<usize> {
        self.input_slots
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|a| a.device_name == name))
    }

    /// Resolve the hardware audio input slot index for a track's [`AudioInputSource`].
    pub fn resolve_audio_in_slot(&self, source: &AudioInputSource) -> Option<usize> {
        match source {
            AudioInputSource::ExtIn => Some(0),
            AudioInputSource::Device(name) => self.find_audio_input_slot_by_name(name),
            AudioInputSource::NoInput | AudioInputSource::Track(_) => None,
        }
    }

    /// Return the channel count of the hardware input device referenced by `source`.
    pub fn input_channels_for_source(&self, source: &AudioInputSource) -> usize {
        match source {
            AudioInputSource::ExtIn => self.input_channels,
            AudioInputSource::Device(name) => self
                .find_audio_input_slot_by_name(name)
                .and_then(|idx| self.input_slots[idx].as_ref())
                .map(|a| a.channels)
                .unwrap_or(2),
            AudioInputSource::NoInput | AudioInputSource::Track(_) => 2,
        }
    }

    /// Push the full track/return/master layout, clips, mixer parameters, routing, and BPM of a [`Project`].
    pub fn sync_project(&mut self, project: &Project) {
        self.reconcile_audio_inputs(&project.tracks);
        self.send(EngineCommand::SetBpm(project.bpm));
        self.send(EngineCommand::SetBeatsPerBar(project.beats_per_bar));
        self.set_loop(
            project.loop_enabled,
            project.loop_start_beat,
            project.loop_end_beat(),
        );
        let tracks = project
            .tracks
            .iter()
            .map(|t| self.track_to_runtime_state(t))
            .collect();
        let returns = project
            .returns
            .iter()
            .map(|t| self.track_to_runtime_state(t))
            .collect();
        let master = self.track_to_runtime_state(&project.master);
        self.send(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks,
            returns,
            master,
        })));
    }

    /// Update the arrangement loop enable flag and beat boundaries on the audio thread.
    pub fn set_loop(&mut self, enabled: bool, start_beat: f64, end_beat: f64) {
        self.send(EngineCommand::SetLoop {
            enabled,
            start_beat,
            end_beat,
        });
    }

    /// Replace only a single track's clips on the audio thread without rebuilding
    /// device chains, routing plans, or other tracks.
    pub fn sync_track_clips(&mut self, track_id: TrackId, clips: &[Clip]) {
        self.send(EngineCommand::SyncTrackClips {
            track_id,
            clips: clone_clips_with_stats(clips),
        });
    }

    /// Open hardware audio input streams only when tracks actually need them
    /// (armed or `MonitorMode::In` on an external audio input) and close them when idle.
    pub fn update_audio_inputs(&mut self, project: &Project) -> Option<String> {
        self.reconcile_audio_inputs(&project.tracks)
    }

    fn reconcile_audio_inputs(&mut self, tracks: &[Track]) -> Option<String> {
        if self.is_offline() {
            return None;
        }
        let mut first_err: Option<String> = None;

        // Slot 0: global default `Ext. In`.
        let need_default = tracks.iter().any(|t| {
            track_needs_hw_audio_input(t) && matches!(t.routing.audio_in, AudioInputSource::ExtIn)
        });
        if need_default && self.input_slots[0].is_none() {
            let cfg = self.desired_audio_config.clone();
            match CpalBackend::new().start_input_stream_with_config(
                &cfg,
                self.sample_rate,
                EXT_AUDIO_IN_CAPACITY,
            ) {
                Ok((stream, rx, channels, in_sr, name)) => {
                    self.input_slots[0] = Some(ActiveAudioInput {
                        _stream: stream,
                        device_name: name.clone(),
                        channels,
                    });
                    self.input_device_name = Some(name);
                    self.input_channels = channels;
                    self.input_sample_rate = in_sr;
                    self.input_error = None;
                    self.send(EngineCommand::SetAudioInputSlot {
                        slot: 0,
                        rx: Some(rx),
                        channels,
                        sample_rate: in_sr,
                    });
                }
                Err(err) => {
                    self.input_error = Some(err.clone());
                    first_err = Some(err);
                }
            }
        } else if !need_default && self.input_slots[0].is_some() {
            self.send(EngineCommand::SetAudioInputSlot {
                slot: 0,
                rx: None,
                channels: 0,
                sample_rate: self.sample_rate,
            });
            self.input_slots[0] = None;
        }

        // Slots 1..N: per-track `Device(name)` inputs.
        for slot in 1..self.input_slots.len() {
            let Some(active) = self.input_slots[slot].as_ref() else {
                continue;
            };
            let still_needed = tracks.iter().any(|t| {
                track_needs_hw_audio_input(t)
                    && matches!(&t.routing.audio_in, AudioInputSource::Device(n) if n == &active.device_name)
            });
            if !still_needed {
                self.send(EngineCommand::SetAudioInputSlot {
                    slot,
                    rx: None,
                    channels: 0,
                    sample_rate: self.sample_rate,
                });
                self.input_slots[slot] = None;
            }
        }
        for track in tracks {
            if !track_needs_hw_audio_input(track) {
                continue;
            }
            if let AudioInputSource::Device(dev_name) = &track.routing.audio_in {
                let was_open = self.find_audio_input_slot_by_name(dev_name).is_some();
                match self.ensure_audio_input_device(dev_name) {
                    Ok(slot_idx) if !was_open => {
                        let midi_in_port = self.resolve_midi_in_port(&track.routing.midi_in);
                        let midi_out_port = self.resolve_midi_out_port(&track.routing.midi_out);
                        self.send(EngineCommand::SetTrackRouting(Box::new(
                            daw_core::SetTrackRoutingPayload {
                                track_id: track.id,
                                routing: RtTrackRouting::from(&track.routing),
                                audio_in_slot: Some(slot_idx),
                                midi_in_port,
                                midi_out_port,
                            },
                        )));
                    }
                    Ok(_) => {}
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
            }
        }

        first_err
    }

    /// Manually render a block when running in offline/headless mode.
    pub fn process_offline(&mut self, out_interleaved: &mut [f32], channels: usize) {
        if let Some(graph) = &mut self.offline_graph {
            graph.process_block(out_interleaved, channels);
        }
    }

    /// Render `seconds` of `project` from `start_beat` as interleaved stereo. Blocks the calling
    /// thread, which must not be the UI or audio thread. `devices` must already be prepared for
    /// this sample rate and block size.
    pub fn render_offline(
        project: &Project,
        devices: Vec<OfflineDevice>,
        sample_rate: u32,
        block_size: usize,
        start_beat: f64,
        seconds: f64,
    ) -> Vec<f32> {
        let mut engine = Self::start_offline(sample_rate, block_size);
        let block = engine.max_block_size;
        let mut out = vec![0.0f32; block * 2];

        engine.sync_project(project);
        for device in devices {
            engine.send(EngineCommand::InsertDevice {
                track_id: device.track_id,
                device_id: device.device_id,
                processor: device.processor,
            });
            engine.send(EngineCommand::SetDeviceBypass {
                track_id: device.track_id,
                device_id: device.device_id,
                bypassed: device.bypassed,
            });
            // Nothing else empties the command queue here, however many devices there are.
            engine.process_offline(&mut out, 2);
        }
        engine.send(EngineCommand::SetLoop {
            enabled: false,
            start_beat: 0.0,
            end_beat: 0.0,
        });
        engine.send(EngineCommand::SeekSamples(beats_to_samples(
            start_beat,
            sample_rate as f64,
            project.bpm,
        )));
        engine.send(EngineCommand::Play);

        let samples = (seconds.max(0.0) * sample_rate as f64).round() as usize * 2;
        let mut rendered = Vec::with_capacity(samples + out.len());
        while rendered.len() < samples {
            engine.process_offline(&mut out, 2);
            rendered.extend_from_slice(&out);
            engine.drain_retired();
        }
        rendered.truncate(samples);
        rendered
    }

    /// Measure how long rendering `project` takes. Plugins are not loaded.
    pub fn bench_project(
        project: &Project,
        options: AudioBenchOptions,
    ) -> Result<AudioBenchResult, String> {
        let AudioBenchOptions {
            seconds,
            block_size,
            device_work,
            threads,
            is_live,
        } = options;
        let sr = project.sample_rate.max(44_100);
        let block = block_size.max(64);
        let busy_devices = |engine: &mut Self, mut after_each: Box<dyn FnMut(&mut Self)>| {
            for track in project.tracks.iter().filter(|_| device_work > 0) {
                let mut processor = Box::new(BusyDevice::new(device_work));
                processor.prepare(engine.sample_rate as f64, engine.max_block_size);
                engine.send(EngineCommand::InsertDevice {
                    track_id: track.id,
                    device_id: DeviceId(track.id.0),
                    processor,
                });
                after_each(engine);
            }
        };

        if is_live {
            let audio_cfg = AudioConfig {
                buffer_size: Some(block as u32),
                ..Default::default()
            };
            let mut engine =
                Self::start_with_threads(&audio_cfg, &MidiConfig::default(), Some(threads))?;
            let wait = |time| std::thread::sleep(Duration::from_secs_f64(time));
            engine.sync_project(project);
            busy_devices(&mut engine, Box::new(move |_| wait(0.01)));
            engine.send(EngineCommand::Play);
            wait(0.5);
            engine.load.take();
            let t0 = Instant::now();
            wait(seconds);
            let wall_secs = t0.elapsed().as_secs_f64();
            let load = engine.load.take();
            return Ok(AudioBenchResult {
                audio_secs: wall_secs,
                wall_secs,
                cpu_percent: load.average as f64 * 100.0,
                load,
                blocks: (wall_secs * engine.sample_rate as f64) as usize / block,
                peak: 0.0,
            });
        }

        let mut engine = Self::start_offline(sr, block);
        if threads > 1 {
            let workers = Workers::start(threads, true)?;
            if let Some(graph) = &mut engine.offline_graph {
                graph.set_workers(Some(workers));
            }
        }
        engine.sync_project(project);
        let mut out = vec![0.0f32; block * 2];
        // Nothing else empties the command queue here, however many tracks there are.
        busy_devices(
            &mut engine,
            Box::new(move |engine| engine.process_offline(&mut vec![0.0; block * 2], 2)),
        );
        engine.send(EngineCommand::Play);

        let total_frames = ((seconds.max(0.1) * sr as f64).round() as usize).max(block);
        let blocks = total_frames.div_ceil(block);
        let mut peak = 0.0f32;

        // Warm up command queue & routing plan on one block before timing.
        engine.process_offline(&mut out, 2);

        let load = AudioLoad::default();
        let t0 = Instant::now();
        for _ in 0..blocks {
            let started = Instant::now();
            engine.process_offline(&mut out, 2);
            load.record(started.elapsed(), play_time(block, sr));
            for &s in &out {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
        }
        let wall_secs = t0.elapsed().as_secs_f64();
        let load = load.take();
        Ok(AudioBenchResult {
            audio_secs: (blocks * block) as f64 / sr as f64,
            wall_secs,
            cpu_percent: load.average as f64 * 100.0,
            load,
            blocks,
            peak,
        })
    }

    fn track_to_runtime_state(&self, track: &Track) -> TrackRuntimeState {
        TrackRuntimeState {
            id: track.id,
            kind: track.kind,
            volume: track.volume,
            pan: track.pan,
            muted: track.muted,
            soloed: track.soloed,
            armed: track.armed,
            routing: RtTrackRouting::from(&track.routing),
            audio_in_slot: self.resolve_audio_in_slot(&track.routing.audio_in),
            midi_in_port: self.resolve_midi_in_port(&track.routing.midi_in),
            midi_out_port: self.resolve_midi_out_port(&track.routing.midi_out),
            clips: clone_clips_with_stats(&track.clips),
            sends: track.sends.clone(),
            automation: active_automation_lanes(track),
        }
    }

    /// Push a track's current automation envelopes to the audio thread without a full
    /// `SyncTracks` rebuild (used for live envelope editing).
    pub fn sync_track_automation(&mut self, track: &Track) {
        self.send(EngineCommand::SetTrackAutomation {
            track_id: track.id,
            lanes: active_automation_lanes(track),
        });
    }
}

/// Pre-populate `SharedNotes` sorted indices on the UI thread before sending clips to the RT thread.
fn clone_clips_with_stats(clips: &[Clip]) -> Vec<Clip> {
    let mut out = clips.to_vec();
    for clip in &mut out {
        if let ClipKind::Midi(m) = &clip.kind {
            m.notes.ensure_stats();
        }
    }
    out
}

#[inline]
fn track_needs_hw_audio_input(track: &Track) -> bool {
    track.kind == TrackKind::Audio
        && (track.armed || track.routing.monitor == MonitorMode::In)
        && matches!(
            track.routing.audio_in,
            AudioInputSource::ExtIn | AudioInputSource::Device(_)
        )
}

/// Clone only the lanes that actually drive their parameter (at least one breakpoint).
fn active_automation_lanes(track: &Track) -> Vec<AutomationLane> {
    track
        .automation
        .iter()
        .filter(|l| l.is_active())
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::test_support::TestToneSynth;
    use daw_core::{ClipKind, DeviceId, MidiClip, MidiNote, TrackKind};

    #[test]
    fn offline_engine_sync_project_and_playback() {
        let mut engine = AudioEngine::start_offline(48_000, 256);
        assert!(engine.is_offline());
        assert_eq!(engine.sample_rate(), 48_000);
        assert_eq!(engine.max_block_size(), 256);

        let mut project = Project::new_default(48_000);
        let midi_track_id = project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Midi)
            .unwrap()
            .id;

        project.add_clip(
            midi_track_id,
            "Lead",
            0.0,
            4.0,
            ClipKind::Midi(MidiClip::new(vec![MidiNote {
                pitch: 60,
                velocity: 100,
                start_beat: 0.0,
                duration_beats: 2.0,
                ..Default::default()
            }])),
        );

        engine.sync_project(&project);
        engine.send(EngineCommand::InsertDevice {
            track_id: midi_track_id,
            device_id: DeviceId(1),
            processor: Box::new(TestToneSynth::new()),
        });
        engine.send(EngineCommand::Play);

        let mut out = vec![0.0f32; 256 * 2];
        engine.process_offline(&mut out, 2);

        let t = engine.transport();
        assert!(t.is_playing);
        assert_eq!(t.sample_position, 256);
        assert_eq!(t.bpm, 120.0);

        let peak = engine.meters().master_meter.left.peak;
        assert!(peak > 0.1, "expected audible synth output, got {peak}");

        // Re-syncing retires previous TrackRuntimeStates and drain_retired cleans them up.
        engine.sync_project(&project);
        engine.process_offline(&mut out, 2);
        assert!(engine.drain_retired() > 0);
    }
}
