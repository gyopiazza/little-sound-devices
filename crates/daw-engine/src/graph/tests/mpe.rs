//! Tracks with MPE: which events their devices and outputs get, and when.

mod several_tracks;

use std::sync::Mutex;

use super::*;
use daw_core::ExpressionKind::{self, PitchBend, Pressure, Slide};
use daw_core::SetTrackRoutingPayload;
use daw_core::MidiEventKind::{ChannelPressure, ControlChange, NoteOff, NoteOn};

const SR: u32 = 48_000;
/// At 120 BPM.
const BEAT: usize = 24_000;
const TRACK: TrackId = TrackId(11);
const OTHER: TrackId = TrackId(12);
const PORT: usize = 3;

type Heard = Arc<Mutex<Vec<(u64, MidiEventKind)>>>;

/// Writes down what it gets, and when, counted from its first block.
struct Spy {
    heard: Heard,
    time: u64,
}

impl AudioProcessor for Spy {
    fn prepare(&mut self, _: f64, _: usize) {}

    fn process(
        &mut self,
        left: &mut [f32],
        _: &mut [f32],
        midi: &[MidiEvent],
        _: &mut MidiBuffer,
        _: &ProcessContext,
    ) {
        let events = midi.iter().map(|e| (self.time + u64::from(e.sample_offset), e.kind));
        self.heard.lock().unwrap().extend(events);
        self.time += left.len() as u64;
    }
}

struct Rig {
    graph: AudioGraph,
    cmd_tx: rtrb::Producer<EngineCommand>,
    drop_rx: rtrb::Consumer<RetiredResource>,
    midi_in_tx: rtrb::Producer<IncomingMidiEvent>,
    midi_out_rx: rtrb::Consumer<OutgoingMidiEvent>,
    rec_midi_rx: rtrb::Consumer<RecordedMidiEvent>,
    tracks: Vec<TrackRuntimeState>,
}

impl Rig {
    fn new(block: usize, tracks: Vec<TrackRuntimeState>) -> Self {
        let (mut graph, cmd_tx, drop_rx, _, _) = make_graph(SR, block);
        let (midi_in_tx, midi_in_rx) = rtrb::RingBuffer::new(1024);
        let (midi_out_tx, midi_out_rx) = rtrb::RingBuffer::new(100_000);
        graph.set_midi_io(midi_in_rx, midi_out_tx);
        let (rec_audio_tx, _) = rtrb::RingBuffer::new(8);
        let (rec_midi_tx, rec_midi_rx) = rtrb::RingBuffer::new(8192);
        graph.set_recording_outputs(rec_audio_tx, rec_midi_tx);
        let mut rig =
            Self { graph, cmd_tx, drop_rx, midi_in_tx, midi_out_rx, rec_midi_rx, tracks };
        rig.sync();
        rig
    }

    fn send(&mut self, command: EngineCommand) {
        assert!(self.cmd_tx.push(command).is_ok());
    }

    fn sync(&mut self) {
        let tracks = self.tracks.clone();
        let payload = SyncTracksPayload { tracks, returns: Vec::new(), master: simple_master() };
        self.send(EngineCommand::SyncTracks(Box::new(payload)));
    }

    fn set_routing(&mut self, idx: usize) {
        let track = &self.tracks[idx];
        self.send(EngineCommand::SetTrackRouting(Box::new(SetTrackRoutingPayload {
            track_id: track.id,
            routing: track.routing,
            audio_in_slot: None,
            midi_in_port: None,
            midi_out_port: track.midi_out_port,
        })));
    }

    fn spy(&mut self, track_id: TrackId) -> Heard {
        let heard = Heard::default();
        let processor = Box::new(Spy { heard: heard.clone(), time: 0 });
        let device_id = DeviceId(100 + track_id.0);
        self.send(EngineCommand::InsertDevice { track_id, device_id, processor });
        heard
    }

    fn run(&mut self, frames: usize) {
        self.run_in(frames, 512);
    }

    fn run_in(&mut self, frames: usize, block: usize) {
        let mut out = vec![0.0; frames * 2];
        for chunk in out.chunks_mut(block * 2) {
            self.graph.process_block(chunk, 2);
            while self.drop_rx.pop().is_ok() {}
        }
    }

