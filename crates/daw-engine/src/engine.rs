//! High-level UI-thread facade over the lock-free real-time [`AudioGraph`] and [`CpalBackend`].

use std::sync::Arc;

use daw_core::{
    AudioBackend, AudioConfig, AudioDeviceInfo, EngineCommand, MeterSnapshot, MidiConfig,
    MidiInputSource, MidiOutputDest, Project, Track, TrackRuntimeState, TransportSnapshot,
};

use crate::backend::{CpalBackend, DEFAULT_MAX_BLOCK_SIZE};
use crate::graph::{create_meter_triple_buffer, AudioGraph, RetiredResource, SharedTransport};
use crate::midi::{list_midi_input_ports, list_midi_output_ports, MidiRuntime};

const CMD_QUEUE_CAPACITY: usize = 512;
const DROP_QUEUE_CAPACITY: usize = 1024;
const EXT_AUDIO_IN_CAPACITY: usize = 65_536;
const MIDI_QUEUE_CAPACITY: usize = 512;

/// UI-thread handle to the running audio engine.
pub struct AudioEngine {
    _stream: Option<cpal::Stream>,
    _input_stream: Option<cpal::Stream>,
    midi_runtime: Option<MidiRuntime>,
    offline_graph: Option<AudioGraph>,
    cmd_tx: rtrb::Producer<EngineCommand>,
    drop_rx: rtrb::Consumer<RetiredResource>,
    meter_rx: triple_buffer::Output<MeterSnapshot>,
    transport: Arc<SharedTransport>,
    sample_rate: u32,
    max_block_size: usize,
    buffer_size: Option<u32>,
    device_name: String,
    input_device_name: Option<String>,
    input_channels: usize,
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
            device_name: None,
            input_device_name: None,
            sample_rate: sample_rate_hint,
            buffer_size: None,
        };
        match Self::start_with_configs(&cfg, &MidiConfig::default()) {
            Ok(engine) => Ok(engine),
            Err(_) => Ok(Self::start_offline(sample_rate_hint.unwrap_or(48_000).max(1), 512)),
        }
    }

    /// Start the audio engine with explicit audio settings (default MIDI config).
    pub fn start_with_config(audio_cfg: &AudioConfig) -> Result<Self, String> {
        Self::start_with_configs(audio_cfg, &MidiConfig::default())
    }

    /// Start the audio engine with explicit audio & MIDI settings.
    pub fn start_with_configs(
        audio_cfg: &AudioConfig,
        midi_cfg: &MidiConfig,
    ) -> Result<Self, String> {
        let backend = CpalBackend::new();
        let initial_sr = audio_cfg
            .sample_rate
            .or_else(|| backend.probe_default_output().map(|(_, sr)| sr))
            .unwrap_or(48_000)
            .max(1);
        let initial_max_block = audio_cfg
            .buffer_size
            .map(|b| (b as usize).max(DEFAULT_MAX_BLOCK_SIZE))
            .unwrap_or(DEFAULT_MAX_BLOCK_SIZE);

        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(CMD_QUEUE_CAPACITY);
        let (drop_tx, drop_rx) = rtrb::RingBuffer::new(DROP_QUEUE_CAPACITY);
        let (meter_tx, meter_rx) = create_meter_triple_buffer();
        let transport = Arc::new(SharedTransport::new(initial_sr, 120.0));

        let mut graph = AudioGraph::new(
            initial_sr,
            initial_max_block,
            cmd_rx,
            drop_tx,
            meter_tx,
            transport.clone(),
        );

        // Attach external MIDI I/O ring buffers
        let (midi_in_tx, midi_in_rx) = rtrb::RingBuffer::new(MIDI_QUEUE_CAPACITY);
        let (midi_out_tx, midi_out_rx) = rtrb::RingBuffer::new(MIDI_QUEUE_CAPACITY);
        graph.set_midi_io(midi_in_rx, midi_out_tx);
        let midi_runtime = MidiRuntime::open(midi_cfg, midi_in_tx, midi_out_rx);

        // Best-effort hardware audio input stream (never blocks output if unavailable/denied)
        let (ext_in_tx, ext_in_rx) = rtrb::RingBuffer::new(EXT_AUDIO_IN_CAPACITY);
        let (input_stream, input_channels, input_device_name) =
            match backend.start_input_stream_with_config(audio_cfg, ext_in_tx) {
                Ok((stream, ch, name)) => {
                    graph.set_audio_input(ext_in_rx, ch);
                    (Some(stream), ch, Some(name))
                }
                Err(_) => (None, 0, None),
            };

        let output_channels = backend
            .list_output_devices()
            .into_iter()
            .find(|d| match &audio_cfg.device_name {
                Some(name) => &d.name == name,
                None => d.is_default,
            })
            .map(|d| d.channels as usize)
            .unwrap_or(2);

        let (stream, actual_sr, max_block_size, resolved_name, applied_buf) =
            backend.start_output_stream_with_config(audio_cfg, move |data, channels| {
                graph.process_block(data, channels);
            })?;

        Ok(Self {
            _stream: Some(stream),
            _input_stream: input_stream,
            midi_runtime: Some(midi_runtime),
            offline_graph: None,
            cmd_tx,
            drop_rx,
            meter_rx,
            transport,
            sample_rate: actual_sr,
            max_block_size,
            buffer_size: applied_buf,
            device_name: resolved_name,
            input_device_name,
            input_channels,
            output_channels,
        })
    }

    /// Start the engine in deterministic offline/headless mode (no hardware audio stream).
    pub fn start_offline(sample_rate: u32, max_block_size: usize) -> Self {
        let sr = sample_rate.max(1);
        let block = max_block_size.max(64);
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(CMD_QUEUE_CAPACITY);
        let (drop_tx, drop_rx) = rtrb::RingBuffer::new(DROP_QUEUE_CAPACITY);
        let (meter_tx, meter_rx) = create_meter_triple_buffer();
        let transport = Arc::new(SharedTransport::new(sr, 120.0));
        let graph = AudioGraph::new(sr, block, cmd_rx, drop_tx, meter_tx, transport.clone());

        Self {
            _stream: None,
            _input_stream: None,
            midi_runtime: None,
            offline_graph: Some(graph),
            cmd_tx,
            drop_rx,
            meter_rx,
            transport,
            sample_rate: sr,
            max_block_size: block,
            buffer_size: Some(block as u32),
            device_name: "Offline (Headless)".to_string(),
            input_device_name: None,
            input_channels: 2,
            output_channels: 2,
        }
    }

    /// Push a lock-free command to the audio thread and drain any retired resources.
    pub fn send(&mut self, cmd: EngineCommand) {
        self.drain_retired();
        let _ = self.cmd_tx.push(cmd);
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

    /// Read the latest peak meter snapshot via lock-free triple buffer.
    #[inline]
    pub fn meters(&mut self) -> &MeterSnapshot {
        self.meter_rx.read()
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
    pub fn device_name(&self) -> &str {
        &self.device_name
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
    pub fn output_channels(&self) -> usize {
        self.output_channels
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

    /// Push the full track/return/master layout, clips, mixer parameters, routing, and BPM of a [`Project`].
    pub fn sync_project(&mut self, project: &Project) {
        self.send(EngineCommand::SetBpm(project.bpm));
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
        self.send(EngineCommand::SyncTracks {
            tracks,
            returns,
            master,
        });
    }

    /// Manually render a block when running in offline/headless mode.
    pub fn process_offline(&mut self, out_interleaved: &mut [f32], channels: usize) {
        if let Some(graph) = &mut self.offline_graph {
            graph.process_block(out_interleaved, channels);
        }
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
            routing: track.routing.clone(),
            midi_in_port: self.resolve_midi_in_port(&track.routing.midi_in),
            midi_out_port: self.resolve_midi_out_port(&track.routing.midi_out),
            clips: track.clips.clone(),
            sends: track.sends.clone(),
        }
    }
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
            ClipKind::Midi(MidiClip {
                notes: vec![MidiNote {
                    pitch: 60,
                    velocity: 100,
                    start_beat: 0.0,
                    duration_beats: 2.0,
                }],
            }),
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

        let peak = engine.meters().master_meter.left;
        assert!(peak > 0.1, "expected audible synth output, got {peak}");

        // Re-syncing retires previous TrackRuntimeStates and drain_retired cleans them up.
        engine.sync_project(&project);
        engine.process_offline(&mut out, 2);
        assert!(engine.drain_retired() > 0);
    }
}
