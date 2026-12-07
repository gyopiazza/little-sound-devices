//! Measurements that decide which lane a slice belongs to.
//!
//! The loader computes them once. Band edges and role scores stay together
//! because a kick is both.

/// Hard cap so the pattern generator and the UI stay bounded.
pub const MAX_SLICES: usize = 48;

/// Playback interpolates between a sample and the one after it, so a slice
/// shorter than this has nothing to play.
pub const MIN_SLICE_SAMPLES: usize = 2;

/// Spread of bassiness below which the slices are one sound, not a kit.
const ROLE_SPREAD: f32 = 0.08;

#[inline]
pub(crate) fn mid(left: f32, right: f32) -> f32 {
    0.5 * (left + right)
}

pub fn distinct_roles(slices: &[SliceInfo]) -> bool {
    if slices.len() < 2 {
        return false;
    }
    let mut low = f32::MAX;
    let mut high = f32::MIN;
    for slice in slices {
        let bassiness = slice.low_ratio - slice.high_ratio;
        low = low.min(bassiness);
        high = high.max(bassiness);
    }
    high - low >= ROLE_SPREAD
}

#[derive(Clone, Copy, Debug)]
pub enum Role {
    Kick,
    Snare,
    Hat,
}

#[derive(Clone, Copy, Debug)]
pub struct RoleScores {
    kick: f32,
    snare: f32,
    hat: f32,
}

impl RoleScores {
    pub const ZERO: Self = Self {
        kick: 0.0,
        snare: 0.0,
        hat: 0.0,
    };

    pub fn of(self, role: Role) -> f32 {
        match role {
            Role::Kick => self.kick,
            Role::Snare => self.snare,
            Role::Hat => self.hat,
        }
    }

    pub fn best(self) -> f32 {
        self.of(Role::Kick)
            .max(self.of(Role::Snare))
            .max(self.of(Role::Hat))
    }
}

/// What the generator knows about one slice. Playback only sees the span copied onto the lane.
#[derive(Clone, Copy, Debug)]
pub struct SliceInfo {
    pub start: usize,
    pub end: usize,
    pub brightness: f32,
    pub punch: f32,
    pub norm_gain: f32,
    /// Perceptual short-term peak loudness in LUFS (K-weighted 50 Hz HPF + 1.5 kHz shelf,
    /// matching Life's `computeLoudness`). Used for perceptual gain leveling and multi-velocity
    /// slice matching.
    pub lufs: f32,
    /// Attack-window RMS level. Lets the picker favor prominent musical hits over quiet bleed.
    pub rms: f32,
    /// Percussive transient sharpness in `0..=1` (early 15 ms attack vs trailing body).
    pub transient: f32,
    /// Share of energy below ~180 Hz in the hit window. Kicks live here.
    pub low_ratio: f32,
    /// Share of energy between ~180 Hz and ~4.5 kHz in the hit window.
    pub mid_ratio: f32,
    /// Share of energy above ~4.5 kHz in the hit window. Hats live here.
    pub high_ratio: f32,
    pub seconds: f32,
    /// Time from the slice start until the level falls through half of the
    /// attack peak. The slice span is the gap to the next onset; this is the hit.
    pub attack: f32,
}