    /// From the first MIDI input.
    fn receive(&mut self, events: &[MidiEventKind]) {
        for &event in events {
            self.midi_in_tx.push(IncomingMidiEvent { port_idx: 0, event }).unwrap();
        }
    }

    fn set_mpe(&mut self, idx: usize, mpe: bool) {
        self.tracks[idx].routing.mpe = mpe;
        self.set_routing(idx);
    }

    fn set_bypass(&mut self, track_id: TrackId, bypassed: bool) {
        let device_id = DeviceId(100 + track_id.0);
        self.send(EngineCommand::SetDeviceBypass { track_id, device_id, bypassed });
    }

    fn sent(&mut self) -> Vec<MidiEventKind> {
        let mut sent = Vec::new();
        while let Ok(event) = self.midi_out_rx.pop() {
            assert_eq!(event.port_idx, PORT);
            sent.push(event.event);
        }
        sent
    }
}

fn mpe_track(id: TrackId, notes: Vec<MidiNote>) -> TrackRuntimeState {
    let mut track = simple_track(id, TrackKind::Midi);
    track.routing.mpe = true;
    track.clips = vec![Clip {
        id: ClipId(id.0 * 100),
        name: String::new(),
        start_beat: 0.0,
        length_beats: 64.0,
        loop_length_beats: 64.0,
        cut_beats: 0.0,
        color: TrackColor::PALETTE[0],
        kind: ClipKind::Midi(MidiClip::new(notes)),
    }];
    track
}

fn to_port(mut track: TrackRuntimeState) -> TrackRuntimeState {
    track.routing.midi_out = RtMidiOutputDest::Device;
    track.midi_out_port = Some(PORT);
    track
}

fn note(pitch: u8, start: f64, length: f64) -> MidiNote {
    MidiNote::new(pitch, 100, start, length)
}

fn with_points(mut note: MidiNote, kind: ExpressionKind, points: &[(f64, f32)]) -> MidiNote {
    let points = points.iter().map(|&p| p.into()).collect();
    note.edit_expression(|e| e.set_points(kind, points));
    note
}

fn is_setup(kind: &MidiEventKind) -> bool {
    matches!(kind, ControlChange { controller: 101 | 100 | 6, .. })
}

fn kinds(heard: &Heard) -> Vec<MidiEventKind> {
    heard.lock().unwrap().iter().map(|&(_, kind)| kind).collect()
}

fn note_ons(events: impl IntoIterator<Item = MidiEventKind>) -> Vec<(u8, u8)> {
    let events = events.into_iter();
    events
        .filter_map(|kind| match kind {
            NoteOn { channel, note, .. } => Some((channel, note)),
            _ => None,
        })
        .collect()
}

/// Which notes sound after `events`, for receivers that don't know All Notes Off.
fn hanging(events: &[MidiEventKind]) -> Vec<(u8, u8)> {
    let mut notes = ChannelNotes::default();
    let events = events.iter().filter(|kind| !matches!(kind, ControlChange { .. }));
    events.for_each(|&kind| notes.follow(kind));
    notes.iter().collect()
}

/// Panics if a note still sounds after `events`, or a channel is not neutral.
fn assert_all_ended(events: &[MidiEventKind], what: &str) {
    assert_eq!(hanging(events), [], "{what}: notes hang");
    assert_neutral(events, what);
}

fn assert_neutral(events: &[MidiEventKind], what: &str) {
    let mut values = std::collections::HashMap::new();
    for &event in events {
        if let Some((kind, raw)) = ExpressionKind::of_message(event) {
            values.insert((event.channel(), kind), raw);
        }
    }
    for ((channel, kind), raw) in values {
        assert_eq!(raw, kind.to_midi(kind.neutral()), "{what}: {kind:?} of channel {channel}");
    }
}

/// A chord of long notes, bent and pressed.
fn bent_chord() -> Vec<MidiNote> {
    [60, 60, 67]
        .into_iter()
        .enumerate()
        .map(|(i, pitch)| {
            let note = note(pitch, 0.1 * i as f64, 8.0);
            let note = with_points(note, PitchBend, &[(0.0, 1.0), (8.0, 12.0)]);
            with_points(note, Pressure, &[(0.0, 0.2), (4.0, 1.0)])
        })
        .collect()
}

