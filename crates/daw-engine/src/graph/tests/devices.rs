use super::*;

#[test]
fn devices_are_told_the_time_signature_and_the_loop() {
    struct ContextProbe(Arc<parking_lot::Mutex<ProcessContext>>);
    impl AudioProcessor for ContextProbe {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _: &mut [f32],
            _: &mut [f32],
            _: &[MidiEvent],
            _: &mut MidiBuffer,
            context: &ProcessContext,
        ) {
            *self.0.lock() = *context;
        }
    }

    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(48_000, 128);
    let seen = Arc::new(parking_lot::Mutex::new(ProcessContext::default()));
    for command in [
        EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![simple_track(TrackId(2), TrackKind::Audio)],
            returns: Vec::new(),
            master: simple_master(),
        })),
        EngineCommand::InsertDevice {
            track_id: TrackId(2),
            device_id: DeviceId(40),
            processor: Box::new(ContextProbe(Arc::clone(&seen))),
        },
        EngineCommand::SetBpm(120.0),
        EngineCommand::SetBeatsPerBar(3),
        EngineCommand::SetLoop {
            enabled: true,
            start_beat: 3.0,
            end_beat: 9.0,
        },
        EngineCommand::SeekSamples(96_000),
        EngineCommand::Play,
    ] {
        assert!(cmd_tx.push(command).is_ok());
    }
    graph.process_block(&mut [0.0; 256], 2);

    let context = *seen.lock();
    assert!(context.is_playing);
    assert_eq!(context.position_beats(), 4.0);
    assert_eq!(context.bar(), (1, 3.0));
    assert_eq!(context.loop_beats, Some((3.0, 9.0)));
}

#[test]
fn devices_move_within_their_chain() {
    let mut chain = DeviceChain::new();
    for id in 1..=4 {
        chain.insert(DeviceNode::new(DeviceId(id), Box::new(GainDevice { gain: 1.0 })));
    }
    let ids = |chain: &DeviceChain| -> Vec<u64> {
        chain.slots.iter().flatten().map(|d| d.id.0).collect()
    };
    chain.move_to(DeviceId(4), 1);
    assert_eq!(ids(&chain), [1, 4, 2, 3]);
    chain.move_to(DeviceId(1), 2);
    assert_eq!(ids(&chain), [4, 2, 1, 3]);
    chain.move_to(DeviceId(4), 99);
    assert_eq!(ids(&chain), [2, 1, 3, 4]);
    chain.move_to(DeviceId(9), 0);
    assert_eq!(ids(&chain), [2, 1, 3, 4]);
}

#[test]
fn post_fx_mute_keeps_synth_running_and_ramps_click_free() {
    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 256);

    // MIDI track starts MUTED with a long note starting at beat 0.
    let mut midi_t = simple_track(TrackId(10), TrackKind::Midi);
    midi_t.muted = true;
    midi_t.clips.push(Clip {
        id: ClipId(1),
        name: "Pad".into(),
        start_beat: 0.0,
        length_beats: 4.0,
        loop_length_beats: 4.0,
        cut_beats: 0.0,
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            pitch: 60,
            velocity: 100,
            start_beat: 0.0,
            duration_beats: 4.0,
            ..Default::default()
        }])),
    });

    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![midi_t],
            returns: Vec::new(),
            master: simple_master(),
        })))
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(10),
            device_id: DeviceId(1),
            processor: Box::new(test_support::TestToneSynth::new()),
        })
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();

    // Block 1: muted -> NoteOn at beat 0 still feeds the synth, output is silent.
    let mut out = vec![0.0f32; 256 * 2];
    graph.process_block(&mut out, 2);
    assert!(out.iter().all(|&s| s.abs() < 1e-6));

    // Block 2: unmute mid-note -> synth is ALREADY sounding and ramps in smoothly over 5ms (240 samples)!
    cmd_tx
        .push(EngineCommand::SetMute {
            track_id: TrackId(10),
            muted: false,
        })
        .unwrap();
    graph.process_block(&mut out, 2);

    // First sample should be near 0 (click-free ramp start), last sample should be full level!
    assert!(
        out[0].abs() < 0.02,
        "expected click-free ramp start near 0, got {}",
        out[0]
    );
    let tail_peak = out[240 * 2..]
        .iter()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    assert!(
        tail_peak > 0.1,
        "expected synth pad already sounding seamlessly after unmute, got {tail_peak}"
    );
}