pub fn measure(
    left: &[f32],
    right: &[f32],
    start: usize,
    end: usize,
    sample_rate: f32,
) -> SliceInfo {
    let end = end.min(left.len()).min(right.len());
    let start = start.min(end);
    let rate = sample_rate.max(1.0);
    let low_coef = one_pole_coef(180.0, rate);
    let high_coef = one_pole_coef(4_500.0, rate);

    let mut peak = 0.0f32;
    let mut sum = 0.0f64;
    let mut attack_sum = 0.0f64;
    let mut early_sum = 0.0f64;
    let mut late_sum = 0.0f64;
    let mut low_energy = 0.0f64;
    let mut mid_energy = 0.0f64;
    let mut high_energy = 0.0f64;
    let mut low = 0.0f32;
    let mut body = 0.0f32;
    let mut crossings = 0usize;
    let mut previous = 0.0f32;
    let span = end.saturating_sub(start).max(1);
    // Measure timbre primarily over the first 120 ms of the hit so a long
    // low-frequency room tail does not disguise a crisp snare or hi-hat.
    let hit_len = ((0.120 * rate) as usize).max(16).min(span);
    let hit_end = start + hit_len;
    let early_len = ((0.018 * rate) as usize).max(8).min(span);
    let early_end = start + early_len;

    for index in start..end {
        let sample = mid(left[index], right[index]);
        let sq = f64::from(sample) * f64::from(sample);
        peak = peak.max(left[index].abs()).max(right[index].abs());
        sum += sq;

        if index < hit_end {
            attack_sum += sq;
            low += low_coef * (sample - low);
            body += high_coef * (sample - body);
            let high = sample - body;
            let mid = body - low;
            low_energy += f64::from(low) * f64::from(low);
            mid_energy += f64::from(mid) * f64::from(mid);
            high_energy += f64::from(high) * f64::from(high);
            if index > start && previous.signum() != sample.signum() && sample.abs() > 1.0e-5 {
                crossings += 1;
            }
            previous = sample;
        }
        if index < early_end {
            early_sum += sq;
        } else if index < hit_end {
            late_sum += sq;
        }
    }

    let total = low_energy + mid_energy + high_energy;
    let (low_ratio, mid_ratio, high_ratio) = if total > 1.0e-12 {
        (
            (low_energy / total) as f32,
            (mid_energy / total) as f32,
            (high_energy / total) as f32,
        )
    } else {
        (0.0, 0.0, 0.0)
    };
    let rms = (sum / span as f64).sqrt() as f32;
    let attack_rms = (attack_sum / hit_len.max(1) as f64).sqrt() as f32;
    let early_rms = (early_sum / early_len.max(1) as f64).sqrt() as f32;
    let late_len = hit_len.saturating_sub(early_len);
    let late_rms = if late_len > 0 {
        (late_sum / late_len as f64).sqrt() as f32
    } else {
        early_rms * 0.5
    };
    let transient = if early_rms + late_rms > 1.0e-6 {
        (early_rms / (early_rms + late_rms)).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let zcr = crossings as f32 / hit_len.max(1) as f32;
    let brightness = (0.65 * high_ratio + 0.35 * (zcr / 0.08).clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let punch = if rms > 1.0e-6 { peak / rms } else { 1.0 };
    let lufs = compute_loudness_lufs(&left[start..end], &right[start..end], rate);
    // Perceptual loudness normalization targeting -12 LUFS (like Life's loudness-leveled
    // sampler slots), softly capped so spiky transients never over-drive past 1.35 peak.
    let norm_gain = if peak < 1.0e-4 || lufs <= -90.0 {
        1.0
    } else {
        let lufs_gain = 10.0f32.powf((-12.0 - lufs) / 20.0);
        let peak_cap = 1.35 / peak;
        lufs_gain.min(peak_cap).clamp(0.25, 5.0)
    };
    SliceInfo {
        start,
        end,
        brightness,
        punch,
        norm_gain,
        lufs,
        rms: attack_rms,
        transient,
        low_ratio,
        mid_ratio,
        high_ratio,
        seconds: span as f32 / rate,
        attack: half_amp_seconds(left, right, start, end, rate),
    }
}

/// K-weighted short-term peak loudness in LUFS, matching XLN Life's `computeLoudness`
/// (`0x10030dcac`): 50 Hz 2nd-order Butterworth HPF + 1500 Hz `+0.5 dB` RBJ high-shelf
/// followed by peak leaky-integrated energy (`tau = 80 ms`).
fn compute_loudness_lufs(left: &[f32], right: &[f32], sample_rate: f32) -> f32 {
    let n = left.len().min(right.len());
    if n == 0 || sample_rate <= 0.0 {
        return -300.0;
    }

    // Stage 1: 2nd-order Butterworth HPF at 50 Hz (Q = 1/sqrt(2))
    let w0_hp = (std::f32::consts::TAU * 50.0 / sample_rate).min(std::f32::consts::PI * 0.99);
    let cos_hp = w0_hp.cos();
    let alpha_hp = w0_hp.sin() / std::f32::consts::SQRT_2;
    let a0_hp = 1.0 + alpha_hp;
    let hp_b0 = (1.0 + cos_hp) * 0.5 / a0_hp;
    let hp_b1 = -(1.0 + cos_hp) / a0_hp;
    let hp_b2 = hp_b0;
    let hp_a1 = -2.0 * cos_hp / a0_hp;
    let hp_a2 = (1.0 - alpha_hp) / a0_hp;

    // Stage 2: 2nd-order RBJ High-Shelf at 1500 Hz, +0.5 dB (S = 1)
    let w0_hs = (std::f32::consts::TAU * 1500.0 / sample_rate).min(std::f32::consts::PI * 0.99);
    let cos_hs = w0_hs.cos();
    let sin_hs = w0_hs.sin();
    let a_lin = 10.0f32.powf(0.5 / 40.0);
    let alpha_hs = sin_hs / std::f32::consts::SQRT_2;
    let two_sqrt_a_alpha = 2.0 * a_lin.sqrt() * alpha_hs;
    let a0_hs = (a_lin + 1.0) - (a_lin - 1.0) * cos_hs + two_sqrt_a_alpha;
    let hs_b0 = (a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_hs + two_sqrt_a_alpha)) / a0_hs;
    let hs_b1 = (-2.0 * a_lin * ((a_lin - 1.0) + (a_lin + 1.0) * cos_hs)) / a0_hs;
    let hs_b2 = (a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_hs - two_sqrt_a_alpha)) / a0_hs;
    let hs_a1 = (2.0 * ((a_lin - 1.0) - (a_lin + 1.0) * cos_hs)) / a0_hs;
    let hs_a2 = ((a_lin + 1.0) - (a_lin - 1.0) * cos_hs - two_sqrt_a_alpha) / a0_hs;

    let mut hp_l = [0.0f32; 2];
    let mut hp_r = [0.0f32; 2];
    let mut hs_l = [0.0f32; 2];
    let mut hs_r = [0.0f32; 2];

    let tau = (sample_rate * 0.080).max(1.0);
    let decay = (-1.0 / tau).exp() as f64;
    let mut energy = 1.0e-25f64;
    let mut peak_energy = 0.0f64;

    for i in 0..n {
        // Direct Form II Transposed for L
        let xl = left[i];
        let yl1 = hp_b0 * xl + hp_l[0];
        hp_l[0] = hp_b1 * xl - hp_a1 * yl1 + hp_l[1];
        hp_l[1] = hp_b2 * xl - hp_a2 * yl1;

        let yl = hs_b0 * yl1 + hs_l[0];
        hs_l[0] = hs_b1 * yl1 - hs_a1 * yl + hs_l[1];
        hs_l[1] = hs_b2 * yl1 - hs_a2 * yl;

        // Direct Form II Transposed for R
        let xr = right[i];
        let yr1 = hp_b0 * xr + hp_r[0];
        hp_r[0] = hp_b1 * xr - hp_a1 * yr1 + hp_r[1];
        hp_r[1] = hp_b2 * xr - hp_a2 * yr1;

        let yr = hs_b0 * yr1 + hs_r[0];
        hs_r[0] = hs_b1 * yr1 - hs_a1 * yr + hs_r[1];
        hs_r[1] = hs_b2 * yr1 - hs_a2 * yr;

        energy = energy * decay + f64::from(yl) * f64::from(yl) + f64::from(yr) * f64::from(yr);
        if energy > peak_energy {
            peak_energy = energy;
        }
    }

    // For short slices (< tau), scale by effective integration length so crisp hats
    // aren't unfairly penalized relative to long sustained slices.
    let eff_tau = (f64::from(tau)).min((n as f64).max(1.0) * 1.35).max(1.0);
    if peak_energy <= 1.0e-24 {
        -300.0
    } else {
        (10.0 * (peak_energy / eff_tau).log10() - 0.691).max(-300.0) as f32
    }
}