#[test]
fn a_note_starts_with_its_expression_and_ends_with_its_release_velocity() {
    let mut lead = with_points(note(60, 0.0, 1.0), PitchBend, &[(0.0, 2.0), (0.5, -48.0)]);
    lead.release_velocity = 33;
    let mut rig = Rig::new(512, vec![mpe_track(TRACK, vec![lead])]);
    let heard = rig.spy(TRACK);
    rig.send(EngineCommand::Play);
    rig.run(BEAT * 2);

    let heard = heard.lock().unwrap();
    let setup: Vec<_> = heard.iter().filter(|(_, kind)| is_setup(kind)).collect();
    assert_eq!(setup.len(), 3 * 16, "once");
    assert_eq!(setup[2].1, ControlChange { channel: 0, controller: 6, value: 15 });
    assert_eq!(setup[47].1, ControlChange { channel: 15, controller: 6, value: 48 });

    let notes = &heard[48..];
    let bend = |value| MidiEventKind::PitchBend { channel: 15, value };
    let first: Vec<_> = notes[..4].iter().map(|&(at, kind)| (at, kind)).collect();
    assert_eq!(first, [
        (0, bend(PitchBend.to_midi(2.0))),
        (0, ControlChange { channel: 15, controller: 74, value: 64 }),
        (0, ChannelPressure { channel: 15, value: 0 }),
        (0, NoteOn { channel: 15, note: 60, velocity: 100 }),
    ]);
    let end = (BEAT as u64, NoteOff { channel: 15, note: 60, velocity: 33 });
    assert_eq!(notes.last(), Some(&end));
    // A value each 2.5 ms, and none once the envelope is flat.
    let bends = &notes[4..notes.len() - 1];
    assert_eq!(bends.len(), 100);
    assert!(bends.iter().all(|(at, _)| at % 120 == 0));
    assert_eq!(bends.last(), Some(&(BEAT as u64 / 2, bend(0))));
}

#[test]
fn events_do_not_depend_on_the_block_size() {
    let mut notes = bent_chord();
    notes.extend((0..40).map(|i| {
        let note = note(40 + i % 5, f64::from(i) * 0.05, 0.02 + f64::from(i % 7) * 0.3);
        with_points(note, Slide, &[(0.0, 0.1), (0.3, 1.0)])
    }));
    let play = |block: usize| {
        let mut rig = Rig::new(block, vec![mpe_track(TRACK, notes.clone())]);
        let heard = rig.spy(TRACK);
        rig.send(EngineCommand::Play);
        // Long enough for unused channels to go back to neutral.
        rig.run_in(BEAT * 16, block);
        let mut heard = heard.lock().unwrap().clone();
        heard.sort_by_key(|(at, _)| *at);
        heard
    };
    let whole = play(2048);
    assert!(whole.len() > 2000);
    for block in [64, 333, 512] {
        assert_eq!(play(block), whole, "blocks of {block}");
    }
    let all: Vec<_> = whole.iter().map(|&(_, kind)| kind).collect();
    assert_all_ended(&all, "end");
}

#[test]
fn channels_are_reused_in_the_order_they_became_free() {
    let mut notes: Vec<_> = (0..15).map(|i| note(40 + i, 0.0, 1.0)).collect();
    notes[4].duration_beats = 0.5;
    notes[2].duration_beats = 0.75;
    let bent = with_points(notes[4].clone(), PitchBend, &[(0.0, 7.0)]);
    notes[4] = bent;
    notes.extend([note(70, 0.8, 1.0), note(71, 0.9, 1.0)]);
    // All in use: each gets one more note, that of the oldest note first.
    notes.extend((0..15).map(|i| note(72 + i, 0.95 + 0.001 * f64::from(i), 1.0)));
    let mut rig = Rig::new(512, vec![mpe_track(TRACK, notes)]);
    let heard = rig.spy(TRACK);
    rig.send(EngineCommand::Play);
    rig.run(BEAT * 3);

    let heard = kinds(&heard);
    let ons = note_ons(heard.iter().copied());
    // Controllers count from the other end.
    assert_eq!(ons[..15], std::array::from_fn::<_, 15, _>(|i| (15 - i as u8, i as u8 + 40)));
    assert_eq!(ons[15..18], [(11, 70), (13, 71), (15, 72)]);
    let mut shared: Vec<_> = ons[17..].iter().map(|&(channel, _)| channel).collect();
    assert_eq!(shared[13..], [11, 13], "the last to be used");
    shared.sort();
    assert!(shared.into_iter().eq(daw_core::MPE_MEMBER_CHANNELS));
    // Without the bend of the note before.
    let start = heard.iter().position(|k| matches!(k, NoteOn { note: 70, .. })).unwrap();
    assert_eq!(heard[start - 3], PitchBend.message(11, 8192));
    assert_all_ended(&heard, "end");
}

