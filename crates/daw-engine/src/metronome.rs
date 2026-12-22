//! Metronome click: a short decaying sine on every beat, higher on the first beat of a bar.

use daw_core::MetronomeConfig;

const BAR_HZ: f32 = 1_600.0;
const BEAT_HZ: f32 = 1_000.0;
const CLICK_SECS: f32 = 0.05;
const SILENCE: f32 = 1e-4;

pub(crate) struct Metronome {
    pub config: MetronomeConfig,
    /// At least 1.
    pub beats_per_bar: u32,
    level: f32,
    decay: f32,
    phase: f32,
    phase_step: f32,
}

impl Metronome {
    pub fn new() -> Self {
        Self {
            config: MetronomeConfig::default(),
            beats_per_bar: 4,
            level: 0.0,
            decay: 0.0,
            phase: 0.0,
            phase_step: 0.0,
        }
    }

    /// Whether the last click is still ringing out.
    #[inline]
    pub fn is_sounding(&self) -> bool {
        self.level > 0.0
    }

    /// Length in samples of a count-in ending at `position`. When `position` is on a beat, the
    /// count-in starts exactly on one too, so its first click is not lost to rounding.
    pub fn count_in_samples(&self, bars: u32, position: u64, sample_rate: f64, bpm: f64) -> u64 {
        let beats = bars as i64 * self.beats_per_bar as i64;
        let position = position as i64;
        let nearest = (position as f64 / (60.0 / bpm * sample_rate)).round() as i64;
        let samples = if beat_to_sample(nearest, sample_rate, bpm) == position {
            position - beat_to_sample(nearest - beats, sample_rate, bpm)
        } else {
            beat_to_sample(beats, sample_rate, bpm)
        };
        samples.max(0) as u64
    }

    /// Overwrite `out` with the clicks of the beats from timeline sample `start` on (negative
    /// while counting in to the project start), or only the end of the last click if `None`.
    pub fn render(&mut self, out: &mut [f32], start: Option<i64>, sample_rate: f64, bpm: f64) {
        let mut done = 0;
        if let Some(start) = start {
            let mut beat = (start as f64 / (60.0 / bpm * sample_rate)).floor() as i64;
            loop {
                let at = beat_to_sample(beat, sample_rate, bpm) - start;
                if at >= out.len() as i64 {
                    break;
                }
                if at >= 0 {
                    self.ring(&mut out[done..at as usize]);
                    done = at as usize;
                    self.strike(beat, sample_rate as f32);
                }
                beat += 1;
            }
        }
        self.ring(&mut out[done..]);
    }

    fn strike(&mut self, beat: i64, sample_rate: f32) {
        let hz = if beat.rem_euclid(self.beats_per_bar as i64) == 0 {
            BAR_HZ
        } else {
            BEAT_HZ
        };
        self.level = 1.0;
        self.decay = (SILENCE.ln() / (CLICK_SECS * sample_rate)).exp();
        self.phase = 0.0;
        self.phase_step = hz * std::f32::consts::TAU / sample_rate;
    }

    fn ring(&mut self, out: &mut [f32]) {
        if !self.is_sounding() {
            out.fill(0.0);
            return;
        }
        for s in out {
            *s = self.phase.sin() * self.level * self.config.volume;
            self.phase += self.phase_step;
            self.level *= self.decay;
        }
        if self.level < SILENCE {
            self.level = 0.0;
        }
    }
}

/// Signed counterpart of `daw_core::beats_to_samples`, rounding the same way.
#[inline]
fn beat_to_sample(beat: i64, sample_rate: f64, bpm: f64) -> i64 {
    ((beat as f64 * 60.0 / bpm) * sample_rate).round() as i64
}