/// Samples from `start` until the absolute level drops under half the peak
/// inside the first 80 ms. A hit that never falls keeps that window.
fn half_amp_seconds(left: &[f32], right: &[f32], start: usize, end: usize, rate: f32) -> f32 {
    let window = ((0.080 * rate) as usize).max(8);
    let limit = end.min(start.saturating_add(window));
    if limit <= start + 1 {
        return (end.saturating_sub(start) as f32) / rate;
    }
    let mut peak = 0.0f32;
    let mut peak_at = start;
    for index in start..limit {
        let level = mid(left[index], right[index]).abs();
        if level > peak {
            peak = level;
            peak_at = index;
        }
    }
    if peak < 1.0e-5 {
        return (limit - start) as f32 / rate;
    }
    let half = peak * 0.5;
    let mut fell = limit;
    for index in peak_at..limit {
        if mid(left[index], right[index]).abs() < half {
            fell = index;
            break;
        }
    }
    (fell - start) as f32 / rate
}

fn one_pole_coef(hz: f32, sample_rate: f32) -> f32 {
    let hz = hz.clamp(1.0, sample_rate * 0.45);
    1.0 - (-std::f32::consts::TAU * hz / sample_rate).exp()
}

pub fn role_scores(slice: &SliceInfo) -> RoleScores {
    let low = slice.low_ratio;
    let mid = slice.mid_ratio;
    let high = slice.high_ratio;
    let punch = (slice.punch / 5.0).clamp(0.2, 1.0);
    let hit = slice.attack.min(slice.seconds);
    let body = length_fit(hit, 0.08, 0.85);
    let snap = length_fit(hit, 0.04, 0.45);
    let tick = length_fit(hit, 0.012, 0.14);

    let kick = low * (0.55 + 0.45 * punch) * (0.4 + 0.6 * body) * (1.0 - high * 0.8);
    let snare = (0.65 * mid + 0.35 * high * mid)
        * (0.5 + 0.5 * punch)
        * (0.45 + 0.55 * snap)
        * (1.0 - low * 0.65);
    let hat = (0.6 * high + 0.4 * slice.brightness)
        * (0.35 + 0.65 * tick)
        * (1.0 - low * 0.85)
        * (1.0 - mid * 0.25);
    RoleScores {
        kick: kick.max(0.0),
        snare: snare.max(0.0),
        hat: hat.max(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_has_a_shorter_attack_than_a_held_tone() {
        let rate = 48_000.0;
        let mut click = vec![0.0f32; 4800];
        click[10] = 1.0;
        click[11] = 0.4;
        let mut tone = vec![0.0f32; 4800];
        for (index, sample) in tone.iter_mut().enumerate().take(2000) {
            *sample = if index % 2 == 0 { 0.8 } else { -0.8 };
        }
        let click = measure(&click, &click, 0, click.len(), rate);
        let tone = measure(&tone, &tone, 0, tone.len(), rate);
        assert!(click.attack < 0.005, "click attack {}", click.attack);
        assert!(tone.attack > 0.02, "tone attack {}", tone.attack);
    }

    #[test]
    fn lufs_normalization_boosts_thin_spiky_hit_over_dense_body() {
        let rate = 48_000.0;
        // Thin spiky hit: peak 0.9 but very short energy.
        let mut thin = vec![0.0f32; 4800];
        for i in 0..24 {
            thin[i] = 0.9 * (1.0 - i as f32 / 24.0);
        }
        // Dense warm hit: same peak 0.9, sustained 80 ms sine body.
        let mut dense = vec![0.0f32; 4800];
        for (i, s) in dense.iter_mut().enumerate().take(3840) {
            *s = 0.9 * (i as f32 * 0.04).sin();
        }
        let thin_info = measure(&thin, &thin, 0, thin.len(), rate);
        let dense_info = measure(&dense, &dense, 0, dense.len(), rate);
        assert!(
            dense_info.lufs > thin_info.lufs,
            "dense {} LUFS should exceed thin {} LUFS",
            dense_info.lufs,
            thin_info.lufs
        );
        assert!(
            thin_info.norm_gain > dense_info.norm_gain,
            "thin norm_gain {} should exceed dense norm_gain {}",
            thin_info.norm_gain,
            dense_info.norm_gain
        );
    }
}

fn length_fit(seconds: f32, lo: f32, hi: f32) -> f32 {
    if seconds >= lo && seconds <= hi {
        1.0
    } else if seconds < lo {
        (seconds / lo).clamp(0.25, 1.0)
    } else {
        (hi / seconds).clamp(0.25, 1.0)
    }
}
