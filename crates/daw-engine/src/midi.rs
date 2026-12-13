//! Cross-platform MIDI I/O manager built on `midir` (CoreMIDI, WinMM, ALSA).
//!
//! Incoming MIDI events are pushed into a lock-free `rtrb` ring buffer consumed by
//! [`crate::graph::AudioGraph`] on the real-time audio thread. Outgoing MIDI events
//! produced by the audio thread are drained and transmitted on the UI/host thread.

use std::sync::Arc;

use daw_core::{MidiConfig, MidiEventKind};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use parking_lot::Mutex;

/// Incoming external MIDI event tagged with its 0-based port index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncomingMidiEvent {
    pub port_idx: usize,
    pub event: MidiEventKind,
}

/// Outgoing external MIDI event tagged with its 0-based target port index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutgoingMidiEvent {
    pub port_idx: usize,
    pub event: MidiEventKind,
}

/// Enumerate available system MIDI input port names.
pub fn list_midi_input_ports() -> Vec<String> {
    let Ok(midi_in) = MidiInput::new("daw-probe-in") else {
        return Vec::new();
    };
    midi_in
        .ports()
        .iter()
        .filter_map(|p| midi_in.port_name(p).ok())
        .collect()
}

/// Enumerate available system MIDI output port names.
pub fn list_midi_output_ports() -> Vec<String> {
    let Ok(midi_out) = MidiOutput::new("daw-probe-out") else {
        return Vec::new();
    };
    midi_out
        .ports()
        .iter()
        .filter_map(|p| midi_out.port_name(p).ok())
        .collect()
}

/// Parse a raw 3-byte MIDI channel message into a [`MidiEventKind`].
pub fn parse_raw_midi(bytes: &[u8]) -> Option<MidiEventKind> {
    if bytes.len() < 3 {
        return None;
    }
    let status = bytes[0] & 0xF0;
    let channel = bytes[0] & 0x0F;
    let data1 = bytes[1] & 0x7F;
    let data2 = bytes[2] & 0x7F;
    match status {
        0x90 => {
            if data2 == 0 {
                Some(MidiEventKind::NoteOff {
                    channel,
                    note: data1,
                    velocity: 0,
                })
            } else {
                Some(MidiEventKind::NoteOn {
                    channel,
                    note: data1,
                    velocity: data2,
                })
            }
        }
        0x80 => Some(MidiEventKind::NoteOff {
            channel,
            note: data1,
            velocity: data2,
        }),
        0xB0 => Some(MidiEventKind::ControlChange {
            channel,
            controller: data1,
            value: data2,
        }),
        _ => None,
    }
}

/// Encode a [`MidiEventKind`] into a raw 3-byte MIDI message.
pub fn encode_raw_midi(event: MidiEventKind) -> [u8; 3] {
    match event {
        MidiEventKind::NoteOn {
            channel,
            note,
            velocity,
        } => [0x90 | (channel & 0x0F), note & 0x7F, velocity & 0x7F],
        MidiEventKind::NoteOff {
            channel,
            note,
            velocity,
        } => [0x80 | (channel & 0x0F), note & 0x7F, velocity & 0x7F],
        MidiEventKind::ControlChange {
            channel,
            controller,
            value,
        } => [0xB0 | (channel & 0x0F), controller & 0x7F, value & 0x7F],
    }
}

/// Active MIDI input/output connections owned by [`crate::AudioEngine`] on the UI thread.
pub struct MidiRuntime {
    input_names: Vec<String>,
    output_names: Vec<String>,
    _input_conns: Vec<MidiInputConnection<()>>,
    output_conns: Vec<Option<MidiOutputConnection>>,
    midi_in_tx: Arc<Mutex<rtrb::Producer<IncomingMidiEvent>>>,
    midi_out_rx: rtrb::Consumer<OutgoingMidiEvent>,
}