#[test]
fn notes_of_the_same_pitch_never_share_a_channel() {
    let notes = (0..20).map(|i| note(60, f64::from(i) * 0.01, 1.0)).collect();
    let mut rig = Rig::new(512, vec![mpe_track(TRACK, notes)]);
    let heard = rig.spy(TRACK);
    rig.send(EngineCommand::Play);
    rig.run(BEAT * 2);
    let mut sounding = ChannelNotes::default();
    for &(_, kind) in heard.lock().unwrap().iter() {
        if let NoteOn { channel, note, .. } = kind {
            assert!(!sounding.iter().any(|sounds| sounds == (channel, note)));
        }
        sounding.follow(kind);
    }
    assert!(sounding.is_empty());
}

#[test]
fn nothing_hangs_or_stays_bent() {
    type Change = fn(&mut Rig);
    let changes: [(&str, Change); 12] = [
        ("stop", |rig| rig.send(EngineCommand::Stop)),
        ("seek", |rig| rig.send(EngineCommand::SeekSamples(30 * BEAT as u64))),
        ("loop", |rig| {
            rig.send(EngineCommand::SetLoop { enabled: true, start_beat: 20.0, end_beat: 22.0 });
            rig.send(EngineCommand::SeekSamples(21 * BEAT as u64));
        }),
        ("play up to a position", |rig| {
            rig.send(EngineCommand::SetStopAtSample(Some(BEAT as u64 + 700)));
        }),
        ("mute", |rig| rig.send(EngineCommand::SetMute { track_id: TRACK, muted: true })),
        ("solo another", |rig| {
            rig.send(EngineCommand::SetSolo { track_id: OTHER, soloed: true });
        }),
        ("MPE off", |rig| {
            rig.tracks[0].routing.mpe = false;
            rig.tracks[0].clips.clear();
            rig.sync();
        }),
        ("another output", |rig| {
            rig.tracks[0].routing.midi_out = RtMidiOutputDest::NoOutput;
            rig.set_routing(0);
        }),
        ("record", |rig| {
            rig.send(EngineCommand::SetArmed { track_id: TRACK, armed: true });
            rig.send(EngineCommand::SetRecording(true));
        }),
        ("delete the notes", |rig| {
            rig.send(EngineCommand::SyncTrackClips { track_id: TRACK, clips: Vec::new() });
        }),
        ("move the notes", |rig| {
            let mut clips = rig.tracks[0].clips.clone();
            clips[0].start_beat = 40.0;
            rig.send(EngineCommand::SyncTrackClips { track_id: TRACK, clips });
        }),
        ("delete the track", |rig| {
            rig.tracks.remove(0);
            rig.sync();
        }),
    ];
    for has_device in [false, true] {
        for (what, change) in changes {
            let tracks =
                vec![to_port(mpe_track(TRACK, bent_chord())), simple_track(OTHER, TrackKind::Midi)];
            let mut rig = Rig::new(512, tracks);
            if has_device {
                rig.spy(TRACK);
            }
            rig.send(EngineCommand::Play);
            rig.run(BEAT + 100);
            let mut sent = rig.sent();
            assert_eq!(note_ons(sent.iter().copied()).len(), 3);

            change(&mut rig);
            rig.run(1024);
            sent.extend(rig.sent());
            assert_eq!(hanging(&sent), [], "{what}: at first");

            // Sounds may die away before their channels go back to neutral.
            rig.run(BEAT * 6);
            sent.extend(rig.sent());
            assert_all_ended(&sent, what);
        }
    }
}

