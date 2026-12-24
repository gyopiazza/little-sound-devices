//! Devices for tests: a tone generator and a gain.

use daw_core::{AudioProcessor, MidiBuffer, MidiEvent, MidiEventKind, ProcessContext};

/// Minimal monophonic sine-wave synthesizer for unit tests only.
pub struct TestToneSynth {
    sample_rate: f64,
    phase: f64,
    freq: f64,
    amp: f32,
    active_note: Option<u8>,
}

impl TestToneSynth {
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            phase: 0.0,
            freq: 440.0,
            amp: 0.0,
            active_note: None,
        }
    }

    fn midi_to_hz(note: u8) -> f64 {
        440.0 * 2.0f64.powf((note as f64 - 69.0) / 12.0)
    }
}

impl AudioProcessor for TestToneSynth {
    fn prepare(&mut self, sample_rate: f64, _max_block_size: usize) {
        self.sample_rate = sample_rate.max(1.0);
    }

    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi: &[MidiEvent],
        _midi_out: &mut MidiBuffer,
        _context: &ProcessContext,
    ) {
        let frames = left.len().min(right.len());
        let mut ev_idx = 0;
        for i in 0..frames {
            while ev_idx < midi.len() && midi[ev_idx].sample_offset as usize <= i {
                match midi[ev_idx].kind {
                    MidiEventKind::NoteOn { note, velocity, .. } if velocity > 0 => {
                        self.active_note = Some(note);
                        self.freq = Self::midi_to_hz(note);
                        self.amp = (velocity as f32 / 127.0) * 0.5;
                    }
                    MidiEventKind::NoteOff { note, .. }
                    | MidiEventKind::NoteOn {
                        note, velocity: 0, ..
                    } => {
                        if self.active_note == Some(note) {
                            self.active_note = None;
                            self.amp = 0.0;
                        }
                    }
                    MidiEventKind::ControlChange {
                        controller: 123, ..
                    } => {
                        self.active_note = None;
                        self.amp = 0.0;
                    }
                    _ => {}
                }
                ev_idx += 1;
            }

            if self.amp > 0.0 {
                let s = (self.phase * std::f64::consts::TAU).sin() as f32 * self.amp;
                left[i] += s;
                right[i] += s;
                self.phase = (self.phase + self.freq / self.sample_rate).fract();
            }
        }
    }
}

/// Simple stereo gain processor for testing Return / Master device chains.
pub struct GainDevice {
    pub gain: f32,
}

impl AudioProcessor for GainDevice {
    fn prepare(&mut self, _sample_rate: f64, _max_block_size: usize) {}

    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        _midi: &[MidiEvent],
        _midi_out: &mut MidiBuffer,
        _context: &ProcessContext,
    ) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            *l *= self.gain;
            *r *= self.gain;
        }
    }
}
