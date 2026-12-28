mod automation;
mod clips;
mod devices;
mod mix;
mod mpe;
mod random_projects;
mod routing;
mod transport;

use super::test_support::{GainDevice, TestToneSynth};
use super::*;
use daw_core::{
    AudioBuffer, AudioClip, AutomationLane, Clip, ClipId, MidiClip, MidiNote, SendLevel,
    SyncTracksPayload, TrackColor,
};

fn dc_audio_clip(level: f32, frames: usize, sr: u32) -> Clip {
    Clip {
        id: ClipId(900),
        name: "DC".into(),
        start_beat: 0.0,
        length_beats: 64.0,
        loop_length_beats: 64.0,
        cut_beats: 0.0,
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