#[test]
fn midi_effects_chain_in_series_with_passthrough_bypass_and_suppression() {
    use std::sync::Mutex;

    /// MIDI effect that transposes every NoteOn/NoteOff by `semitones` (replaces MIDI stream).
    struct TransposeFx {
        semitones: i8,
    }
    impl AudioProcessor for TransposeFx {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            midi_in: &[MidiEvent],
            midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            midi_out.mark_replaced();
            for ev in midi_in {
                let kind = match ev.kind {
                    MidiEventKind::NoteOn {
                        channel,
                        note,
                        velocity,
                    } => MidiEventKind::NoteOn {
                        channel,
                        note: (note as i16 + self.semitones as i16).clamp(0, 127) as u8,
                        velocity,
                    },
                    MidiEventKind::NoteOff {
                        channel,
                        note,
                        velocity,
                    } => MidiEventKind::NoteOff {
                        channel,
                        note: (note as i16 + self.semitones as i16).clamp(0, 127) as u8,
                        velocity,
                    },
                    other => other,
                };
                midi_out.push(MidiEvent {
                    sample_offset: ev.sample_offset,
                    kind,
                });
            }
        }
    }

    /// MIDI effect that duplicates each NoteOn into root + interval (like a simple chord/arp step).
    struct IntervalFx {
        interval: i8,
    }
    impl AudioProcessor for IntervalFx {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            midi_in: &[MidiEvent],
            midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            midi_out.mark_replaced();
            for ev in midi_in {
                midi_out.push(*ev);
                if let MidiEventKind::NoteOn {
                    channel,
                    note,
                    velocity,
                } = ev.kind
                {
                    midi_out.push(MidiEvent {
                        sample_offset: ev.sample_offset,
                        kind: MidiEventKind::NoteOn {
                            channel,
                            note: (note as i16 + self.interval as i16).clamp(0, 127) as u8,
                            velocity,
                        },
                    });
                }
            }
        }
    }

    /// MIDI effect that swallows input MIDI (like an arpeggiator holding between steps).
    struct SuppressFx;
    impl AudioProcessor for SuppressFx {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            _midi_in: &[MidiEvent],
            midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            midi_out.mark_replaced();
        }
    }

    /// Captures every MidiEvent it receives.
    struct MidiProbe(Arc<Mutex<Vec<MidiEvent>>>);
    impl AudioProcessor for MidiProbe {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            midi_in: &[MidiEvent],
            _midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            self.0.lock().unwrap().extend_from_slice(midi_in);
        }
    }

    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
    let received = Arc::new(Mutex::new(Vec::<MidiEvent>::new()));

    let mut track = simple_track(TrackId(1), TrackKind::Midi);
    track.clips.push(Clip {
        id: ClipId(1),
        name: "C4".into(),
        start_beat: 0.0,
        length_beats: 1.0,
        loop_length_beats: 1.0,
        cut_beats: 0.0,
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            pitch: 60,
            start_beat: 0.0,
            duration_beats: 0.5,
            velocity: 100,
            ..Default::default()
        }])),
    });
    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![track],
            returns: vec![],
            master: simple_track(TrackId(0), TrackKind::Master),
        })))
        .unwrap();

    // Chain: Transpose(+12) -> pure audio GainFx(pass-through) -> Interval(+7) -> MidiProbe
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(1),
            processor: Box::new(TransposeFx { semitones: 12 }),
        })
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(2),
            processor: Box::new(GainDevice { gain: 1.0 }),
        })
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(3),
            processor: Box::new(IntervalFx { interval: 7 }),
        })
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(4),
            processor: Box::new(MidiProbe(Arc::clone(&received))),
        })
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();

    let mut out = vec![0.0f32; 256];
    graph.process_block(&mut out, 2);

    // Input C4 (60) -> +12 => 72 -> pass-through -> +0/+7 => [72, 79]. Raw 60 must NOT leak.
    let pitches: Vec<u8> = received
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e.kind {
            MidiEventKind::NoteOn { note, .. } => Some(note),
            _ => None,
        })
        .collect();
    assert_eq!(pitches, vec![72, 79]);

    // Stopping must flush AllNotesOff (CC 123) through upstream MIDI FX to the downstream probe.
    received.lock().unwrap().clear();
    cmd_tx.push(EngineCommand::Stop).unwrap();
    graph.process_block(&mut out, 2);
    assert!(
        received.lock().unwrap().iter().any(|e| matches!(
            e.kind,
            MidiEventKind::ControlChange { controller: 123, .. }
        )),
        "Stop must still deliver CC 123 (All Notes Off) past upstream MIDI FX"
    );

    // Bypass TransposeFx -> SeekSamples(0) + Play -> probe should receive [60, 67].
    received.lock().unwrap().clear();
    cmd_tx
        .push(EngineCommand::SetDeviceBypass {
            track_id: TrackId(1),
            device_id: DeviceId(1),
            bypassed: true,
        })
        .unwrap();
    cmd_tx.push(EngineCommand::SeekSamples(0)).unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();
    graph.process_block(&mut out, 2);
    let bypassed_pitches: Vec<u8> = received
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e.kind {
            MidiEventKind::NoteOn { note, .. } => Some(note),
            _ => None,
        })
        .collect();
    assert_eq!(bypassed_pitches, vec![60, 67]);

    // SuppressFx replaces MIDI stream with empty -> downstream probe receives 0 NoteOns.
    let (mut graph2, mut cmd_tx2, _d2, _m2, _t2) = make_graph(sr, 128);
    let received2 = Arc::new(Mutex::new(Vec::<MidiEvent>::new()));
    cmd_tx2
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![simple_track(TrackId(1), TrackKind::Midi)],
            returns: vec![],
            master: simple_track(TrackId(0), TrackKind::Master),
        })))
        .unwrap();
    cmd_tx2
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(10),
            processor: Box::new(SuppressFx),
        })
        .unwrap();
    cmd_tx2
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(11),
            processor: Box::new(MidiProbe(Arc::clone(&received2))),
        })
        .unwrap();
    cmd_tx2
        .push(EngineCommand::LiveMidiEvent {
            track_id: TrackId(1),
            event: MidiEventKind::NoteOn {
                channel: 0,
                note: 60,
                velocity: 100,
            },
        })
        .unwrap();
    graph2.process_block(&mut out, 2);
    assert!(
        received2.lock().unwrap().is_empty(),
        "MIDI FX that replaces stream with 0 events must suppress raw input"
    );
}

