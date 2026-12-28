use super::*;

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
        cut_beats: 0.0,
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
        cut_beats: 0.0,
        color: TrackColor::PALETTE[0],
        kind: ClipKind::Audio(AudioClip::new(audio_buf, "loop.wav".into(), None)),
    };

    let midi_clip = Clip {
        id: ClipId(2),
        name: "LoopMidi".into(),
        start_beat: 0.0,
        length_beats: 0.5,
        loop_length_beats: 0.25,
        cut_beats: 0.0,
        color: TrackColor::PALETTE[1],
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            pitch: 69,
            velocity: 100,
            start_beat: 0.0,
            duration_beats: 0.125,
            ..Default::default()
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
        cut_beats: 0.0,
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
        cut_beats: 0.0,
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
        cut_beats: 0.0,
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
        ..Default::default()
    });
    // Add 500 dense short notes unsorted
    for i in (0..500).rev() {
        notes.push(MidiNote {
            pitch: 60 + (i % 12) as u8,
            velocity: 90,
            start_beat: (i as f64) * 0.015,
            duration_beats: 0.01,
            ..Default::default()
        });
    }
    let mut track = TrackNode::new(TrackRuntimeState {
        clips: vec![Clip {
            id: ClipId(1),
            name: "Dense".into(),
            start_beat: 0.0,
            length_beats: 32.0,
            loop_length_beats: 8.0,
            cut_beats: 0.0,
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
fn midi_clip_region_offset_plays_only_active_region_and_loops_cleanly() {
    let sr = 48_000.0;
    let bpm = 120.0; // 0.5s = 24_000 samples per beat
    let mut midi = MidiClip::new(vec![
        MidiNote {
            pitch: 60, // before region [2.0, 4.0) -> must not play
            velocity: 100,
            start_beat: 0.0,
            duration_beats: 0.5,
            ..Default::default()
        },
        MidiNote {
            pitch: 64, // at region start (2.0) -> plays at beat 0.0 and beat 2.0 (loop)
            velocity: 100,
            start_beat: 2.0,
            duration_beats: 0.5,
            ..Default::default()
        },
        MidiNote {
            pitch: 67, // at region end (4.0) -> must not play
            velocity: 100,
            start_beat: 4.0,
            duration_beats: 0.5,
            ..Default::default()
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
            cut_beats: 0.0,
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
            ..Default::default()
        },
        MidiNote {
            pitch: 64,
            velocity: 100,
            start_beat: 0.0,
            duration_beats: 0.5,
            ..Default::default() // always triggers
        },
        MidiNote {
            pitch: 67,
            velocity: 100,
            start_beat: 0.0,
            duration_beats: 0.5,
            probability: 0.5, // ~50% triggers across 64 loops
            ..Default::default()
        },
    ]);

    let track_state = TrackRuntimeState {
        clips: vec![Clip {
            id: ClipId(7),
            name: "Prob".into(),
            start_beat: 0.0,
            length_beats: 64.0,
            loop_length_beats: 1.0,
            cut_beats: 0.0,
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
        cut_beats: 0.0,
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

/// What is left of a clip that was cut sounds as it did in the whole clip, with and without
/// resampling, and repeats go on where they were.
#[test]
fn cut_audio_clips_sound_like_the_whole_clip() {
    for sample_rate in [48_000, 44_100] {
        let ramp: Vec<f32> = (0..1000).map(|i| i as f32 * 0.001).collect();
        let buffer = Arc::new(AudioBuffer::from_stereo(sample_rate, ramp.clone(), ramp));
        let mut audio = AudioClip::new(buffer, "loop.wav".into(), None);
        audio.offset_secs = 100.0 / 48_000.0;
        // At 120 BPM, 0.125 beats are 3000 samples and the region has 1500.
        let whole = Clip {
            id: ClipId(1),
            name: "Loop".into(),
            start_beat: 0.0625,
            length_beats: 0.25,
            loop_length_beats: 0.0625,
            cut_beats: 0.0,
            color: TrackColor::PALETTE[0],
            kind: ClipKind::Audio(audio),
        };
        let render = |clip: &Clip| {
            let (mut l, mut r) = (vec![0.0f32; 9_000], vec![0.0f32; 9_000]);
            for (i, (l, r)) in l.chunks_mut(512).zip(r.chunks_mut(512)).enumerate() {
                let start = i as u64 * 512;
                let end = start + l.len() as u64;
                mix_audio_clips(&[clip.clone()], l, r, &mut true, start, end, 48_000, 120.0);
            }
            l
        };
        let expected = render(&whole);
        assert!(expected.iter().any(|s| *s > 0.0));
        // The third pass, from its middle to the middle of the fourth: samples 5250 to 6750.
        let mut cut = whole.clone();
        cut.cut_to(0.15625, 0.21875);
        assert_eq!(cut.cut_beats, 0.03125);
        for (i, (got, whole)) in render(&cut).iter().zip(&expected).enumerate() {
            let want = if (5_250..6_750).contains(&i) { *whole } else { 0.0 };
            assert!((got - want).abs() < 1e-5, "sample {i} at {sample_rate}: {got}, not {want}");
        }
    }
}

/// Notes of a cut clip play when they did in the whole clip. Of one that the cut goes through, the
/// rest is heard.
#[test]
fn cut_midi_clips_play_notes_when_the_whole_clip_does() {
    const BEAT: u64 = 24_000;
    let midi = MidiClip::new(vec![
        MidiNote::new(60, 100, 0.0, 0.5),
        MidiNote::new(64, 100, 1.0, 1.0),
        MidiNote::new(67, 100, 3.0, 0.5),
    ]);
    // Three passes from beat 1.
    let mut clip = Clip {
        id: ClipId(1),
        name: "Loop".into(),
        start_beat: 1.0,
        length_beats: 12.0,
        loop_length_beats: 4.0,
        cut_beats: 0.0,
        color: TrackColor::PALETTE[0],
        kind: ClipKind::Midi(midi),
    };
    // From the middle of the second note of the second pass into the third pass.
    clip.cut_to(5.5, 9.5);
    let track = TrackRuntimeState { clips: vec![clip], ..simple_track(TrackId(1), TrackKind::Midi) };
    let mut track = TrackNode::new(track);
    let mut played = Vec::new();
    let mut events = Vec::with_capacity(64);
    for start in (0..14 * BEAT).step_by(500) {
        events.clear();
        collect_midi_events(&mut track, &mut events, start, start + 500, 48_000.0, 120.0, 1);
        for event in &events {
            let beat = (start + event.sample_offset as u64) as f64 / BEAT as f64;
            match event.kind {
                MidiEventKind::NoteOn { note, .. } => played.push((beat, note, true)),
                MidiEventKind::NoteOff { note, .. } => played.push((beat, note, false)),
                _ => {}
            }
        }
    }
    let expected = [
        (6.5, 64, true),
        (7.0, 64, false),
        (8.0, 67, true),
        (8.5, 67, false),
        (9.0, 60, true),
        (9.5, 60, false),
        (10.0, 64, true),
        (10.5, 64, false),
    ];
    assert_eq!(played, expected);
}

/// Wherever the start of a clip is cut, it ends with its region: rounding adds no sample and no
/// note of another pass.
#[test]
fn cut_clips_end_with_their_region() {
    // Loud only where the region starts, where a note starts too.
    let mut samples = vec![0.0f32; 60_000];
    samples[0] = 1.0;
    let buffer = Arc::new(AudioBuffer::from_stereo(48_000, samples.clone(), samples));
    let audio = ClipKind::Audio(AudioClip::new(buffer, "click.wav".into(), None));
    let midi = ClipKind::Midi(MidiClip::new(vec![MidiNote::new(60, 100, 0.0, 0.01)]));
    let mut events = Vec::with_capacity(64);
    for i in 1..500 {
        let mut clip = Clip {
            id: ClipId(1),
            name: "Clip".into(),
            start_beat: i as f64 / 7.0,
            length_beats: 1.1,
            loop_length_beats: 1.1,
            cut_beats: 0.0,
            color: TrackColor::PALETTE[0],
            kind: audio.clone(),
        };
        clip.cut_to(0.02 + i as f64 / 503.0, 1.1);
        let from = beats_to_samples(clip.start_beat, 48_000.0, 133.0);
        let to = from + 48_000;
        let (mut l, mut r) = (vec![0.0f32; 48_000], vec![0.0f32; 48_000]);
        mix_audio_clips(&[clip.clone()], &mut l, &mut r, &mut true, from, to, 48_000, 133.0);
        assert!(l.iter().all(|s| *s == 0.0), "cut at {}", clip.cut_beats);

        clip.kind = midi.clone();
        let cut = clip.cut_beats;
        let track = TrackRuntimeState { clips: vec![clip], ..simple_track(TrackId(1), TrackKind::Midi) };
        events.clear();
        collect_midi_events(&mut TrackNode::new(track), &mut events, from, to, 48_000.0, 133.0, 1);
        assert!(events.is_empty(), "cut at {cut}");
    }
}
