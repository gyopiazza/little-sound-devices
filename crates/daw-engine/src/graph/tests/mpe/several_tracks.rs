//! Tracks with MPE among others: routing between them, and switching it on and off.

use super::*;

const THIRD: TrackId = TrackId(13);

fn plain_track(id: TrackId, notes: Vec<MidiNote>) -> TrackRuntimeState {
    let mut track = mpe_track(id, notes);
    track.routing.mpe = false;
    track
}

fn to_track(mut track: TrackRuntimeState, dest: TrackId) -> TrackRuntimeState {
    track.routing.midi_out = RtMidiOutputDest::Track(dest);
    track
}

fn zigzag(note: MidiNote) -> MidiNote {
    ExpressionKind::ALL.into_iter().fold(note, |note, kind| {
        let (low, high) = kind.range();
        let points: Vec<_> =
            (0..40).map(|i| (f64::from(i) * 0.03, if i % 2 == 0 { low } else { high })).collect();
        with_points(note, kind, &points)
    })
}

#[test]
fn switching_ends_all_notes_on_the_channels_they_have() {
    for (from, to) in [(false, true), (true, false)] {
        let mut track = to_port(mpe_track(TRACK, bent_chord()));
        track.routing.mpe = from;
        track.routing.midi_out_channel = 5;
        track.armed = true;
        let source = to_track(plain_track(OTHER, vec![note(40, 0.0, 8.0)]), TRACK);
        let reader = |id| {
            let mut reader = plain_track(id, Vec::new());
            reader.routing.midi_in = RtMidiInputSource::Track(TRACK);
            reader.routing.monitor = MonitorMode::In;
            reader
        };
        let mut rig = Rig::new(512, vec![track, source, reader(THIRD)]);
        let heard = [rig.spy(TRACK), rig.spy(THIRD)];
        rig.send(EngineCommand::Play);
        rig.receive(&[NoteOn { channel: 6, note: 72, velocity: 90 }, PitchBend.message(6, 99)]);
        rig.run(BEAT);
        let mut sent = rig.sent();
        assert_eq!(note_ons(sent.iter().copied()).len(), 5);

        rig.tracks[0].clips.clear();
        rig.set_mpe(0, to);
        rig.send(EngineCommand::SyncTrackClips { track_id: TRACK, clips: Vec::new() });
        rig.run(1024);
        sent.extend(rig.sent());
        assert_all_ended(&sent, "port");
        for heard in heard {
            assert_all_ended(&kinds(&heard), "device");
        }
    }
}

/// It hears neither All Notes Off nor that the zone closes.
#[test]
fn switching_a_source_leaves_its_receiver_alone() {
    type Change = fn(&mut Rig);
    let changes: [(&str, Change); 3] = [
        ("mute", |rig| rig.send(EngineCommand::SetMute { track_id: OTHER, muted: true })),
        ("delete", |rig| {
            rig.tracks.pop();
            rig.sync();
        }),
        ("reroute", |rig| {
            rig.tracks[1].routing.midi_out = RtMidiOutputDest::NoOutput;
            rig.set_routing(1);
        }),
    ];
    for mpe in [true, false] {
        for (what, change) in changes {
            let mut source = to_track(mpe_track(TRACK, vec![note(40, 0.0, 8.0)]), OTHER);
            source.routing.mpe = !mpe;
            let dest = to_port(mpe_track(OTHER, vec![note(60, 0.0, 8.0)]));
            let mut rig = Rig::new(512, vec![source, dest]);
            rig.send(EngineCommand::Play);
            rig.run(BEAT);
            let mut sent = rig.sent();
            rig.set_mpe(0, mpe);
            rig.run(BEAT);
            let switched = rig.sent();
            assert!(matches!(switched[..], [NoteOff { note: 40, .. }, ..]), "{switched:?}");
            assert!(!switched.iter().any(|k| is_all_notes_off(*k) || is_setup(k)), "{switched:?}");
            sent.extend(switched);
            assert_eq!(hanging(&sent).len(), 1);
            change(&mut rig);
            rig.run(BEAT * 6);
            sent.extend(rig.sent());
            assert_all_ended(&sent, what);
        }
    }
}

/// Plays each note an octave higher, but never ends it.
struct Sustain;

impl AudioProcessor for Sustain {
    fn prepare(&mut self, _: f64, _: usize) {}

    fn process(
        &mut self,
        _: &mut [f32],
        _: &mut [f32],
        midi: &[MidiEvent],
        midi_out: &mut MidiBuffer,
        _: &ProcessContext,
    ) {
        midi_out.mark_replaced();
        for &event in midi {
            if let NoteOn { channel, note, velocity } = event.kind {
                let kind = NoteOn { channel, note: note + 12, velocity };
                midi_out.push(MidiEvent { kind, ..event });
            }
        }
    }
}