#[test]
fn after_a_stop_the_graph_becomes_idle() {
    let mut rig = Rig::new(512, vec![to_port(mpe_track(TRACK, bent_chord()))]);
    rig.send(EngineCommand::Play);
    rig.run(BEAT);
    rig.send(EngineCommand::Stop);
    rig.run(512);
    assert!(rig.graph.tracks[0].mpe.is_dirty());
    rig.run(BEAT * 5);
    assert!(!rig.graph.tracks[0].mpe.is_dirty());
    assert_eq!(rig.graph.tracks[0].mpe.sounding.notes, ChannelNotes::default());
}

#[test]
fn receivers_learn_of_the_zone_when_they_may_not_know() {
    let mut rig = Rig::new(512, vec![mpe_track(TRACK, bent_chord())]);
    let heard = rig.spy(TRACK);
    let setups = |rig: &mut Rig, commands: Vec<EngineCommand>| {
        heard.lock().unwrap().clear();
        commands.into_iter().for_each(|command| rig.send(command));
        rig.run(4096);
        heard.lock().unwrap().iter().filter(|(_, kind)| is_setup(kind)).count() / 48
    };
    let bypass = |bypassed| EngineCommand::SetDeviceBypass {
        track_id: TRACK,
        device_id: DeviceId(111),
        bypassed,
    };
    assert_eq!(setups(&mut rig, vec![EngineCommand::Play]), 1);
    assert_eq!(setups(&mut rig, vec![]), 0);
    assert_eq!(setups(&mut rig, vec![bypass(true)]), 0);
    assert_eq!(setups(&mut rig, vec![bypass(false)]), 1);
    // Other changes are no reason.
    rig.tracks[0].routing.monitor = MonitorMode::Off;
    rig.sync();
    rig.set_routing(0);
    assert_eq!(setups(&mut rig, vec![]), 0);
    assert_eq!(setups(&mut rig, vec![EngineCommand::Stop, EngineCommand::Play]), 1);
}

#[test]
fn without_mpe_notes_play_as_ever() {
    let mut track = to_port(mpe_track(TRACK, bent_chord()));
    track.routing.mpe = false;
    track.routing.midi_out_channel = 5;
    let mut rig = Rig::new(512, vec![track]);
    rig.send(EngineCommand::Play);
    rig.run(BEAT);
    let on = |note| NoteOn { channel: 4, note, velocity: 100 };
    assert_eq!(rig.sent(), [on(60), on(60), on(67)]);
}

#[test]
fn routing_keeps_member_channels() {
    let mut dest = to_port(simple_track(OTHER, TrackKind::Midi));
    dest.routing.mpe = true;
    let mut source = mpe_track(TRACK, bent_chord());
    source.routing.midi_out = RtMidiOutputDest::Track(OTHER);
    let mut rig = Rig::new(512, vec![source, dest]);
    rig.send(EngineCommand::Play);
    rig.run(BEAT);
    let mut sent = rig.sent();
    assert_eq!(note_ons(sent.iter().copied()), [(15, 60), (14, 60), (13, 67)]);
    assert!(sent.iter().any(|k| matches!(k, MidiEventKind::PitchBend { channel: 13, .. })));

    // The notes reach the output through a track that stays.
    rig.tracks.remove(0);
    rig.sync();
    rig.run(BEAT * 6);
    sent.extend(rig.sent());
    assert_all_ended(&sent, "delete the source");
}

#[test]
fn full_buffers_lose_expression_but_no_note_offs() {
    // More than fits in a block together with what the source plays.
    let long = (0..60).map(|i| {
        let note = note(30 + i, f64::from(i) * 0.001, 0.3);
        with_points(note, PitchBend, &[(0.0, -40.0), (0.3, 40.0)])
    });
    let mut dest = to_port(mpe_track(OTHER, long.clone().collect()));
    dest.routing.midi_in = RtMidiInputSource::Track(TRACK);
    dest.routing.monitor = MonitorMode::Auto;
    let mut source = mpe_track(TRACK, long.collect());
    source.routing.midi_out = RtMidiOutputDest::Track(OTHER);
    let mut rig = Rig::new(4096, vec![source, dest]);
    rig.send(EngineCommand::Play);
    rig.run_in(BEAT * 8, 4096);
    let sent = rig.sent();
    assert!(note_ons(sent.iter().copied()).len() > 60);
    assert_eq!(hanging(&sent), []);
}

