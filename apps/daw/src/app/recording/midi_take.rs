//! Turns the MIDI of a take into notes.

use daw_core::{
    EnvelopeWriter, ExpressionKind, ExpressionPoint, MPE_BEND_RANGE, MPE_MASTER_CHANNEL,
    MidiEventKind, MidiNote, TrackId,
};

/// Beats without a new value after which the next one is a jump, and not the end of a line from the
/// last one.
const PAUSE_BEATS: f64 = 1.0 / 32.0;
/// How long such a jump takes.
const JUMP_BEATS: f64 = 1.0 / 256.0;

/// Live in-progress MIDI recording buffer for one armed MIDI track.
pub struct ActiveMidiRecording {
    pub track_id: TrackId,
    pub start_beat: f64,
    completed_notes: Vec<MidiNote>,
    /// Currently held notes.
    open_notes: Vec<OpenNote>,
    /// Only if the track has MPE on.
    mpe: Option<MpeInput>,
}

/// What the channels were last set to, which counts for notes that start on them.
struct MpeInput {
    channels: [InputChannel; 16],
    /// Semitones of a full pitch bend.
    bend_range: f32,
}

#[derive(Clone, Copy)]
struct InputChannel {
    /// By [`ExpressionKind`].
    values: [f32; 3],
    /// The registered parameter that data goes to: controllers 101 and 100.
    parameter: [u8; 2],
}

#[derive(Clone)]
struct OpenNote {
    channel: u8,
    /// Without length and expression.
    note: MidiNote,
    /// By [`ExpressionKind`].
    envelopes: Option<[RecordedEnvelope; 3]>,
}

#[derive(Clone)]
struct RecordedEnvelope {
    kind: ExpressionKind,
    writer: EnvelopeWriter,
    /// Not written yet: another value for the same time would take its place. All that hardware
    /// sends during a block has the time of its start.
    last: ExpressionPoint,
}

impl RecordedEnvelope {
    fn new(kind: ExpressionKind, value: f32) -> Self {
        let last = ExpressionPoint { beat: 0.0, value };
        Self { kind, writer: EnvelopeWriter::new(kind.tolerance()), last }
    }

    /// `beat` counts from the start of the note.
    fn push(&mut self, beat: f64, value: f32) {
        // The song went back to the start of its loop.
        if beat < self.last.beat {
            return;
        }
        if beat > self.last.beat {
            self.writer.push(self.last);
        }
        if beat - self.last.beat > PAUSE_BEATS {
            self.writer.push(ExpressionPoint { beat: beat - JUMP_BEATS, ..self.last });
        }
        self.last = ExpressionPoint { beat, value };
    }

    fn into_points(mut self) -> Vec<ExpressionPoint> {
        self.writer.push(self.last);
        self.writer.into_points()
    }
}

impl OpenNote {
    fn close(self, end_beat: f64, release_velocity: Option<u8>) -> MidiNote {
        let mut note = self.note;
        note.duration_beats = (end_beat - note.start_beat).max(1.0 / 32.0);
        let Some(envelopes) = self.envelopes else {
            return note;
        };
        // Devices that don't measure it send 0.
        if let Some(velocity) = release_velocity.filter(|&velocity| velocity > 0) {
            note.release_velocity = velocity;
        }
        note.edit_expression(|expression| {
            for envelope in envelopes {
                let kind = envelope.kind;
                let points = envelope.into_points();
                if points.iter().any(|p| p.value != kind.neutral()) {
                    expression.set_points(kind, points);
                }
            }
        });
        note
    }
}

impl MpeInput {
    fn new() -> Self {
        let values = ExpressionKind::ALL.map(ExpressionKind::neutral);
        Self {
            channels: [InputChannel { values, parameter: [127; 2] }; 16],
            bend_range: MPE_BEND_RANGE,
        }
    }