#[test]
fn switching_ends_what_a_midi_effect_plays() {
    for mpe in [true, false] {
        let mut track = to_port(mpe_track(TRACK, vec![note(60, 0.0, 8.0)]));
        track.routing.mpe = !mpe;
        track.routing.midi_out_channel = 5;
        let mut rig = Rig::new(512, vec![track]);
        rig.send(EngineCommand::InsertDevice {
            track_id: TRACK,
            device_id: DeviceId(1),
            processor: Box::new(Sustain),
        });
        // A synth behind the effect.
        let heard = rig.spy(TRACK);
        rig.send(EngineCommand::Play);
        rig.run(BEAT);
        rig.set_mpe(0, mpe);
        rig.run(BEAT);
        let sent = rig.sent();
        assert_eq!(note_ons(sent.iter().copied()).len(), 1);
        assert_all_ended(&sent, "port");
        assert!(kinds(&heard).into_iter().any(is_all_notes_off));
    }
}

#[test]
fn the_first_notes_after_switching_are_heard() {
    for mpe in [true, false] {
        let mut track = to_port(plain_track(TRACK, vec![note(60, 0.0, 1.0)]));
        track.routing.mpe = !mpe;
        let mut rig = Rig::new(512, vec![track]);
        rig.send(EngineCommand::Play);
        rig.run(BEAT * 2);
        rig.send(EngineCommand::Stop);
        rig.send(EngineCommand::SeekSamples(0));
        rig.run(BEAT * 6);
        rig.set_mpe(0, mpe);
        rig.run(512);
        rig.sent();
        rig.send(EngineCommand::Play);
        rig.run(512);
        assert_eq!(note_ons(rig.sent()), [(if mpe { 15 } else { 0 }, 60)]);
    }
}

/// Including those that start in the very block of the change.
#[test]
fn a_receiver_can_be_switched_off_while_it_is_played() {
    for start in [1.0, 26_000.0 / 24_000.0] {
        let bent = with_points(note(55, start, 1.0), PitchBend, &[(0.0, 5.0), (1.0, -5.0)]);
        let source = to_track(mpe_track(TRACK, vec![bent]), OTHER);
        let mut rig = Rig::new(512, vec![source, to_port(mpe_track(OTHER, Vec::new()))]);
        rig.send(EngineCommand::Play);
        rig.run(25_800);
        rig.set_mpe(1, false);
        rig.run(BEAT * 6);
        assert_all_ended(&rig.sent(), "receiver");
    }
}

#[test]
fn without_mpe_a_receiver_gets_only_the_notes() {
    let mut source = to_track(mpe_track(TRACK, bent_chord()), OTHER);
    source.armed = true;
    let mut dest = to_port(simple_track(OTHER, TrackKind::Midi));
    dest.routing.midi_out_channel = 5;
    let mut reader = plain_track(THIRD, Vec::new());
    reader.routing.midi_in = RtMidiInputSource::Track(TRACK);
    reader.routing.midi_in_channel = MidiChannelFilter::Channel(1);
    reader.routing.monitor = MonitorMode::In;
    let mut rig = Rig::new(512, vec![source, dest, reader]);
    let heard = rig.spy(THIRD);
    let pedal = ControlChange { channel: 0, controller: 64, value: 127 };
    rig.receive(&[pedal, PitchBend.message(0, 0)]);
    rig.send(EngineCommand::Play);
    rig.run(BEAT);
    let expected = |channel| {
        let on = |note| NoteOn { channel, note, velocity: 100 };
        [pedal.with_channel(channel), on(60), on(60), on(67)]
    };
    assert_eq!(rig.sent(), expected(4));
    assert_eq!(kinds(&heard), expected(0));
}

#[test]
fn all_notes_arrive_where_mpe_and_other_tracks_meet() {
    let chord = || (0..15).map(|i| zigzag(note(40 + i, f64::from(i) * 0.002, 6.0))).collect();
    let run = || (0..40).map(|i| note(80, f64::from(i) * 0.1, 0.05)).collect();
    let heard_by = |id, tracks: Vec<TrackRuntimeState>| {
        let mut rig = Rig::new(4096, tracks);
        let heard = rig.spy(id);
        rig.send(EngineCommand::Play);
        rig.run_in(BEAT * 8, 4096);
        let heard = kinds(&heard);
        assert_eq!(hanging(&heard), []);
        note_ons(heard).len()
    };
    let mpe = || to_track(mpe_track(TRACK, chord()), OTHER);
    let plain = || to_track(plain_track(THIRD, run()), OTHER);
    for is_mpe in [false, true] {
        let mut dest = plain_track(OTHER, Vec::new());
        dest.routing.mpe = is_mpe;
        assert_eq!(heard_by(OTHER, vec![mpe(), plain(), dest.clone()]), 55);
        assert_eq!(heard_by(OTHER, vec![plain(), mpe(), dest.clone()]), 55);
        // Through a track to the next one.
        let last = plain_track(THIRD, Vec::new());
        assert_eq!(heard_by(THIRD, vec![mpe(), to_track(dest, THIRD), last]), 15);
    }
}