impl MidiRuntime {
    pub fn open(
        cfg: &MidiConfig,
        midi_in_tx: rtrb::Producer<IncomingMidiEvent>,
        midi_out_rx: rtrb::Consumer<OutgoingMidiEvent>,
    ) -> Self {
        let mut rt = Self {
            input_names: Vec::new(),
            output_names: Vec::new(),
            _input_conns: Vec::new(),
            output_conns: Vec::new(),
            midi_in_tx: Arc::new(Mutex::new(midi_in_tx)),
            midi_out_rx,
        };
        rt.reconfigure(cfg);
        rt
    }

    /// Re-open MIDI input and output connections according to `cfg`.
    pub fn reconfigure(&mut self, cfg: &MidiConfig) {
        self._input_conns.clear();
        self.output_conns.clear();
        self.input_names = list_midi_input_ports();
        self.output_names = list_midi_output_ports();

        // Open enabled MIDI input ports
        for (port_idx, name) in self.input_names.iter().enumerate() {
            if !cfg.is_input_enabled(name) {
                continue;
            }
            let Ok(mut midi_in) = MidiInput::new("daw-in") else {
                break;
            };
            midi_in.ignore(Ignore::SysexAndTime);
            let ports = midi_in.ports();
            let Some(port) = ports.get(port_idx) else {
                continue;
            };
            let tx = Arc::clone(&self.midi_in_tx);
            if let Ok(conn) = midi_in.connect(
                port,
                &format!("daw-in-{port_idx}"),
                move |_stamp, msg, _| {
                    if let Some(event) = parse_raw_midi(msg) {
                        let _ = tx.lock().push(IncomingMidiEvent { port_idx, event });
                    }
                },
                (),
            ) {
                self._input_conns.push(conn);
            }
        }

        // Open enabled MIDI output ports
        for (port_idx, name) in self.output_names.iter().enumerate() {
            if !cfg.is_output_enabled(name) {
                self.output_conns.push(None);
                continue;
            }
            let conn = MidiOutput::new("daw-out").ok().and_then(|midi_out| {
                let ports = midi_out.ports();
                let port = ports.get(port_idx)?;
                midi_out.connect(port, &format!("daw-out-{port_idx}")).ok()
            });
            self.output_conns.push(conn);
        }
    }

    /// Drain queued outgoing MIDI events from the audio thread and send them to hardware ports.
    pub fn flush_outgoing(&mut self) {
        while let Ok(out) = self.midi_out_rx.pop() {
            if let Some(Some(conn)) = self.output_conns.get_mut(out.port_idx) {
                let bytes = encode_raw_midi(out.event);
                let _ = conn.send(&bytes);
            }
        }
    }

    pub fn input_port_names(&self) -> &[String] {
        &self.input_names
    }

    pub fn output_port_names(&self) -> &[String] {
        &self.output_names
    }

    pub fn resolve_input_port(&self, name: &str) -> Option<usize> {
        self.input_names.iter().position(|n| n == name)
    }

    pub fn resolve_output_port(&self, name: &str) -> Option<usize> {
        self.output_names.iter().position(|n| n == name)
    }

    pub fn has_active_outputs(&self) -> bool {
        self.output_conns.iter().any(Option::is_some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_midi_parse_and_encode_roundtrip() {
        let note_on = MidiEventKind::NoteOn {
            channel: 2,
            note: 60,
            velocity: 100,
        };
        assert_eq!(parse_raw_midi(&encode_raw_midi(note_on)), Some(note_on));

        // NoteOn with velocity 0 is treated as NoteOff
        assert_eq!(
            parse_raw_midi(&[0x90, 64, 0]),
            Some(MidiEventKind::NoteOff {
                channel: 0,
                note: 64,
                velocity: 0
            })
        );

        let cc = MidiEventKind::ControlChange {
            channel: 5,
            controller: 74,
            value: 127,
        };
        assert_eq!(parse_raw_midi(&encode_raw_midi(cc)), Some(cc));
    }
}
