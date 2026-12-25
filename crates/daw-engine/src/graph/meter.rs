//! Measures what a track puts out.
//!
//! How the levels rise, hold and fall is decided here, block by block, so that a meter shows the
//! same however often it is drawn, and a peak between two frames is not missed.

use daw_core::{ChannelLevel, MeterLevel};

/// Time constant of the average power: "Fast" of sound level meters (IEC 61672).
const RMS_SECS: f32 = 0.125;
/// How long the highest peak is held.
const HOLD_SECS: f32 = 1.5;
/// Below -80 dB, the meter is at its end.
const SILENCE: f32 = 1e-4;
/// Keeps a broken plugin's output from filling the meter for ever.
const LOUDEST: f32 = 1e3;

/// How meters move over a chunk of some number of frames.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Ballistics {
    frames: usize,
    sample_rate: u32,
    hold_frames: usize,
    /// What is left of a peak after the chunk. The average power falls just as fast (35 dB per
    /// second), so that it stays below the peak.
    fall: f32,
}

impl Ballistics {
    /// Prepare for a chunk of `frames`. Costs nothing if it is as long as the one before.
    pub(super) fn set_chunk(&mut self, frames: usize, sample_rate: u32) {
        if (self.frames, self.sample_rate) == (frames, sample_rate) {
            return;
        }
        let rate = sample_rate.max(1) as f32;
        *self = Self {
            frames,
            sample_rate,
            hold_frames: (HOLD_SECS * rate) as usize,
            fall: (-(frames as f32) / (2.0 * RMS_SECS * rate)).exp(),
        };
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ChannelMeter {
    peak: f32,
    held: f32,
    /// Frames for which `held` stays.
    hold_left: usize,
    mean_square: f32,
}

impl ChannelMeter {
    fn update(&mut self, peak: f32, mean_square: f32, ballistics: &Ballistics) {
        let fall = ballistics.fall;
        let audible = |level: f32| if level < SILENCE { 0.0 } else { level };
        self.peak = audible(peak.max(self.peak * fall));
        if self.peak >= self.held {
            self.held = self.peak;
            self.hold_left = ballistics.hold_frames;
        } else if self.hold_left > ballistics.frames {
            self.hold_left -= ballistics.frames;
        } else {
            self.hold_left = 0;
            self.held = audible(self.peak.max(self.held * fall));
        }
        let kept = fall * fall;
        self.mean_square = self.mean_square * kept + mean_square * (1.0 - kept);
        if self.peak == 0.0 {
            self.mean_square = 0.0;
        }
    }

    fn level(&self) -> ChannelLevel {
        ChannelLevel {
            peak: self.peak,
            held: self.held,
            rms: self.mean_square.sqrt().min(self.peak),
        }
    }
}

/// The meter of a track.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Meter {
    left: ChannelMeter,
    right: ChannelMeter,
}

impl Meter {
    /// Take in a chunk the track put out.
    pub(super) fn measure(&mut self, left: &[f32], right: &[f32], ballistics: &Ballistics) {
        for (meter, samples) in [(&mut self.left, left), (&mut self.right, right)] {
            let (peak, mean_square) = measure(samples);
            meter.update(peak, mean_square, ballistics);
        }
    }

    /// Take in a chunk of silence.
    pub(super) fn fall(&mut self, ballistics: &Ballistics) {
        for meter in [&mut self.left, &mut self.right] {
            if meter.held > 0.0 {
                meter.update(0.0, 0.0, ballistics);
            }
        }
    }

