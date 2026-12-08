//! High-level UI-thread facade over the lock-free real-time [`AudioGraph`] and [`CpalBackend`].

use std::sync::Arc;

use daw_core::{
    AudioBackend, EngineCommand, MeterSnapshot, Project, Track, TrackRuntimeState,
    TransportSnapshot,
};

use crate::backend::{CpalBackend, DEFAULT_MAX_BLOCK_SIZE};
use crate::graph::{create_meter_triple_buffer, AudioGraph, RetiredResource, SharedTransport};

const CMD_QUEUE_CAPACITY: usize = 512;
const DROP_QUEUE_CAPACITY: usize = 1024;

/// UI-thread handle to the running audio engine.
pub struct AudioEngine {
    _stream: Option<cpal::Stream>,
    offline_graph: Option<AudioGraph>,
    cmd_tx: rtrb::Producer<EngineCommand>,
    drop_rx: rtrb::Consumer<RetiredResource>,
    meter_rx: triple_buffer::Output<MeterSnapshot>,
    transport: Arc<SharedTransport>,
    sample_rate: u32,
    max_block_size: usize,
    device_name: String,
}

impl AudioEngine {
    /// Start the audio engine on the default output device, falling back gracefully
    /// to offline/headless mode if no audio output device is available.
    pub fn start(sample_rate_hint: Option<u32>) -> Result<Self, String> {
        let backend = CpalBackend::new();
        let fallback_sr = sample_rate_hint.unwrap_or(48_000).max(1);

        if let Some((probed_name, probed_sr)) = backend.probe_default_output() {
            let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(CMD_QUEUE_CAPACITY);
            let (drop_tx, drop_rx) = rtrb::RingBuffer::new(DROP_QUEUE_CAPACITY);
            let (meter_tx, meter_rx) = create_meter_triple_buffer();
            let transport = Arc::new(SharedTransport::new(probed_sr, 120.0));

            let mut graph = AudioGraph::new(
                probed_sr,
                DEFAULT_MAX_BLOCK_SIZE,
                cmd_rx,
                drop_tx,
                meter_tx,
                transport.clone(),
            );

            match backend.start_output_stream(None, move |data, channels| {
                graph.process_block(data, channels);
            }) {
                Ok((stream, actual_sr, max_block_size)) => {
                    return Ok(Self {
                        _stream: Some(stream),
                        offline_graph: None,
                        cmd_tx,
                        drop_rx,
                        meter_rx,
                        transport,
                        sample_rate: actual_sr,
                        max_block_size,
                        device_name: probed_name,
                    });
                }
                Err(_) => {
                    // Fall through to offline/headless mode below.
                }
            }
        }

        Ok(Self::start_offline(fallback_sr, 512))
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
            offline_graph: Some(graph),
            cmd_tx,
            drop_rx,
            meter_rx,
            transport,
            sample_rate: sr,
            max_block_size: block,
            device_name: "Offline (Headless)".to_string(),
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
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    #[inline]
    pub fn is_offline(&self) -> bool {
        self._stream.is_none()
    }

    /// Push the full track/return/master layout, clips, mixer parameters, and BPM of a [`Project`].
    pub fn sync_project(&mut self, project: &Project) {
        self.send(EngineCommand::SetBpm(project.bpm));
        self.send(EngineCommand::SyncTracks {
            tracks: project.tracks.iter().map(track_to_runtime_state).collect(),
            returns: project.returns.iter().map(track_to_runtime_state).collect(),
            master: track_to_runtime_state(&project.master),
        });
    }

    /// Manually render a block when running in offline/headless mode.
    pub fn process_offline(&mut self, out_interleaved: &mut [f32], channels: usize) {
        if let Some(graph) = &mut self.offline_graph {
            graph.process_block(out_interleaved, channels);
        }
    }
}

fn track_to_runtime_state(track: &Track) -> TrackRuntimeState {
    TrackRuntimeState {
        id: track.id,
        kind: track.kind,
        volume: track.volume,
        pan: track.pan,
        muted: track.muted,
        soloed: track.soloed,
        clips: track.clips.clone(),
        sends: track.sends.clone(),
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