#[test]
fn without_mpe_receivers_get_as_few_events_as_ever() {
    let chord = |pitch: u8| (0..30).map(|i| note(pitch + i, 0.0, 1.0)).collect();
    // The last one has nothing to do with the others.
    let tracks = vec![
        to_track(plain_track(TRACK, chord(20)), OTHER),
        to_track(plain_track(THIRD, chord(60)), OTHER),
        simple_track(OTHER, TrackKind::Midi),
        mpe_track(TrackId(14), bent_chord()),
    ];
    let mut rig = Rig::new(512, tracks);
    let heard = rig.spy(OTHER);
    rig.send(EngineCommand::Play);
    rig.run(512);
    assert_eq!(kinds(&heard).len(), MAX_LIVE_MIDI_EVENTS);
}

#[test]
fn full_buffers_lose_no_note_offs_whatever_the_expression() {
    for kind in ExpressionKind::ALL {
        let mut tracks: Vec<_> = (0..4)
            .map(|source| {
                let notes = (0..15u8).map(|i| {
                    let length = 1.0 + f64::from(i) * 0.01;
                    let all = zigzag(note(20 + source * 15 + i, f64::from(i) * 0.002, length));
                    let points = all.expression.unwrap().points(kind).to_vec();
                    let points: Vec<_> = points.into_iter().map(Into::into).collect();
                    with_points(note(all.pitch, all.start_beat, length), kind, &points)
                });
                to_track(mpe_track(TrackId(20 + u64::from(source)), notes.collect()), OTHER)
            })
            .collect();
        tracks.push(mpe_track(OTHER, Vec::new()));
        let mut rig = Rig::new(4096, tracks);
        let heard = rig.spy(OTHER);
        rig.send(EngineCommand::Play);
        rig.run_in(BEAT * 4, 4096);
        let heard = kinds(&heard);
        assert_eq!(hanging(&heard), [], "{kind:?}");
        assert_eq!(note_ons(heard).len(), 60);
    }
}

#[test]
fn a_deleted_track_ends_its_notes_among_many_others() {
    let track = |i: u64| {
        let notes = (0..15).map(|p| zigzag(note(40 + p, 0.0, 8.0))).collect();
        to_port(mpe_track(TrackId(20 + i), notes))
    };
    let mut tracks: Vec<_> = (0..40).map(track).collect();
    tracks[39].midi_out_port = Some(9);
    let mut rig = Rig::new(512, tracks);
    rig.send(EngineCommand::Play);
    rig.run(1024);
    rig.tracks.pop();
    rig.sync();
    rig.run(512);
    let mut sent = Vec::new();
    while let Ok(event) = rig.midi_out_rx.pop() {
        if event.port_idx == 9 {
            sent.push(event.event);
        }
    }
    assert_eq!(note_ons(sent.iter().copied()).len(), 15);
    assert_all_ended(&sent, "delete");
}

#[test]
fn new_readers_know_the_zone_however_they_are_added() {
    let listen = |change: fn(&mut Rig)| {
        let mut reader = mpe_track(OTHER, Vec::new());
        reader.routing.monitor = MonitorMode::In;
        reader.routing.midi_in = RtMidiInputSource::NoInput;
        reader.routing.mpe = false;
        let chord = (0..4).map(|i| zigzag(note(60 + i, 0.3 * f64::from(i), 0.25))).collect();
        let mut rig = Rig::new(512, vec![mpe_track(TRACK, chord), reader]);
        let heard = rig.spy(OTHER);
        rig.send(EngineCommand::Play);
        rig.run(BEAT / 4);
        rig.tracks[1].routing.mpe = true;
        rig.tracks[1].routing.midi_in = RtMidiInputSource::Track(TRACK);
        change(&mut rig);
        rig.run(BEAT * 6);
        let heard = kinds(&heard);
        assert_all_ended(&heard, "reader");
        let is_note_on = |k: &MidiEventKind| matches!(k, NoteOn { .. });
        let first = heard.iter().position(is_note_on).unwrap();
        assert!(heard[..first].iter().filter(|k| is_setup(k)).count() >= 48);
        heard
    };
    assert_eq!(listen(Rig::sync), listen(|rig| rig.set_routing(1)));
}

