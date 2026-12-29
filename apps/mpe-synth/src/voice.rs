//! The sound: a saw wave through a low-pass filter for each note.

use std::f32::consts::{PI, TAU};

const VOICES: usize = 32;
/// Semitones either way, until the DAW sets another range. The master channel has less.
const BEND_RANGE: f32 = 48.0;
const MASTER_BEND_RANGE: f32 = 2.0;
const ATTACK_SECS: f32 = 0.008;
/// Expression comes in steps, which are smoothed to not be heard.
const SMOOTH_SECS: f32 = 0.004;
const VIBRATO_HZ: f32 = 5.5;
const VIBRATO_SEMITONES: f32 = 0.35;
const VOLUME: f32 = 0.22;

/// What applies to all notes of a MIDI channel.
#[derive(Clone, Copy)]
pub struct Channel {
    /// From -1 to 1.
    bend: f32,
    bend_range: f32,
    pub slide: f32,
    pub pressure: f32,
    /// The registered parameter that data is for.
    parameter: (u8, u8),
}

impl Channel {
    fn new(index: usize) -> Self {
        let bend_range = if index == 0 { MASTER_BEND_RANGE } else { BEND_RANGE };
        Self { bend: 0.0, bend_range, slide: 0.5, pressure: 0.0, parameter: (127, 127) }
    }

    fn semitones(&self) -> f32 {
        self.bend * self.bend_range
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    channel: u8,
    key: u8,
    velocity: f32,
    is_held: bool,
    level: f32,
    /// What the level is multiplied by for each sample once the key is let go.
    decay: f32,
    phase: f32,
    vibrato: f32,
    semitones: f32,
    slide: f32,
    pressure: f32,
    /// State of the filter.
    low: f32,
    band: f32,
}

pub struct Synth {
    sample_rate: f32,
    channels: [Channel; 16],
    voices: [Voice; VOICES],
}

impl Default for Synth {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            channels: std::array::from_fn(Channel::new),
            voices: [Voice::default(); VOICES],
        }
    }
}

/// How long a note rings, by how fast its key is let go.
fn release_secs(velocity: f32) -> f32 {
    3.0 * 0.01f32.powf(velocity.clamp(0.0, 1.0))
}

/// Cutoff of the filter, over six octaves.
fn cutoff_hz(slide: f32) -> f32 {
    180.0 * 2f32.powf(slide.clamp(0.0, 1.0) * 6.0)
}

impl Synth {
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
    }

    pub fn silence(&mut self) {
        self.voices = [Voice::default(); VOICES];
    }

    pub fn is_silent(&self) -> bool {
        self.voices.iter().all(|voice| voice.level == 0.0 && !voice.is_held)
    }

    pub fn channel(&mut self, channel: u8) -> &mut Channel {
        &mut self.channels[usize::from(channel & 0x0F)]
    }

    pub fn bend(&mut self, channel: u8, value: f32) {
        self.channel(channel).bend = value * 2.0 - 1.0;
    }

    pub fn control(&mut self, channel: u8, controller: u8, value: f32) {
        let data = (value * 127.0).round() as u8;
        let state = self.channel(channel);
        match controller {
            74 => state.slide = value,
            101 => state.parameter.0 = data,
            100 => state.parameter.1 = data,
            6 if state.parameter == (0, 0) => state.bend_range = f32::from(data),
            120 | 123 => self.note_off(Some(channel), None, 1.0),
            _ => {}
        }
    }

    pub fn note_on(&mut self, channel: u8, key: u8, velocity: f32) {
        let Channel { slide, pressure, .. } = *self.channel(channel);
        let semitones = self.semitones(channel);
        // One that is silent, or else the quietest that was let go.
        let rank = |voice: &Voice| (voice.is_held, voice.level);
        let voice = self
            .voices
            .iter_mut()
            .min_by(|a, b| rank(a).partial_cmp(&rank(b)).unwrap_or(std::cmp::Ordering::Equal));
        if let Some(voice) = voice {
            *voice = Voice {
                channel,
                key,
                velocity,
                is_held: true,
                semitones,
                slide,
                pressure,
                ..Voice::default()
            };
        }
    }

    /// `None` stands for all channels or keys.
    pub fn note_off(&mut self, channel: Option<u8>, key: Option<u8>, velocity: f32) {
        // A thousandth of the level is as good as nothing.
        let decay = 0.001f32.powf(1.0 / (release_secs(velocity) * self.sample_rate));
        for voice in self.voices.iter_mut().filter(|voice| {
            voice.is_held
                && channel.is_none_or(|channel| channel == voice.channel)
                && key.is_none_or(|key| key == voice.key)
        }) {
            voice.is_held = false;
            voice.decay = decay;
        }
    }

    /// The bend of a channel, with that of the master channel, which is for all notes.
    fn semitones(&self, channel: u8) -> f32 {
        let own = self.channels[usize::from(channel & 0x0F)].semitones();
        if channel == 0 { own } else { own + self.channels[0].semitones() }
    }

    pub fn next_sample(&mut self) -> f32 {
        let step = 1.0 / self.sample_rate;
        let smooth = 1.0 - (-step / SMOOTH_SECS).exp();
        let mut sum = 0.0;
        for i in 0..VOICES {
            if !self.voices[i].is_held && self.voices[i].level == 0.0 {
                continue;
            }
            let semitones = self.semitones(self.voices[i].channel);
            let voice = &mut self.voices[i];
            let channel = &self.channels[usize::from(voice.channel & 0x0F)];
            // Once let go, a note stays as it is: the channel may be reset for the next one.
            if voice.is_held {
                voice.semitones += (semitones - voice.semitones) * smooth;
                voice.slide += (channel.slide - voice.slide) * smooth;
                voice.pressure += (channel.pressure - voice.pressure) * smooth;
                voice.level = (voice.level + step / ATTACK_SECS).min(1.0);
            } else {
                voice.level *= voice.decay;
                if voice.level < 0.001 {
                    *voice = Voice::default();
                    continue;
                }
            }
            sum += voice.next_sample(step);
        }
        (sum * VOLUME).tanh()
    }
}

