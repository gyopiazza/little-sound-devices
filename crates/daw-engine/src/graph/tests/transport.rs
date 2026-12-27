use super::*;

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
            cut_beats: 0.0,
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
    assert_eq!(meter_rx.read().master_meter.left.peak, 0.0);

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
            cut_beats: 0.0,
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
