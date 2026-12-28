use super::*;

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
        cut_beats: 0.0,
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
        cut_beats: 0.0,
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
        cut_beats: 0.0,
        color: TrackColor::PALETTE[0],
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            pitch: 60,
            velocity: 100,
            start_beat: 0.0,
            duration_beats: 2.0,
            ..Default::default()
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
        .map(|(_, m)| m.left.peak)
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
fn transitive_solo_pruning_keeps_upstream_chain_and_prunes_unrelated_pair() {
    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, mut meter_rx, _transport) = make_graph(sr, 256);

    let make_const_clip = |val: f32| Clip {
        id: ClipId(1),
        name: "Tone".into(),
        start_beat: 0.0,
        length_beats: 4.0,
        loop_length_beats: 4.0,
        cut_beats: 0.0,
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

    // The meters of T4 and T5, which are unrelated, fall to 0 after the ramp.
    for _ in 0..5 * sr as usize / 256 {
        graph.process_block(&mut out, 2);
    }
    let meters = meter_rx.read();
    let t4_peak = meters
        .track_meters
        .iter()
        .find(|(id, _)| *id == TrackId(4))
        .map(|(_, m)| m.left.peak)
        .unwrap_or(-1.0);
    let t5_peak = meters
        .track_meters
        .iter()
        .find(|(id, _)| *id == TrackId(5))
        .map(|(_, m)| m.left.peak)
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
        cut_beats: 0.0,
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
    assert!((graph.track_buses.post_mixer.left.slice(1, 1)[0] - 0.2).abs() < 1e-4);
    assert!((graph.track_buses.post_mixer.left.slice(2, 1)[0] - 0.4).abs() < 1e-4);
    assert!(graph.track_buses.post_mixer.left.slice(3, 1)[0].abs() < 1e-5);

    // Unmute source -> Post Mixer ramps up to 0.4 * 0.5 = 0.2
    cmd_tx
        .push(EngineCommand::SetMute {
            track_id: TrackId(10),
            muted: false,
        })
        .unwrap();
    graph.process_block(&mut out, 2);
    assert!((graph.track_buses.post_mixer.left.slice(3, 256)[255] - 0.2).abs() < 1e-4);
}

#[test]
fn midi_sent_to_a_muted_track_is_not_played_once_it_is_unmuted() {
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(48_000, 128);
    let (_midi_in_tx, midi_in_rx) = rtrb::RingBuffer::new(64);
    let (midi_out_tx, mut midi_out_rx) = rtrb::RingBuffer::new(64);
    graph.set_midi_io(midi_in_rx, midi_out_tx);

    let (src_id, dest_id) = (TrackId(10), TrackId(20));
    let mut src = simple_track(src_id, TrackKind::Midi);
    src.routing.midi_out = RtMidiOutputDest::Track(dest_id);
    let note = |id, pitch, start_beat| Clip {
        id: ClipId(id),
        name: "Note".into(),
        start_beat,
        length_beats: 0.02,
        loop_length_beats: 0.02,
        cut_beats: 0.0,
        color: TrackColor::PALETTE[0],
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote::new(pitch, 100, 0.0, 0.01)])),
    };
    // One while the destination is muted, and one after: 1 beat is 24,000 samples.
    src.clips = vec![note(1, 60, 0.0), note(2, 72, 1.0)];
    let mut dest = simple_track(dest_id, TrackKind::Midi);
    dest.muted = true;
    dest.routing.midi_out = RtMidiOutputDest::Device;
    dest.midi_out_port = Some(0);

    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![src, dest],
            returns: Vec::new(),
            master: simple_master(),
        })))
        .unwrap();
    // Played on the keyboard of the piano roll.
    cmd_tx
        .push(EngineCommand::LiveMidiEvent {
            track_id: dest_id,
            event: MidiEventKind::NoteOn { channel: 0, note: 48, velocity: 100 },
        })
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();

    let mut out = vec![0.0f32; 128 * 2];
    for _ in 0..20 {
        graph.process_block(&mut out, 2);
    }
    cmd_tx
        .push(EngineCommand::SetMute { track_id: dest_id, muted: false })
        .unwrap();
    for _ in 0..200 {
        graph.process_block(&mut out, 2);
    }

    let mut notes = Vec::new();
    while let Ok(sent) = midi_out_rx.pop() {
        if let MidiEventKind::NoteOn { note, .. } = sent.event {
            notes.push(note);
        }
    }
    assert_eq!(notes, [72]);
}
