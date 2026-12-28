//! MIDI to and from CLAP events.

use clack_extensions::note_ports::NoteDialects;
use clack_host::events::Pckn;
use clack_host::events::event_types::{
    MidiEvent as ClapMidiEvent, NoteExpressionEvent, NoteExpressionType, NoteOffEvent, NoteOnEvent,
};
use clack_host::events::spaces::CoreEventSpace;
use clack_host::events::Match;
use clack_host::prelude::*;
use daw_core::audio::{MidiEvent, MidiEventKind};
use daw_core::{ExpressionKind, MPE_MASTER_CHANNEL};

use crate::plugin_io::{MAX_BLOCK_EVENTS, has_room};

/// What a plugin hears of MIDI.
pub(crate) enum NoteInput {
    Midi,
    /// It takes no MIDI, only notes and their expression. That belongs to sounding notes, so what
    /// a channel is set to is kept for its next ones: by channel and [`ExpressionKind`].
    Notes([[f32; 3]; 16]),
}

impl NoteInput {
    /// `dialects` of the port for notes, if the plugin describes one.
    pub fn new(dialects: Option<NoteDialects>) -> Self {
        let midi = NoteDialects::MIDI | NoteDialects::MIDI_MPE;
        match dialects {
            Some(d) if d.contains(NoteDialects::CLAP) && !d.intersects(midi) => {
                Self::Notes([ExpressionKind::ALL.map(ExpressionKind::neutral); 16])
            }
            _ => Self::Midi,
        }
    }

    pub fn push(&mut self, events: &mut EventBuffer, event: MidiEvent) {
        if !has_room(events.len() as usize, event.kind) {
            return;
        }
        let time = event.sample_offset;
        match event.kind {
            MidiEventKind::NoteOn { channel, note, velocity } => {
                events.push(&NoteOnEvent::new(time, pckn(channel, note), from_7_bits(velocity)));
                let Self::Notes(channels) = self else {
                    return;
                };
                let values = channels[usize::from(channel & 0x0F)];
                for (kind, value) in ExpressionKind::ALL.into_iter().zip(values) {
                    if value != kind.neutral() {
                        push_expression(events, time, pckn(channel, note), kind, value);
                    }
                }
            }
            MidiEventKind::NoteOff { channel, note, velocity } => {
                events.push(&NoteOffEvent::new(time, pckn(channel, note), from_7_bits(velocity)));
            }
            kind => match self {
                Self::Notes(channels) if kind.channel() != MPE_MASTER_CHANNEL => {
                    let channel = kind.channel() & 0x0F;
                    if let MidiEventKind::PolyPressure { note, value, .. } = kind {
                        let value = ExpressionKind::Pressure.from_midi(value.into());
                        let note = pckn(channel, note);
                        push_expression(events, time, note, ExpressionKind::Pressure, value);
                    } else if let Some((kind, raw)) = ExpressionKind::of_message(kind) {
                        let value = kind.from_midi(raw);
                        channels[usize::from(channel)][kind as usize] = value;
                        let notes = Pckn::new(0u16, u16::from(channel), Match::All, Match::All);
                        push_expression(events, time, notes, kind, value);
                    }
                }
                _ => events.push(&ClapMidiEvent::new(time, 0, kind.to_bytes())),
            },
        }
    }
}