    /// Follow a member channel. Returns the new value of an expression, and the pitch of the note
    /// if it is not for all notes of the channel.
    fn follow(&mut self, event: MidiEventKind) -> Option<(ExpressionKind, f32, Option<u8>)> {
        let channel = &mut self.channels[usize::from(event.channel())];
        if let Some((kind, raw)) = ExpressionKind::of_message(event) {
            let scale = match kind {
                ExpressionKind::PitchBend => self.bend_range / MPE_BEND_RANGE,
                _ => 1.0,
            };
            let value = kind.from_midi(raw) * scale;
            channel.values[kind as usize] = value;
            return Some((kind, value, None));
        }
        match event {
            MidiEventKind::PolyPressure { note, value, .. } => {
                let kind = ExpressionKind::Pressure;
                return Some((kind, kind.from_midi(value.into()), Some(note)));
            }
            MidiEventKind::ControlChange { controller, value, .. } => match controller {
                101 => channel.parameter[0] = value,
                100 => channel.parameter[1] = value,
                // Data now goes to a parameter of the device itself.
                98 | 99 => channel.parameter = [127; 2],
                // The range for one member channel counts for all of them.
                6 if channel.parameter == [0, 0] => self.bend_range = value.into(),
                _ => {}
            },
            _ => {}
        }
        None
    }
}

impl ActiveMidiRecording {
    pub fn new(track_id: TrackId, start_beat: f64, is_mpe: bool) -> Self {
        Self {
            track_id,
            start_beat,
            completed_notes: Vec::new(),
            open_notes: Vec::new(),
            mpe: is_mpe.then(MpeInput::new),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.completed_notes.is_empty() && self.open_notes.is_empty()
    }

    pub fn push_event(&mut self, event: MidiEventKind, rel_beat: f64) {
        let rel = rel_beat.max(0.0);
        match event {
            MidiEventKind::NoteOn { channel, note, velocity } if velocity > 0 => {
                // Close any already-open note of the same pitch first.
                self.close_note(channel, note, rel, None);
                let envelopes = self.mpe.as_ref().map(|mpe| {
                    let values = mpe.channels[usize::from(channel)].values;
                    ExpressionKind::ALL.map(|kind| RecordedEnvelope::new(kind, values[kind as usize]))
                });
                let note = MidiNote::new(note, velocity, rel, 0.0);
                self.open_notes.push(OpenNote { channel, note, envelopes });
            }
            MidiEventKind::NoteOff { channel, note, velocity }
            | MidiEventKind::NoteOn { channel, note, velocity } => {
                self.close_note(channel, note, rel, Some(velocity));
            }
            // For all notes at once, which is not expression of any of them.
            _ if event.channel() == MPE_MASTER_CHANNEL => {}
            _ => {
                let change = self.mpe.as_mut().and_then(|mpe| mpe.follow(event));
                let Some((kind, value, pitch)) = change else {
                    return;
                };
                let is_meant = |open: &&mut OpenNote| {
                    open.channel == event.channel() && pitch.is_none_or(|p| p == open.note.pitch)
                };
                for open in self.open_notes.iter_mut().filter(is_meant) {
                    if let Some(envelopes) = &mut open.envelopes {
                        envelopes[kind as usize].push(rel - open.note.start_beat, value);
                    }
                }
            }
        }
    }

    fn close_note(&mut self, channel: u8, pitch: u8, beat: f64, release_velocity: Option<u8>) {
        let is_mpe = self.mpe.is_some();
        let is_meant =
            |open: &OpenNote| open.note.pitch == pitch && (!is_mpe || open.channel == channel);
        if let Some(pos) = self.open_notes.iter().position(is_meant) {
            let note = self.open_notes.remove(pos).close(beat, release_velocity);
            self.completed_notes.push(note);
        }
    }

    /// All notes up to now, in order, as if those still held ended at `end_rel_beat`.
    pub fn notes(&self, end_rel_beat: f64) -> Vec<MidiNote> {
        let end = end_rel_beat.max(0.0);
        let open = self.open_notes.iter().map(|open| open.clone().close(end, None));
        let mut notes: Vec<_> = self.completed_notes.iter().cloned().chain(open).collect();
        notes.sort_by(|a, b| {
            a.start_beat
                .total_cmp(&b.start_beat)
                .then(a.pitch.cmp(&b.pitch))
        });
        notes
    }
}

#[cfg(test)]
mod tests {
    use daw_core::ExpressionKind::{PitchBend, Pressure, Slide};

    use super::*;

    fn take(is_mpe: bool, events: &[(f64, MidiEventKind)]) -> Vec<MidiNote> {
        let mut take = ActiveMidiRecording::new(TrackId(1), 0.0, is_mpe);
        events.iter().for_each(|&(beat, event)| take.push_event(event, beat));
        take.notes(8.0)
    }

    fn on(channel: u8, note: u8) -> MidiEventKind {
        MidiEventKind::NoteOn { channel, note, velocity: 100 }
    }

