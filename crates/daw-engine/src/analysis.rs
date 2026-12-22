//! Objective description of rendered audio: loudness, peaks, stereo width, and spectrum.

use realfft::RealFftPlanner;

/// Name and frequency range (Hz) of each spectrum band.
pub const BANDS: [(&str, f64, f64); 6] = [
    ("sub", 20.0, 60.0),
    ("bass", 60.0, 250.0),
    ("low_mid", 250.0, 500.0),
    ("mid", 500.0, 2_000.0),
    ("high_mid", 2_000.0, 6_000.0),
    ("high", 6_000.0, 20_000.0),
];

const FFT_SIZE: usize = 4096;
/// Level reported for silence.
const FLOOR_DB: f64 = -120.0;

#[derive(Debug, Clone, PartialEq)]
pub struct AudioAnalysis {
    /// Integrated loudness (ITU-R BS.1770, gated); `None` when too short or silent.
    pub lufs: Option<f64>,
    pub peak_db: f64,
    pub rms_db: f64,
    /// Samples at or above full scale.
    pub clipped: usize,
    /// `1` = mono, `0` = unrelated channels, negative = phase problems.
    pub correlation: f64,
    /// Share of the total energy in each of [`BANDS`], in dB (`0` = all of it).
    pub bands_db: [f64; BANDS.len()],
}

/// Analyze interleaved stereo audio.
pub fn analyze(stereo: &[f32], sample_rate: u32) -> AudioAnalysis {
    let (mut peak, mut clipped) = (0.0f64, 0);
    let (mut ll, mut rr, mut lr) = (0.0f64, 0.0f64, 0.0f64);
    for frame in stereo.chunks_exact(2) {
        let (l, r) = (frame[0] as f64, frame[1] as f64);
        let loudest = l.abs().max(r.abs());
        peak = peak.max(loudest);
        clipped += usize::from(loudest >= 1.0);
        ll += l * l;
        rr += r * r;
        lr += l * r;
    }
    let frames = (stereo.len() / 2).max(1) as f64;
    let energy = (ll * rr).sqrt();
    AudioAnalysis {
        lufs: integrated_loudness(stereo, sample_rate as f64),
        peak_db: power_db(peak * peak),
        rms_db: power_db((ll + rr) / (2.0 * frames)),
        clipped,
        correlation: if energy > 0.0 { lr / energy } else { 1.0 },
        bands_db: band_levels(stereo, sample_rate as f64),
    }
}

fn power_db(power: f64) -> f64 {
    (10.0 * power.log10()).max(FLOOR_DB)
}

/// Second-order filter section (transposed direct form II).
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The two BS.1770 "K-weighting" stages, designed for any sample rate.
fn k_weighting(sample_rate: f64) -> [Biquad; 2] {
    let shelf = {
        let k = (std::f64::consts::PI * 1_681.974_450_955_533 / sample_rate).tan();
        let q = 0.707_175_236_955_419_6;
        let high = 10f64.powf(3.999_843_853_973_347 / 20.0);
        let band = high.powf(0.499_666_774_154_541_6);
        let norm = 1.0 + k / q + k * k;
        Biquad {
            b: [
                (high + band * k / q + k * k) / norm,
                2.0 * (k * k - high) / norm,
                (high - band * k / q + k * k) / norm,
            ],
            a: [2.0 * (k * k - 1.0) / norm, (1.0 - k / q + k * k) / norm],
            z: [0.0; 2],
        }
    };
    let high_pass = {
        let k = (std::f64::consts::PI * 38.135_470_876_024_44 / sample_rate).tan();
        let q = 0.500_327_037_323_877_3;
        let norm = 1.0 + k / q + k * k;
        Biquad {
            b: [1.0, -2.0, 1.0],
            a: [2.0 * (k * k - 1.0) / norm, (1.0 - k / q + k * k) / norm],
            z: [0.0; 2],
        }
    };
    [shelf, high_pass]
}