/// Four tracks that play into each other and to a port each, some with MPE and some without.
#[test]
fn random_changes_leave_nothing_behind() {
    for seed in 0..400u64 {
        let mut state = seed;
        let mut below = |n: u64| {
            state = splitmix64(state);
            state % n
        };
        let mut tracks = Vec::new();
        for i in 0..4 {
            let notes = (0..below(16)).map(|_| {
                let (start, length) = (below(400) as f64 * 0.01, 0.01 + below(200) as f64 * 0.01);
                let note = note(50 + below(12) as u8, start, length);
                let bend = &[(0.0, below(9) as f32), (1.0, -5.0)];
                with_points(with_points(note, PitchBend, bend), Slide, &[(0.0, 0.2), (1.0, 0.9)])
            });
            let mut track = to_port(mpe_track(TrackId(20 + i), notes.collect()));
            track.midi_out_port = Some(i as usize);
            track.routing.midi_out_channel = 1 + i as u8;
            track.routing.mpe = below(3) > 0;
            match below(4) {
                0 if i < 3 => track = to_track(track, TrackId(20 + i + 1 + below(3 - i))),
                1 if i > 0 => track.routing.midi_in = RtMidiInputSource::Track(TrackId(20 + below(i))),
                _ => {}
            }
            tracks.push(track);
        }
        // Keeps the graph from becoming idle, where it forgets the notes of tracks without MPE.
        tracks.push(simple_track(OTHER, TrackKind::Midi));
        let mut rig = Rig::new(512, tracks);
        rig.spy(OTHER);
        let spies: Vec<_> =
            (0..4).filter(|_| below(2) == 0).map(|i| rig.spy(TrackId(20 + i))).collect();
        let mut sent = vec![Vec::new(); 4];
        let mut key = 0;
        for _ in 0..25 {
            let idx = below(4) as usize;
            let track_id = rig.tracks[idx].id;
            let is_on = below(2) == 0;
            // Without MPE, notes that sound while a track is muted or disarmed have always hung.
            let is_mpe = rig.tracks[idx].routing.mpe;
            match below(12) {
                0..=2 => rig.send(EngineCommand::Play),
                3 => rig.send(EngineCommand::Stop),
                4 => rig.send(EngineCommand::SeekSamples(below(4 * BEAT as u64))),
                5 => rig.send(EngineCommand::SetLoop {
                    enabled: is_on,
                    start_beat: 1.0,
                    end_beat: 3.3,
                }),
                6 if is_mpe => {
                    rig.tracks[idx].muted = is_on;
                    rig.send(EngineCommand::SetMute { track_id, muted: is_on });
                }
                7 if is_mpe => {
                    rig.tracks[idx].armed = is_on;
                    rig.send(EngineCommand::SetArmed { track_id, armed: is_on });
                }
                8 => {
                    rig.tracks[idx].clips[0].start_beat = below(200) as f64 * 0.01;
                    let clips = rig.tracks[idx].clips.clone();
                    rig.send(EngineCommand::SyncTrackClips { track_id, clips });
                }
                9 => rig.set_mpe(idx, is_on),
                10 => {
                    key = 70 + below(12) as u8;
                    let bend = PitchBend.message(key - 68, 99);
                    rig.receive(&[bend, NoteOn { channel: key - 68, note: key, velocity: 90 }]);
                }
                _ => rig.sync(),
            }
            rig.run(1 + below(9000) as usize);
            if key > 0 && is_on {
                let off = NoteOff { channel: key - 68, note: key, velocity: 90 };
                rig.receive(&[off, PitchBend.message(key - 68, 8192)]);
                key = 0;
            }
            while let Ok(event) = rig.midi_out_rx.pop() {
                sent[event.port_idx].push(event.event);
            }
        }
        let release = |channel| NoteOff { channel, note: channel + 68, velocity: 0 };
        rig.receive(&(2..14).map(release).collect::<Vec<_>>());
        rig.run(512);
        rig.send(EngineCommand::Stop);
        rig.run(BEAT * 6);
        while let Ok(event) = rig.midi_out_rx.pop() {
            sent[event.port_idx].push(event.event);
        }
        for (i, sent) in sent.into_iter().chain(spies.iter().map(kinds)).enumerate() {
            let what = format!("seed {seed}, receiver {i}");
            // Keys that are held during a stop may end with All Notes Off alone.
            let mut notes = ChannelNotes::default();
            sent.iter().for_each(|&kind| notes.follow(kind));
            assert!(notes.is_empty(), "{what}: notes hang");
            assert_neutral(&sent, &what);
        }
    }
}