    fn off(channel: u8, note: u8) -> MidiEventKind {
        MidiEventKind::NoteOff { channel, note, velocity: 90 }
    }

    fn control(channel: u8, controller: u8, value: u8) -> MidiEventKind {
        MidiEventKind::ControlChange { channel, controller, value }
    }

    #[test]
    fn notes_have_the_expression_of_their_channel() {
        let notes = take(true, &[
            (0.0, Slide.message(1, 127)),
            (1.0, on(1, 60)),
            (1.0, on(2, 60)),
            (2.0, PitchBend.message(1, 12288)),
            (2.0, MidiEventKind::PolyPressure { channel: 2, note: 60, value: 127 }),
            (2.0, MidiEventKind::PolyPressure { channel: 2, note: 61, value: 0 }),
            (3.0, off(2, 60)),
            (4.0, off(1, 60)),
            (5.0, PitchBend.message(1, 8192)),
        ]);
        assert_eq!(notes.iter().map(|n| n.duration_beats).collect::<Vec<_>>(), [2.0, 3.0]);
        assert!(notes.iter().all(|n| n.release_velocity == 90));
        let value = |i: usize, kind, beat| notes[i].expression.as_ref().unwrap().value_at(kind, beat);
        assert_eq!([value(0, Pressure, 0.9), value(0, Pressure, 1.0)], [0.0, 1.0]);
        assert_eq!(value(0, Slide, 0.0), 0.5);
        assert_eq!([value(1, Slide, 0.0), value(1, Pressure, 2.0)], [1.0, 0.0]);
        assert_eq!([value(1, PitchBend, 0.9), value(1, PitchBend, 3.0)], [0.0, 24.0]);
    }

    #[test]
    fn the_bend_range_is_what_the_device_says() {
        let notes = take(true, &[
            (0.0, control(3, 101, 0)),
            (0.0, control(3, 100, 0)),
            (0.0, control(3, 6, 12)),
            // Another parameter, of the device itself.
            (0.0, control(3, 99, 1)),
            (0.0, control(3, 98, 8)),
            (0.0, control(3, 6, 2)),
            (0.0, PitchBend.message(1, 0)),
            (0.0, on(1, 60)),
        ]);
        let expression = notes[0].expression.as_ref().unwrap();
        assert_eq!(expression.value_at(PitchBend, 0.0), -12.0);
    }

    #[test]
    fn the_master_channel_does_not_change_notes() {
        let notes = take(true, &[(0.0, on(1, 60)), (1.0, PitchBend.message(0, 0))]);
        assert_eq!(notes[0].expression, None);
    }

    #[test]
    fn without_mpe_only_notes_count() {
        let events = [
            (0.0, PitchBend.message(1, 0)),
            (0.0, on(1, 60)),
            (1.0, Pressure.message(1, 90)),
            (2.0, off(2, 60)),
        ];
        assert_eq!(take(false, &events), [MidiNote::new(60, 100, 0.0, 2.0)]);
    }

    #[test]
    fn long_takes_stay_small() {
        // As many values at once as hardware sends during a block.
        for at_once in [1, 2, 5] {
            let mut events = vec![(0.0, on(1, 60))];
            events.extend((at_once..80_000).map(|i| {
                let value = 8192.0 + 700.0 * (f64::from(i) * 6e-4).sin();
                let beat = f64::from(i / at_once * at_once) * 1e-4;
                (beat, PitchBend.message(1, value as u16))
            }));
            let notes = take(true, &events);
            let points = notes[0].expression.as_ref().unwrap().points(PitchBend);
            assert!(points.len() < 1000, "{} for {at_once}", points.len());
            assert!(points.windows(2).all(|pair| pair[0].beat < pair[1].beat));
        }
    }

    #[test]
    fn a_note_held_over_the_loop_end_keeps_its_expression() {
        let notes = take(true, &[
            (2.0, on(1, 60)),
            (2.5, PitchBend.message(1, 12288)),
            (0.2, PitchBend.message(1, 0)),
            (0.5, off(1, 60)),
        ]);
        let expression = notes[0].expression.as_ref().unwrap();
        let value = |beat| expression.value_at(PitchBend, beat);
        assert_eq!([value(0.0), value(0.5), value(3.0)], [0.0, 24.0, 24.0]);
    }
}