#[test]
fn midi_routing_forwards_post_midi_fx_events() {
    use std::sync::Mutex;

    struct AddOctaveFx;
    impl AudioProcessor for AddOctaveFx {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            midi_in: &[MidiEvent],
            midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            midi_out.mark_replaced();
            for ev in midi_in {
                if let MidiEventKind::NoteOn {
                    channel,
                    note,
                    velocity,
                } = ev.kind
                {
                    midi_out.push(MidiEvent {
                        sample_offset: ev.sample_offset,
                        kind: MidiEventKind::NoteOn {
                            channel,
                            note: note.saturating_add(12),
                            velocity,
                        },
                    });
                }
            }
        }
    }

    struct MidiProbe(Arc<Mutex<Vec<u8>>>);
    impl AudioProcessor for MidiProbe {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            midi_in: &[MidiEvent],
            _midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            for ev in midi_in {
                if let MidiEventKind::NoteOn { note, .. } = ev.kind {
                    self.0.lock().unwrap().push(note);
                }
            }
        }
    }

    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
    let dst_pitches = Arc::new(Mutex::new(Vec::<u8>::new()));

    let mut src = simple_track(TrackId(1), TrackKind::Midi);
    src.routing.midi_out = RtMidiOutputDest::Track(TrackId(2));
    let dst = simple_track(TrackId(2), TrackKind::Midi);

    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![src, dst],
            returns: vec![],
            master: simple_track(TrackId(0), TrackKind::Master),
        })))
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(1),
            processor: Box::new(AddOctaveFx),
        })
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(2),
            device_id: DeviceId(2),
            processor: Box::new(MidiProbe(Arc::clone(&dst_pitches))),
        })
        .unwrap();
    cmd_tx
        .push(EngineCommand::LiveMidiEvent {
            track_id: TrackId(1),
            event: MidiEventKind::NoteOn {
                channel: 0,
                note: 60,
                velocity: 100,
            },
        })
        .unwrap();

    let mut out = vec![0.0f32; 256];
    graph.process_block(&mut out, 2);

    assert_eq!(*dst_pitches.lock().unwrap(), vec![72]);
}

