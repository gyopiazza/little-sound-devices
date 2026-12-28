use super::*;

#[test]
fn idle_fast_path_zeroes_output_and_meters() {
    let (mut graph, _cmd_tx, _drop_rx, mut meter_rx, transport) = make_graph(48_000, 128);
    let mut out = vec![1.0f32; 256];
    graph.process_block(&mut out, 2);
    assert!(out.iter().all(|&s| s == 0.0));
    assert!(!transport.snapshot().is_playing);
    assert_eq!(meter_rx.read().master_meter.left.peak, 0.0);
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
        cut_beats: 0.0,
        color: TrackColor::PALETTE[0],
        kind: ClipKind::Audio(AudioClip::new(audio_buf, "dc.wav".into(), None)),
    };

    let midi_clip = Clip {
        id: ClipId(2),
        name: "Midi".into(),
        start_beat: 0.0,
        length_beats: 4.0,
        loop_length_beats: 4.0,
        cut_beats: 0.0,
        color: TrackColor::PALETTE[1],
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            pitch: 69, // A4 = 440Hz
            velocity: 127,
            start_beat: 0.0,
            duration_beats: 2.0,
            ..Default::default()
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
    assert!((meters.track_meters[0].1.left.peak - 0.25).abs() < 1e-4);
    assert!(meters.track_meters[1].1.left.peak > 0.4);
    assert_eq!(meters.return_meters.len(), 1);
    assert!((meters.return_meters[0].1.left.peak - 0.25).abs() < 1e-4);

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
        cut_beats: 0.0,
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
    let peak1 = meter_rx.read().track_meters[0].1.left.peak;
    assert!((peak1 - 0.8).abs() < 1e-4);

    // The next block has no clip audio: the meter starts to fall.
    graph.process_block(&mut out, 2);
    let peak2 = meter_rx.read().track_meters[0].1.left.peak;
    assert!(peak2 > 0.7 && peak2 < 0.8, "expected smoothed meter decay, got {peak2}");

    // It goes on falling when playback stops, holding the highest peak for a while.
    cmd_tx.push(EngineCommand::Stop).unwrap();
    graph.process_block(&mut out, 2);
    let level = meter_rx.read().track_meters[0].1.left;
    assert!(level.peak > 0.7 && level.peak < peak2, "{level:?} after {peak2}");
    assert_eq!(level.held, peak1);
    assert_eq!(graph.idle_zero_meter_publishes, 0);

    // At the end, silence is published 3 times and nothing after that.
    for _ in 0..5 * sr as usize / 256 {
        graph.process_block(&mut out, 2);
    }
    assert_eq!(graph.idle_zero_meter_publishes, 3);
    let meters = meter_rx.read();
    assert!(meters.master_meter.is_silent() && meters.track_meters[0].1.is_silent());
}

#[test]
fn meters_go_on_when_a_project_edit_syncs_the_tracks() {
    let (mut graph, mut cmd_tx, _drop_rx, mut meter_rx, _transport) = make_graph(48_000, 256);
    let mut loud = simple_track(TrackId(1), TrackKind::Audio);
    loud.clips.push(Clip {
        id: ClipId(1),
        name: "Hit".into(),
        start_beat: 0.0,
        length_beats: 0.01,
        loop_length_beats: 0.01,
        cut_beats: 0.0,
        color: TrackColor::PALETTE[0],
        kind: ClipKind::Audio(AudioClip::new(
            Arc::new(AudioBuffer::from_stereo(48_000, vec![0.8; 256], vec![0.8; 256])),
            "hit.wav".into(),
            None,
        )),
    });
    let sync = |tracks| {
        let payload = SyncTracksPayload { tracks, returns: Vec::new(), master: simple_master() };
        EngineCommand::SyncTracks(Box::new(payload))
    };
    let mut out = vec![0.0f32; 256 * 2];
    cmd_tx.push(sync(vec![loud.clone()])).unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();
    graph.process_block(&mut out, 2);

    // A new track takes the place of the first.
    cmd_tx.push(sync(vec![simple_track(TrackId(2), TrackKind::Audio), loud])).unwrap();
    graph.process_block(&mut out, 2);
    let meters = &meter_rx.read().track_meters;
    let held = |id| meters.iter().find(|(track, _)| *track == TrackId(id)).unwrap().1.left.held;
    assert_eq!(held(1), 0.8);
    assert_eq!(held(2), 0.0);
}