impl Voice {
    fn next_sample(&mut self, step: f32) -> f32 {
        self.vibrato = (self.vibrato + VIBRATO_HZ * step).fract();
        let depth = VIBRATO_SEMITONES * ((self.pressure - 0.5) * 2.0).max(0.0);
        let vibrato = depth * (self.vibrato * TAU).sin();
        let note = f32::from(self.key) + self.semitones + vibrato;
        let hz = (440.0 * 2f32.powf((note - 69.0) / 12.0)).min(0.4 / step);
        let width = hz * step;
        self.phase = (self.phase + width).fract();
        let saw = 2.0 * self.phase - 1.0 - smooth_jump(self.phase, width);

        // State variable filter (Andrew Simper).
        let g = (PI * (cutoff_hz(self.slide) * step).min(0.45)).tan();
        let damping = 0.6;
        let a = 1.0 / (1.0 + g * (g + damping));
        let high = saw - self.low;
        let band = a * (self.band + g * high);
        let low = self.low + g * band;
        self.band = 2.0 * band - self.band;
        self.low = 2.0 * low - self.low;

        let loudness = 0.25 + 0.75 * self.pressure;
        low * loudness * self.level * (0.3 + 0.7 * self.velocity)
    }
}

/// Takes the edge off the jump of the saw wave, which would sound like other notes (PolyBLEP).
fn smooth_jump(phase: f32, width: f32) -> f32 {
    if phase < width {
        let t = phase / width;
        2.0 * t - t * t - 1.0
    } else if phase > 1.0 - width {
        let t = (phase - 1.0) / width;
        t * t + 2.0 * t + 1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 48_000;

    fn rms(sound: &[f32]) -> f32 {
        (sound.iter().map(|s| s * s).sum::<f32>() / sound.len() as f32).sqrt()
    }

    /// A second of a note on channel 1 after `set_up`.
    fn play(set_up: impl Fn(&mut Synth)) -> (Synth, Vec<f32>) {
        let mut synth = Synth::default();
        synth.note_on(1, 60, 0.8);
        set_up(&mut synth);
        let sound = (0..RATE).map(|_| synth.next_sample()).collect();
        (synth, sound)
    }

    fn hz(sound: &[f32]) -> usize {
        sound.windows(2).filter(|s| s[0] < 0.0 && s[1] >= 0.0).count()
    }

    #[test]
    fn bend_changes_the_pitch_of_its_channel_only() {
        let dull = |synth: &mut Synth| synth.channel(1).slide = 0.1;
        assert!(hz(&play(dull).1).abs_diff(262) <= 2);
        // 12 of 48 semitones.
        let up = play(|s| (dull(s), s.bend(1, 0.625)).1).1;
        assert!(hz(&up).abs_diff(523) <= 4, "{}", hz(&up));
        assert!(hz(&play(|s| (dull(s), s.bend(2, 0.9)).1).1).abs_diff(262) <= 2);
        // The DAW sets the range to 12.
        let range = |s: &mut Synth| {
            for (cc, value) in [(101, 0.0), (100, 0.0), (6, 12.0 / 127.0)] {
                s.control(1, cc, value);
            }
        };
        let up = play(|s| (dull(s), range(s), s.bend(1, 1.0)).2).1;
        assert!(hz(&up).abs_diff(523) <= 4, "{}", hz(&up));
    }

    #[test]
    fn slide_makes_it_brighter_and_pressure_louder() {
        let edges = |sound: &[f32]| {
            let steps: Vec<f32> = sound.windows(2).map(|s| s[1] - s[0]).collect();
            rms(&steps) / rms(sound)
        };
        let slide = |value| play(move |s| s.control(1, 74, value)).1;
        assert!(edges(&slide(1.0)) > 3.0 * edges(&slide(0.0)));
        let press = |value| play(move |s| s.channel(1).pressure = value).1;
        assert!(rms(&press(1.0)) > 2.5 * rms(&press(0.0)));
    }

    #[test]
    fn a_note_let_go_slowly_rings_longer() {
        let ring = |velocity| {
            let (mut synth, _) = play(|_| {});
            synth.note_off(Some(1), Some(60), velocity);
            // The next note of the channel does not change it.
            synth.bend(1, 1.0);
            let samples = std::iter::repeat_with(|| synth.next_sample()).take(4 * RATE);
            let length = samples.collect::<Vec<_>>();
            assert!(synth.is_silent());
            length.iter().rposition(|s| *s != 0.0).unwrap() as f32 / RATE as f32
        };
        assert!(ring(0.0) > 2.5 && ring(1.0) < 0.1, "{} {}", ring(0.0), ring(1.0));
    }

    #[test]
    fn many_notes_stay_in_range() {
        let mut synth = Synth::default();
        for key in 0..100 {
            synth.note_on(key % 16, 20 + key, 1.0);
            synth.channel(key % 16).pressure = 1.0;
            synth.channel(key % 16).slide = 1.0;
        }
        assert!((0..RATE).all(|_| synth.next_sample().abs() <= 1.0));
    }
}