fn integrated_loudness(stereo: &[f32], sample_rate: f64) -> Option<f64> {
    /// Gating blocks are 400 ms long and start every 100 ms.
    const STEPS_PER_BLOCK: usize = 4;
    let loudness = |power: f64| -0.691 + 10.0 * power.log10();
    let mean = |blocks: &[f64]| blocks.iter().sum::<f64>() / blocks.len() as f64;

    let step = (sample_rate * 0.1) as usize;
    let mut left = k_weighting(sample_rate);
    let mut right = k_weighting(sample_rate);
    let steps: Vec<f64> = stereo
        .chunks_exact(step.max(1) * 2)
        .map(|chunk| {
            let power: f64 = chunk
                .chunks_exact(2)
                .map(|frame| {
                    let l = left.iter_mut().fold(frame[0] as f64, |x, f| f.run(x));
                    let r = right.iter_mut().fold(frame[1] as f64, |x, f| f.run(x));
                    l * l + r * r
                })
                .sum();
            power / step as f64
        })
        .collect();

    let mut blocks: Vec<f64> = steps.windows(STEPS_PER_BLOCK).map(mean).collect();
    blocks.retain(|&power| loudness(power) > -70.0);
    if blocks.is_empty() {
        return None;
    }
    let relative_gate = loudness(mean(&blocks)) - 10.0;
    blocks.retain(|&power| loudness(power) > relative_gate);
    Some(loudness(mean(&blocks)))
}

fn band_levels(stereo: &[f32], sample_rate: f64) -> [f64; BANDS.len()] {
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut powers = [0.0f64; BANDS.len()];
    // The last window reaches exactly to the end, overlapping the one before if it must. Audio
    // shorter than a window is padded with silence.
    let last = (stereo.len() / 2).saturating_sub(FFT_SIZE);
    for start in (0..last).step_by(FFT_SIZE).chain([last]) {
        let window = &stereo[start * 2..stereo.len().min((start + FFT_SIZE) * 2)];
        let frames = window.len() / 2;
        // Channels are analyzed separately: summing them first would cancel wide sounds.
        for channel in 0..2 {
            input.fill(0.0);
            for (i, (x, frame)) in input.iter_mut().zip(window.chunks_exact(2)).enumerate() {
                let phase = std::f32::consts::TAU * i as f32 / frames as f32;
                *x = frame[channel] * (0.5 - 0.5 * phase.cos());
            }
            if fft.process(&mut input, &mut spectrum).is_err() {
                continue;
            }
            for (bin, value) in spectrum.iter().enumerate() {
                let hz = bin as f64 * sample_rate / FFT_SIZE as f64;
                if let Some(band) = BANDS.iter().position(|&(_, lo, hi)| (lo..hi).contains(&hz)) {
                    powers[band] += value.norm_sqr() as f64;
                }
            }
        }
    }
    let total: f64 = powers.iter().sum();
    powers.map(|p| {
        if total > 0.0 {
            power_db(p / total)
        } else {
            FLOOR_DB
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn tone(hz: f64, level: f64, right: f64) -> Vec<f32> {
        (0..SR as usize * 3)
            .flat_map(|i| {
                let x = level * (std::f64::consts::TAU * hz * i as f64 / SR as f64).sin();
                [x as f32, (x * right) as f32]
            })
            .collect()
    }

    #[test]
    fn matches_the_bs1770_reference_tone() {
        // A 997 Hz full-scale sine in one channel measures -3.01 LUFS by definition.
        let a = analyze(&tone(997.0, 1.0, 0.0), SR);
        assert!((a.lufs.unwrap() + 3.01).abs() < 0.05, "{a:?}");
        assert!(a.peak_db.abs() < 0.01);
    }

    #[test]
    fn short_and_late_sounds_have_a_spectrum() {
        let short = &tone(1_000.0, 0.5, 1.0)[..3_000 * 2];
        let a = analyze(short, SR);
        assert!(a.bands_db[3] > -0.1, "{a:?}");

        let mut late = vec![0.0; FFT_SIZE * 2];
        late.extend(short);
        let a = analyze(&late, SR);
        assert!(a.bands_db[3] > -0.1, "{a:?}");
        assert_eq!(analyze(&[], SR).bands_db, [FLOOR_DB; BANDS.len()]);
    }

    #[test]
    fn reports_band_stereo_and_silence() {
        let a = analyze(&tone(100.0, 0.5, -1.0), SR);
        assert!(a.bands_db[1] > -0.1 && a.bands_db[3] < -40.0, "{a:?}");
        assert!((a.correlation + 1.0).abs() < 1e-6);
        assert!((a.peak_db + 6.02).abs() < 0.05 && a.clipped == 0);

        let silence = analyze(&vec![0.0; SR as usize * 2], SR);
        assert_eq!((silence.lufs, silence.peak_db), (None, FLOOR_DB));
    }
}