#[test]
fn live_input_keeps_its_channels_and_is_recorded() {
    let mut track = to_port(mpe_track(TRACK, Vec::new()));
    track.routing.midi_in_channel = MidiChannelFilter::Channel(1);
    track.armed = true;
    let mut rig = Rig::new(512, vec![track]);
    rig.send(EngineCommand::Play);
    rig.send(EngineCommand::SetRecording(true));
    rig.run(512);
    rig.sent();
    let played = [
        PitchBend.message(7, 9000),
        Slide.message(7, 20),
        NoteOn { channel: 7, note: 64, velocity: 90 },
        MidiEventKind::PolyPressure { channel: 7, note: 64, value: 50 },
        NoteOff { channel: 7, note: 64, velocity: 70 },
        PitchBend.message(7, 8192),
        Slide.message(7, 64),
    ];
    let play = |rig: &mut Rig| {
        rig.receive(&played);
        rig.run(512);
        rig.sent()
    };
    assert_eq!(play(&mut rig), played);
    let mut recorded = Vec::new();
    while let Ok(event) = rig.rec_midi_rx.pop() {
        recorded.push(event.event);
    }
    assert_eq!(recorded, played);

    rig.tracks[0].routing.mpe = false;
    rig.tracks[0].routing.midi_in_channel = MidiChannelFilter::All;
    rig.sync();
    rig.run(512);
    rig.sent();
    let notes = play(&mut rig);
    assert!(!notes.is_empty() && notes.iter().all(|k| !k.is_expression(false)), "{notes:?}");
}

#[test]
fn clips_leave_alone_the_channels_of_held_keys() {
    let mut track = to_port(mpe_track(TRACK, vec![note(60, 0.5, 0.1), note(62, 0.5, 0.1)]));
    track.armed = true;
    let mut rig = Rig::new(512, vec![track]);
    rig.send(EngineCommand::Play);
    rig.receive(&[NoteOn { channel: 15, note: 40, velocity: 90 }]);
    rig.run(BEAT);
    assert_eq!(note_ons(rig.sent()), [(15, 40), (14, 60), (13, 62)]);
}

#[test]
fn auditioned_notes_sound_on_a_neutral_member_channel() {
    let mut rig = Rig::new(512, vec![mpe_track(TRACK, Vec::new())]);
    let heard = rig.spy(TRACK);
    let event = NoteOn { channel: 0, note: 60, velocity: 100 };
    rig.send(EngineCommand::LiveMidiEvent { track_id: TRACK, event });
    rig.run(512);
    let heard: Vec<_> = kinds(&heard).into_iter().filter(|k| !is_setup(k)).collect();
    let neutral = ExpressionKind::ALL.map(|k| k.message(1, k.to_midi(k.neutral())));
    assert_eq!(heard[..3], neutral);
    assert_eq!(heard[3..], [event.with_channel(1)]);
}

/// Whatever a block still knows of a note when it ends.
#[test]
fn notes_end_with_their_release_velocity() {
    let mut last = note(60, 0.0, 1.0);
    last.release_velocity = 33;
    let play = |bpm: f64, length: f64, change: &[EngineCommand]| {
        let note = MidiNote { duration_beats: length, ..last.clone() };
        let mut rig = Rig::new(65_536, vec![mpe_track(TRACK, vec![note])]);
        let heard = rig.spy(TRACK);
        rig.send(EngineCommand::SetBpm(bpm));
        rig.send(EngineCommand::Play);
        // Blocks that start just where the note ends.
        let end = beats_to_samples(length, f64::from(SR), bpm) as usize;
        rig.run_in(end, end);
        change.iter().for_each(|change| match change {
            EngineCommand::Stop => rig.send(EngineCommand::Stop),
            _ => rig.send(EngineCommand::SeekSamples(0)),
        });
        rig.run(512);
        let offs = kinds(&heard).into_iter().filter(|k| matches!(k, NoteOff { .. }));
        offs.collect::<Vec<_>>()
    };
    let end = [NoteOff { channel: 15, note: 60, velocity: 33 }];
    for i in 1..60 {
        for bpm in [97.3, 121.0, 133.0] {
            assert_eq!(play(bpm, 0.25 + f64::from(i) * 0.0131, &[]), end);
        }
    }
    assert_eq!(play(120.0, 1.0, &[EngineCommand::Stop]), end);
    assert_eq!(play(120.0, 1.0, &[EngineCommand::SeekSamples(0)]), end);

    let mut rig = Rig::new(512, vec![mpe_track(TRACK, vec![last])]);
    let heard = rig.spy(TRACK);
    rig.send(EngineCommand::SetLoop { enabled: true, start_beat: 0.0, end_beat: 1.0 });
    rig.send(EngineCommand::Play);
    rig.run(BEAT * 3 + 512);
    let offs: Vec<_> = kinds(&heard).into_iter().filter(|k| matches!(k, NoteOff { .. })).collect();
    assert_eq!(offs.len(), 3);
    assert!(offs.iter().all(|k| matches!(k, NoteOff { velocity: 33, .. })), "{offs:?}");
}