    pub(super) fn level(&self) -> MeterLevel {
        MeterLevel { left: self.left.level(), right: self.right.level() }
    }
}

/// The loudest sample and the mean square of `samples`.
fn measure(samples: &[f32]) -> (f32, f32) {
    // Separate sums let the compiler use vector instructions.
    const LANES: usize = 32;
    let mut peaks = [0.0f32; LANES];
    let mut sums = [0.0f32; LANES];
    let (chunks, rest) = samples.as_chunks::<LANES>();
    for chunk in chunks {
        for lane in 0..LANES {
            peaks[lane] = peaks[lane].max(chunk[lane].abs());
            sums[lane] += chunk[lane] * chunk[lane];
        }
    }
    for (lane, sample) in rest.iter().enumerate() {
        peaks[lane] = peaks[lane].max(sample.abs());
        sums[lane] += sample * sample;
    }
    let peak = peaks.into_iter().fold(0.0, f32::max).min(LOUDEST);
    let mean_square = sums.iter().sum::<f32>() / samples.len().max(1) as f32;
    // Infinite, or not a number.
    let mean_square = if mean_square.is_finite() { mean_square.min(peak * peak) } else { 0.0 };
    (peak, mean_square)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn play(meter: &mut Meter, samples: &[f32], block: usize) {
        let mut ballistics = Ballistics::default();
        for chunk in samples.chunks(block) {
            ballistics.set_chunk(chunk.len(), RATE);
            meter.measure(chunk, chunk, &ballistics);
        }
    }

    fn sine(secs: f32, amplitude: f32) -> Vec<f32> {
        let step = std::f32::consts::TAU * 1000.0 / RATE as f32;
        (0..(secs * RATE as f32) as usize).map(|i| amplitude * (i as f32 * step).sin()).collect()
    }

    fn db(level: f32) -> f32 {
        20.0 * level.log10()
    }

    #[test]
    fn a_sine_shows_its_peak_and_an_rms_3_db_below() {
        for block in [32, 480, 511, 4096] {
            let mut meter = Meter::default();
            play(&mut meter, &sine(2.0, 0.5), block);
            let level = meter.level().left;
            assert!((db(level.peak) + 6.02).abs() < 0.05, "{block}: {level:?}");
            assert!((db(level.rms) + 9.03).abs() < 0.1, "{block}: {level:?}");
            assert_eq!(level, meter.level().right);
        }
    }

    #[test]
    fn a_single_sample_shows_in_full_and_is_held() {
        let mut samples = vec![0.0; RATE as usize / 2];
        samples[7] = -0.8;
        let mut meter = Meter::default();
        play(&mut meter, &samples[..256], 256);
        assert_eq!(meter.level().left.peak, 0.8);
        play(&mut meter, &samples[256..], 256);
        let level = meter.level().left;
        assert_eq!(level.held, 0.8);
        assert!((db(level.peak / 0.8) + 17.3).abs() < 0.3, "{level:?}");
        assert!(level.rms < level.peak);
    }

    #[test]
    fn falls_as_fast_with_any_block_size_and_ends_at_zero() {
        let after = |secs: f32, block| {
            let mut meter = Meter::default();
            play(&mut meter, &[1.0; 480], 480);
            play(&mut meter, &vec![0.0; (secs * RATE as f32) as usize], block);
            meter.level()
        };
        let (small, large) = (after(0.96, 48).left, after(0.96, 1920).left);
        assert!((db(small.peak) - db(large.peak)).abs() < 0.01, "{small:?} {large:?}");
        assert!((db(small.rms) - db(large.rms)).abs() < 0.01, "{small:?} {large:?}");
        assert!(after(4.5, 512).is_silent());
        assert_eq!(after(4.5, 512), MeterLevel::default());
    }

    #[test]
    fn recovers_from_a_plugin_that_puts_out_garbage() {
        let mut meter = Meter::default();
        play(&mut meter, &[f32::NAN, f32::INFINITY, 1e30, 0.5], 4);
        assert!(meter.level().left.peak.is_finite());
        play(&mut meter, &vec![0.0; RATE as usize * 6], 512);
        assert_eq!(meter.level(), MeterLevel::default());
        play(&mut meter, &sine(1.0, 0.5), 512);
        assert!((db(meter.level().left.rms) + 9.03).abs() < 0.1);
    }
}