/// `None` for what has no counterpart in MIDI.
pub(crate) fn to_midi(event: &UnknownEvent) -> Option<MidiEventKind> {
    let channel = |channel| match channel {
        Match::Specific(c) => (c & 0x0F) as u8,
        Match::All => 0,
    };
    let key = |key| match key {
        Match::Specific(key) => Some((key & 0x7F) as u8),
        Match::All => None,
    };
    let to_7_bits = |value: f64| (value.clamp(0.0, 1.0) * 127.0).round() as u8;
    match event.as_core_event()? {
        CoreEventSpace::NoteOn(e) => Some(MidiEventKind::NoteOn {
            channel: channel(e.channel()),
            note: key(e.key())?,
            velocity: to_7_bits(e.velocity()).max(1),
        }),
        CoreEventSpace::NoteOff(e) => Some(MidiEventKind::NoteOff {
            channel: channel(e.channel()),
            note: key(e.key())?,
            velocity: to_7_bits(e.velocity()),
        }),
        CoreEventSpace::NoteExpression(e) => {
            // Only a member channel has a single note, which this can be for.
            let channel = Some(channel(e.channel())).filter(|&c| c != MPE_MASTER_CHANNEL)?;
            let expression = e.expression_type()?;
            let kind = ExpressionKind::ALL.into_iter().find(|&k| clap_type(k) == expression)?;
            Some(kind.message(channel, kind.to_midi(e.value() as f32)))
        }
        CoreEventSpace::Midi(e) => MidiEventKind::from_bytes(&e.data()),
        _ => None,
    }
}

fn clap_type(kind: ExpressionKind) -> NoteExpressionType {
    match kind {
        ExpressionKind::PitchBend => NoteExpressionType::Tuning,
        ExpressionKind::Slide => NoteExpressionType::Brightness,
        ExpressionKind::Pressure => NoteExpressionType::Pressure,
    }
}

fn push_expression(
    events: &mut EventBuffer,
    time: u32,
    notes: Pckn,
    kind: ExpressionKind,
    value: f32,
) {
    if (events.len() as usize) < MAX_BLOCK_EVENTS {
        events.push(&NoteExpressionEvent::new(time, notes, clap_type(kind), value.into()));
    }
}

fn pckn(channel: u8, note: u8) -> Pckn {
    Pckn::new(0u16, u16::from(channel & 0x0F), u16::from(note & 0x7F), Match::All)
}

fn from_7_bits(value: u8) -> f64 {
    f64::from(value & 0x7F) / 127.0
}

#[cfg(test)]
mod tests {
    use daw_core::ExpressionKind::{PitchBend, Slide};

    use super::*;

    const ON: MidiEventKind = MidiEventKind::NoteOn { channel: 2, note: 60, velocity: 100 };
    const OFF: MidiEventKind = MidiEventKind::NoteOff { channel: 2, note: 60, velocity: 30 };

    fn there_and_back(dialects: NoteDialects, kinds: &[MidiEventKind]) -> Vec<MidiEventKind> {
        let mut input = NoteInput::new(Some(dialects));
        let mut events = EventBuffer::with_capacity(MAX_BLOCK_EVENTS);
        for &kind in kinds {
            input.push(&mut events, MidiEvent { sample_offset: 0, kind });
        }
        events.iter().filter_map(to_midi).collect()
    }

    #[test]
    fn plugins_that_take_midi_get_all_of_it() {
        let kinds = [
            PitchBend.message(2, 12000),
            MidiEventKind::ChannelPressure { channel: 2, value: 9 },
            MidiEventKind::PolyPressure { channel: 2, note: 60, value: 7 },
            ON,
            OFF,
        ];
        assert_eq!(there_and_back(NoteDialects::CLAP | NoteDialects::MIDI, &kinds), kinds);
        assert_eq!(there_and_back(NoteDialects::MIDI_MPE, &kinds), kinds);
    }

    #[test]
    fn other_plugins_get_note_expression_after_the_start_of_the_note() {
        let bend = PitchBend.message(2, 12000);
        let slide = Slide.message(2, 100);
        let master = PitchBend.message(0, 0);
        assert_eq!(
            there_and_back(NoteDialects::CLAP, &[bend, master, ON, slide, OFF]),
            [bend, master, ON, bend, slide, OFF]
        );
    }

    #[test]
    fn a_full_block_still_takes_the_end_of_a_note() {
        for kind in ExpressionKind::ALL {
            let mut kinds = vec![kind.message(2, 1); MAX_BLOCK_EVENTS * 2];
            kinds.push(OFF);
            let heard = there_and_back(NoteDialects::MIDI, &kinds);
            assert_eq!(heard.last(), Some(&OFF), "{kind:?}");
        }
    }
}