#[test]
fn stop_flush_cc123_remains_sorted_before_later_midi_fx_events() {
    use std::sync::Mutex;

    /// Emits a scheduled NoteOff at `sample_offset: 32` without CC 123 when flushed.
    struct ScheduledReleaseFx;
    impl AudioProcessor for ScheduledReleaseFx {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            midi_in: &[MidiEvent],
            midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            midi_out.mark_replaced();
            if midi_in
                .iter()
                .any(|e| matches!(e.kind, MidiEventKind::ControlChange { controller: 123, .. }))
            {
                midi_out.push(MidiEvent {
                    sample_offset: 32,
                    kind: MidiEventKind::NoteOff {
                        channel: 0,
                        note: 60,
                        velocity: 0,
                    },
                });
            } else {
                for &ev in midi_in {
                    midi_out.push(ev);
                }
            }
        }
    }

    struct EventLogProbe(Arc<Mutex<Vec<MidiEvent>>>);
    impl AudioProcessor for EventLogProbe {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _left: &mut [f32],
            _right: &mut [f32],
            midi_in: &[MidiEvent],
            _midi_out: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {
            self.0.lock().unwrap().extend_from_slice(midi_in);
        }
    }

    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
    let log = Arc::new(Mutex::new(Vec::<MidiEvent>::new()));

    let mut track = simple_track(TrackId(1), TrackKind::Midi);
    track.clips.push(Clip {
        id: ClipId(1),
        name: "Note".into(),
        start_beat: 0.0,
        length_beats: 1.0,
        loop_length_beats: 1.0,
        cut_beats: 0.0,
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            pitch: 60,
            start_beat: 0.0,
            duration_beats: 0.5,
            velocity: 100,
            ..Default::default()
        }])),
    });

    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![track],
            returns: vec![],
            master: simple_track(TrackId(0), TrackKind::Master),
        })))
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(1),
            processor: Box::new(ScheduledReleaseFx),
        })
        .unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(1),
            device_id: DeviceId(2),
            processor: Box::new(EventLogProbe(Arc::clone(&log))),
        })
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();

    let mut out = vec![0.0f32; 256];
    graph.process_block(&mut out, 2);

    log.lock().unwrap().clear();
    cmd_tx.push(EngineCommand::Stop).unwrap();
    graph.process_block(&mut out, 2);

    let flushed = log.lock().unwrap().clone();
    assert_eq!(flushed.len(), 2, "expected CC 123 + NoteOff, got {flushed:?}");
    assert_eq!(flushed[0].sample_offset, 0);
    assert!(matches!(
        flushed[0].kind,
        MidiEventKind::ControlChange {
            controller: 123,
            ..
        }
    ));
    assert_eq!(flushed[1].sample_offset, 32);
    assert!(matches!(flushed[1].kind, MidiEventKind::NoteOff { note: 60, .. }));
}

#[test]
fn the_devices_of_the_watched_track_are_measured_one_by_one() {
    let (mut graph, mut cmd_tx, _drop_rx, mut meter_rx, _transport) = make_graph(48_000, 128);
    let send = |cmd_tx: &mut rtrb::Producer<EngineCommand>, command| assert!(cmd_tx.push(command).is_ok());
    let (first, second) = (TrackId(2), TrackId(3));
    let track = |id| simple_track(id, TrackKind::Audio);
    send(&mut cmd_tx, EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
        tracks: vec![track(first), track(second)],
        returns: Vec::new(),
        master: simple_master(),
    })));
    struct Loud(f32);
    impl AudioProcessor for Loud {
        fn prepare(&mut self, _: f64, _: usize) {}
        fn process(
            &mut self,
            left: &mut [f32],
            right: &mut [f32],
            _: &[MidiEvent],
            _: &mut MidiBuffer,
            _: &ProcessContext,
        ) {
            left.fill(self.0);
            right.fill(self.0 * 0.5);
        }
    }
    let devices = [(first, 10, 0.8), (first, 11, 0.4), (second, 20, 0.2)];
    for (track_id, id, level) in devices {
        let processor = Box::new(Loud(level));
        send(&mut cmd_tx, EngineCommand::InsertDevice { track_id, device_id: DeviceId(id), processor });
    }
    send(&mut cmd_tx, EngineCommand::Play);
    let mut play = |blocks: usize| {
        for _ in 0..blocks {
            graph.process_block(&mut [0.0; 256], 2);
        }
        let levels = &meter_rx.read().device_meters;
        levels.iter().map(|(id, l)| (id.0, l.left.peak, l.right.peak)).collect::<Vec<_>>()
    };
    assert_eq!(play(1), [], "nobody watches");
    send(&mut cmd_tx, EngineCommand::WatchDevices(first));
    assert_eq!(play(1), [(10, 0.8, 0.4), (11, 0.4, 0.2)]);

    let bypass = |device_id, bypassed| EngineCommand::SetDeviceBypass {
        track_id: first,
        device_id: DeviceId(device_id),
        bypassed,
    };
    send(&mut cmd_tx, bypass(11, true));
    let levels = play(20);
    assert_eq!(levels[0], (10, 0.8, 0.4));
    assert!(levels[1].1 > 0.0 && levels[1].1 < 0.4, "falls: {levels:?}");
    // With all of them bypassed, the chain does not run at all.
    send(&mut cmd_tx, bypass(10, true));
    assert_eq!(play(5000), [(10, 0.0, 0.0), (11, 0.0, 0.0)]);

    send(&mut cmd_tx, EngineCommand::WatchDevices(second));
    assert_eq!(play(1), [(20, 0.2, 0.1)]);
    send(&mut cmd_tx, bypass(10, false));
    play(1);
    send(&mut cmd_tx, EngineCommand::WatchDevices(first));
    send(&mut cmd_tx, bypass(10, true));
    assert_eq!(play(1)[0].1, 0.0, "nothing is left from before");
}