#[test]
fn a_device_bypassed_over_the_end_of_a_note_hears_it_afterwards() {
    for stops_while_bypassed in [false, true] {
        let mut rig = Rig::new(512, vec![mpe_track(TRACK, vec![note(60, 0.0, 1.0)])]);
        let heard = rig.spy(TRACK);
        rig.send(EngineCommand::Play);
        rig.run(BEAT / 2);
        rig.set_bypass(TRACK, true);
        rig.run(BEAT);
        if stops_while_bypassed {
            rig.send(EngineCommand::Stop);
            rig.run(BEAT);
        }
        assert_eq!(hanging(&kinds(&heard)).len(), 1);
        rig.set_bypass(TRACK, false);
        rig.run(BEAT);
        rig.send(EngineCommand::Stop);
        rig.run(BEAT);
        assert_all_ended(&kinds(&heard), "bypass");
    }
}

#[test]
fn keys_held_while_their_track_is_disarmed_end() {
    type Change = fn(&mut Rig);
    let changes: [Change; 2] = [
        |rig| rig.send(EngineCommand::SetArmed { track_id: TRACK, armed: false }),
        |rig| {
            rig.tracks[0].routing.midi_in = RtMidiInputSource::NoInput;
            rig.set_routing(0);
        },
    ];
    for change in changes {
        let mut track = to_port(mpe_track(TRACK, Vec::new()));
        track.armed = true;
        let mut rig = Rig::new(512, vec![track]);
        let key = NoteOn { channel: 3, note: 72, velocity: 90 };
        rig.receive(&[PitchBend.message(3, 9000), key]);
        rig.run(1024);
        change(&mut rig);
        rig.run(1024);
        // Not heard any more.
        rig.receive(&[NoteOff { channel: 3, note: 72, velocity: 90 }, PitchBend.message(3, 8192)]);
        rig.run(BEAT * 6);
        assert_all_ended(&rig.sent(), "disarm");
        assert!(!rig.graph.tracks[0].has_mpe_to_end(), "the graph becomes idle");
    }
}

/// The app takes nothing from the queue for a while.
#[test]
fn a_full_output_queue_loses_expression_but_no_notes() {
    for kind in ExpressionKind::ALL {
        let (low, high) = kind.range();
        let zigzag: Vec<_> =
            (0..200).map(|i| (f64::from(i) * 0.03, if i % 2 == 0 { low } else { high })).collect();
        let notes = (0..10).map(|i| {
            with_points(note(40 + i, 0.0, 2.0 + f64::from(i) * 0.01), kind, &zigzag)
        });
        let mut rig = Rig::new(512, vec![to_port(mpe_track(TRACK, notes.collect()))]);
        let (midi_out_tx, midi_out_rx) = rtrb::RingBuffer::new(4096);
        rig.graph.midi_out_tx = Some(midi_out_tx);
        rig.midi_out_rx = midi_out_rx;
        rig.send(EngineCommand::Play);
        rig.run(BEAT * 4);
        let sent = rig.sent();
        assert_eq!(note_ons(sent.iter().copied()).len(), 10);
        assert_eq!(hanging(&sent), [], "{kind:?}");
    }
}
