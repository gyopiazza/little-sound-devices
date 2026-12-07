//! Energy-flux transient detection, with the hit placement Life uses.
//!
//! Ghidra 12.2 decompiled `cWaveSplicer::processAudio` at `0x1004abf38` in the
//! arm64 slice of Life 1.3.4. A hit is kept only when it clears the one before
//! it, and its sample index then walks backward at most 10 ms to a zero
//! crossing. The fast/slow envelope that produces Life's transient value is
//! configured on the splicer object, not in this function, so the flux curve
//! stays ours. The file is scanned once. Each sensitivity bucket reuses that
//! curve and only changes the peak threshold, the minimum gap, and the longest
//! slice.

use crate::features::{MAX_SLICES, MIN_SLICE_SAMPLES};

/// Number of precomputed sensitivity settings, from fewest slices to most.
pub const SENSITIVITY_BUCKETS: usize = 17;
const FALLBACK_SLICES: usize = 8;

const _: () = assert!(SENSITIVITY_BUCKETS > 1);

pub struct OnsetAnalysis {
    hop: usize,
    /// Per-hop peak loudness-weighted dual-envelope transient score.
    flux: Vec<f32>,
    /// Sample-accurate attack start for each hop's strongest transient
    /// (backtracked up to 30 ms to the onset rise, matching Life's cWaveSplicer).
    attack_sample: Vec<usize>,
    /// Peak absolute amplitude per hop, used for 20 ms peak priority in min-gap pruning.
    peak: Vec<f32>,
    /// RMS of each hop. Kept so slice edges can drop leading and trailing silence
    /// without scanning the file a second time.
    energy: Vec<f32>,
}

#[derive(Clone, Copy, Debug)]
struct Onset {
    sample: usize,
    score: f32,
    peak_20ms: f32,
}

pub fn sensitivity_bucket(sensitivity: f32) -> usize {
    let max = (SENSITIVITY_BUCKETS - 1) as f32;
    (sensitivity.clamp(0.0, 1.0) * max).round() as usize
}

/// Sensitivity represented by `bucket` (0 = sparsest, last = busiest).
pub fn bucket_sensitivity(bucket: usize) -> f32 {
    bucket.clamp(0, SENSITIVITY_BUCKETS - 1) as f32 / (SENSITIVITY_BUCKETS - 1) as f32
}

pub fn analyze(mono: &[f32], sample_rate: f32) -> OnsetAnalysis {
    let hop = ((sample_rate * 0.003).round() as usize).clamp(32, 512);
    if mono.len() < hop * 4 {
        return OnsetAnalysis {
            hop,
            flux: Vec::new(),
            attack_sample: Vec::new(),
            peak: Vec::new(),
            energy: Vec::new(),
        };
    }

    let rate = sample_rate.max(1.0);
    let frames = mono.len() / hop;
    let mut energy = vec![0.0f32; frames];
    let mut peak = vec![0.0f32; frames];
    let mut flux = vec![0.0f32; frames];
    let mut attack_sample = vec![0usize; frames];

    // Chamberlin 2-pole SVF high-pass pre-filter + dual-envelope ratio ODF
    // matching Life's `cWaveSplicer::processAudio` (0x1004abf38).
    let fc = 140.0f32.min(rate * 0.2);
    let svf_f = 2.0 * (std::f32::consts::PI * fc / rate).sin();
    let svf_q = 1.414_213_5f32.min(2.0 - svf_f);
    let mut lp = 0.0f32;
    let mut bp = 0.0f32;

    let a_fast = (-1.0 / (0.0025 * rate)).exp();
    let a_slow = (-1.0 / (0.055 * rate)).exp();
    let one_m_fast = 1.0 - a_fast;
    let one_m_slow = 1.0 - a_slow;
    let mut e_fast = 1.0e-4f32;
    let mut e_slow = 1.0e-4f32;

    let mut gate = 0.0f32;
    let gate_decay = 0.998f32.powf(44_100.0 / rate);
    let backtrack_max = (0.030 * rate) as usize;
    let mut prev_wodf = 0.0f32;
    let mut attack_start = 0usize;

    for h in 0..frames {
        let start = h * hop;
        let end = (start + hop).min(mono.len());
        let mut sum_sq = 0.0f32;
        let mut hop_peak = 0.0f32;
        let mut best_wodf = 0.0f32;
        let mut best_sample = start;

        for (offset, &x) in mono[start..end].iter().enumerate() {
            let n = start + offset;
            sum_sq += x * x;
            let ax = x.abs();
            if ax > hop_peak {
                hop_peak = ax;
            }

            // Chamberlin SVF HPF
            lp += svf_f * bp;
            let hp = x - svf_q * bp - lp;
            bp += svf_f * hp;
            if lp.abs() < 1.0e-18 {
                lp = 0.0;
            }
            if bp.abs() < 1.0e-18 {
                bp = 0.0;
            }

            let rect = hp.abs() + 1.0e-5;
            e_fast = one_m_fast * rect + a_fast * e_fast;
            e_slow = one_m_slow * rect + a_slow * e_slow;
            let odf = (e_fast / e_slow.max(1.0e-6)).sqrt() - 1.0;

            gate = rect.max(gate * gate_decay);
            if gate < 1.0e-5 {
                gate = 0.0;
            }

            let db = (20.0 * gate.max(1.0e-5).log10()).max(-50.0);
            let loudness_weight = ((db + 50.0) / 50.0).min(1.2);
            let wodf = odf.max(0.0) * 0.25 * loudness_weight;

            // Track upward crossing of -45 dB (0.005623) as candidate attack start.
            if wodf > 0.005_623 && prev_wodf <= 0.005_623 {
                attack_start = n;
            }
            prev_wodf = wodf;

            if gate > 0.01 && wodf > best_wodf {
                best_wodf = wodf;
                best_sample = if n.saturating_sub(attack_start) < backtrack_max {
                    attack_start
                } else {
                    n
                };
            }
        }

        energy[h] = (sum_sq / (end - start) as f32).sqrt();
        peak[h] = hop_peak;
        flux[h] = best_wodf;
        attack_sample[h] = best_sample;
    }

    OnsetAnalysis {
        hop,
        flux,
        attack_sample,
        peak,
        energy,
    }
}

/// Slice boundaries as half-open sample ranges `[start, end)`.
pub fn slices_for_sensitivity(
    analysis: &OnsetAnalysis,
    mono: &[f32],
    frame_count: usize,
    sample_rate: f32,
    sensitivity: f32,
) -> Vec<(usize, usize)> {
    if frame_count < FALLBACK_SLICES {
        return Vec::new();
    }

    let mut spans = onset_spans(analysis, frame_count, sample_rate, sensitivity);
    snap_starts_to_zero_cross(&mut spans, mono, sample_rate);
    // Life throws away the silence around a hit. A quiet tail would otherwise
    // dilute the band energies that decide which lane a slice belongs to.
    // Splitting a long gap can also leave spans that contain no hit at all.
    trim_silence(&mut spans, analysis, sample_rate, frame_count);
    drop_silent(&mut spans, analysis);
    if spans.is_empty() {
        even_slices(frame_count, FALLBACK_SLICES)
    } else {
        spans
    }
}

fn onset_spans(
    analysis: &OnsetAnalysis,
    frame_count: usize,
    sample_rate: f32,
    sensitivity: f32,
) -> Vec<(usize, usize)> {
    let sensitivity = sensitivity.clamp(0.0, 1.0);
    let hop = analysis.hop;
    let flux = &analysis.flux;
    let frames = flux.len();

    let mut prefix = vec![0.0f32; frames + 1];
    for (index, value) in flux.iter().enumerate() {
        prefix[index + 1] = prefix[index] + value;
    }

    let multiplier = 3.2 - sensitivity * 2.2;
    let min_gap_samples = ((0.20 - sensitivity * 0.15).max(0.035) * sample_rate) as usize;
    let min_gap_frames = (min_gap_samples / hop).max(1);
    let local = ((0.18 * sample_rate) as usize / hop).clamp(4, 64);
    let peak_window_hops = ((0.020 * sample_rate) as usize / hop).max(1);
    // Use the 99th-percentile flux (ignoring the first 50 ms fade-in) rather than the
    // global max so a single startup spike on a smooth/tonal sample never wipes out
    // all internal onsets and collapses to the 8-slice fallback.
    let skip_start = ((0.050 * sample_rate) as usize / hop).min(frames.saturating_sub(1));
    let mut non_zero: Vec<f32> = flux[skip_start..]
        .iter()
        .copied()
        .filter(|&v| v > 1.0e-5)
        .collect();
    let p99_flux = if non_zero.is_empty() {
        0.0
    } else {
        let idx = ((non_zero.len() - 1) as f32 * 0.99) as usize;
        let (_, nth, _) = non_zero.select_nth_unstable_by(idx, |a, b| a.total_cmp(b));
        *nth
    };
    let floor = (0.005 * (1.15 - sensitivity)).max(p99_flux * (1.0 - sensitivity).powf(1.3) * 1.15);

    let mut onsets = vec![Onset {
        sample: 0,
        score: f32::MAX,
        peak_20ms: f32::MAX,
    }];
    let mut last_frame = 0isize;

    for index in 1..frames.saturating_sub(1) {
        let is_peak = flux[index] >= flux[index - 1] && flux[index] >= flux[index + 1];
        if !is_peak {
            continue;
        }
        let left = index.saturating_sub(local);
        let right = (index + local).min(frames);
        let mean = (prefix[right] - prefix[left]) / (right - left) as f32;
        let threshold = (mean * multiplier).max(floor);
        if flux[index] <= threshold {
            continue;
        }
        let peak_end = (index + peak_window_hops).min(analysis.peak.len());
        let peak_20ms = analysis.peak[index..peak_end]
            .iter()
            .copied()
            .fold(0.0f32, f32::max);
        let candidate_sample = analysis.attack_sample[index];

        // Inside the gap, the hit with the larger 20 ms peak amplitude replaces the previous one
        // (matching Life's cWaveSplicer Pass 2 min-gap pruning).
        if index as isize - last_frame < min_gap_frames as isize {
            if let Some(last) = onsets.last_mut() {
                if last.sample != 0 && peak_20ms > last.peak_20ms {
                    last.sample = candidate_sample;
                    last.score = flux[index];
                    last.peak_20ms = peak_20ms;
                    last_frame = index as isize;
                }
            }
            continue;
        }
        if candidate_sample <= onsets.last().map(|o| o.sample).unwrap_or(0) {
            continue;
        }
        onsets.push(Onset {
            sample: candidate_sample,
            score: flux[index],
            peak_20ms,
        });
        last_frame = index as isize;
    }

    if onsets.len() > MAX_SLICES {
        let first = onsets[0];
        onsets[1..].sort_by(|a, b| b.score.total_cmp(&a.score));
        onsets.truncate(MAX_SLICES);
        onsets[0] = first;
        onsets.sort_by(|a, b| a.sample.cmp(&b.sample));
    }

    if onsets.len() < 2 {
        return even_slices(frame_count, FALLBACK_SLICES);
    }

    let mut spans = Vec::with_capacity(onsets.len());
    for pair in onsets.windows(2) {
        if pair[1].sample > pair[0].sample {
            spans.push((pair[0].sample, pair[1].sample));
        }
    }
    let last = onsets[onsets.len() - 1].sample;
    if last + hop < frame_count {
        spans.push((last, frame_count));
    }

    let max_len = ((0.40 + (1.0 - sensitivity) * 1.15) * sample_rate) as usize;
    subdivide_long(&mut spans, max_len.max(hop * 2), frame_count);
    merge_until(&mut spans, MAX_SLICES);
    drop_tiny(&mut spans, (0.03 * sample_rate) as usize, frame_count);
    spans
}

/// Walk each hit start backward at most 10 ms to a sign change. The previous
/// span ends where this one now starts, so the slices stay adjacent.
fn snap_starts_to_zero_cross(spans: &mut [(usize, usize)], mono: &[f32], sample_rate: f32) {
    if mono.len() < 2 || sample_rate <= 0.0 {
        return;
    }
    let back = ((0.010 * sample_rate) as usize).max(1);
    for index in 0..spans.len() {
        let start = spans[index].0;
        let end = spans[index].1;
        if start == 0 || start >= mono.len() {
            continue;
        }
        let snapped = zero_cross_at_or_before(mono, start.min(mono.len() - 1), back);
        if snapped < start && end.saturating_sub(snapped) >= MIN_SLICE_SAMPLES {
            spans[index].0 = snapped;
            if index > 0 {
                spans[index - 1].1 = snapped;
            }
        }
    }
}

fn zero_cross_at_or_before(mono: &[f32], sample: usize, back: usize) -> usize {
    let mut index = sample;
    let stop = sample.saturating_sub(back);
    while index > stop {
        let here = mono[index];
        let previous = mono[index - 1];
        if (here > 0.0 && previous < 0.0) || (here < 0.0 && previous > 0.0) {
            return index;
        }
        index -= 1;
    }
    sample
}

fn trim_silence(
    spans: &mut [(usize, usize)],
    analysis: &OnsetAnalysis,
    sample_rate: f32,
    frame_count: usize,
) {
    let hop = analysis.hop;
    if analysis.energy.is_empty() || sample_rate <= 0.0 {
        return;
    }
    let min_len = ((0.025 * sample_rate) as usize).max(hop);
    let hold = (0.025 * sample_rate) as usize;
    let hops = analysis.energy.len();

    for span in spans.iter_mut() {
        let start = span.0.min(frame_count);
        let end = span.1.min(frame_count);
        if end.saturating_sub(start) <= min_len {
            continue;
        }
        let Some((first, last)) = covered_hops(start, end, hop, hops) else {
            continue;
        };

        let mut peak = 0.0f32;
        for value in &analysis.energy[first..=last] {
            peak = peak.max(*value);
        }
        if peak < 1.0e-5 {
            continue;
        }
        let floor = peak * 0.01;

        let mut loud_first = None;
        let mut loud_last = 0usize;
        for index in first..=last {
            if analysis.energy[index] >= floor {
                if loud_first.is_none() {
                    loud_first = Some(index);
                }
                loud_last = index;
            }
        }
        let Some(loud_first) = loud_first else {
            continue;
        };

        let mut new_start = (loud_first * hop).max(start);
        let mut new_end = ((loud_last + 1) * hop + hold).min(end);
        if new_end.saturating_sub(new_start) < min_len {
            new_end = (new_start + min_len).min(end);
            if new_end.saturating_sub(new_start) < min_len {
                new_start = end.saturating_sub(min_len).max(start);
                new_end = end;
            }
        }
        if new_end.saturating_sub(new_start) >= MIN_SLICE_SAMPLES {
            *span = (new_start, new_end);
        }
    }
}

fn drop_silent(spans: &mut Vec<(usize, usize)>, analysis: &OnsetAnalysis) {
    let hop = analysis.hop;
    if analysis.energy.is_empty() {
        return;
    }
    let hops = analysis.energy.len();
    spans.retain(|&(start, end)| {
        let Some((first, last)) = covered_hops(start, end, hop, hops) else {
            return false;
        };
        analysis.energy[first..=last]
            .iter()
            .any(|value| *value >= 1.0e-4)
    });
}

fn covered_hops(start: usize, end: usize, hop: usize, hops: usize) -> Option<(usize, usize)> {
    if end <= start || hops == 0 {
        return None;
    }
    let first = (start / hop).min(hops - 1);
    let last = ((end - 1) / hop).min(hops - 1);
    (last >= first).then_some((first, last))
}

fn even_slices(frame_count: usize, count: usize) -> Vec<(usize, usize)> {
    let count = count.max(1).min(frame_count.max(1));
    let mut spans = Vec::with_capacity(count);
    for index in 0..count {
        let start = frame_count * index / count;
        let end = frame_count * (index + 1) / count;
        if end > start {
            spans.push((start, end));
        }
    }
    spans
}

fn subdivide_long(spans: &mut Vec<(usize, usize)>, max_len: usize, frame_count: usize) {
    if max_len == 0 {
        return;
    }
    let mut index = 0;
    while index < spans.len() {
        let (start, end) = spans[index];
        let end = end.min(frame_count);
        if end.saturating_sub(start) <= max_len {
            spans[index] = (start, end);
            index += 1;
            continue;
        }
        let parts = end.saturating_sub(start).div_ceil(max_len).max(2);
        let mut replacements = Vec::with_capacity(parts);
        for part in 0..parts {
            let part_start = start + (end - start) * part / parts;
            let part_end = start + (end - start) * (part + 1) / parts;
            if part_end > part_start {
                replacements.push((part_start, part_end));
            }
        }
        spans.splice(index..index + 1, replacements.iter().copied());
        index += replacements.len();
    }
}

fn merge_until(spans: &mut Vec<(usize, usize)>, max_count: usize) {
    while spans.len() > max_count && spans.len() >= 2 {
        let mut shortest = 0;
        let mut shortest_len = usize::MAX;
        for (index, (start, end)) in spans.iter().enumerate() {
            let len = end.saturating_sub(*start);
            if len < shortest_len {
                shortest_len = len;
                shortest = index;
            }
        }
        if shortest + 1 < spans.len() {
            spans[shortest].1 = spans[shortest + 1].1;
            spans.remove(shortest + 1);
        } else {
            let previous = shortest - 1;
            spans[previous].1 = spans[shortest].1;
            spans.remove(shortest);
        }
    }
}

fn drop_tiny(spans: &mut Vec<(usize, usize)>, min_len: usize, frame_count: usize) {
    if spans.len() < 2 || min_len == 0 {
        return;
    }
    let mut index = 0;
    while index < spans.len() && spans.len() >= 2 {
        let len = spans[index].1.saturating_sub(spans[index].0);
        if len >= min_len {
            index += 1;
            continue;
        }
        if index + 1 < spans.len() {
            spans[index + 1].0 = spans[index].0;
            spans.remove(index);
        } else {
            spans[index - 1].1 = spans[index].1.min(frame_count);
            spans.remove(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_train(sample_rate: f32, times_ms: &[f32], level: f32) -> Vec<f32> {
        let frames = (sample_rate * 2.0) as usize;
        let mut mono = vec![0.0f32; frames];
        for time in times_ms {
            let start = (*time / 1000.0 * sample_rate) as usize;
            for offset in 0..48 {
                let index = start + offset;
                if index >= mono.len() {
                    break;
                }
                let env = (offset as f32 / 6.0).min(1.0) * (1.0 - offset as f32 / 48.0);
                mono[index] += level * env;
            }
        }
        mono
    }

    #[test]
    fn strong_clicks_become_separate_slices() {
        let sample_rate = 44_100.0;
        let mono = click_train(sample_rate, &[20.0, 280.0, 540.0, 860.0], 1.0);
        let analysis = analyze(&mono, sample_rate);
        let slices = slices_for_sensitivity(&analysis, &mono, mono.len(), sample_rate, 0.55);
        assert!(
            slices.len() >= 4,
            "expected at least 4 slices, got {}",
            slices.len()
        );
        for time in [20.0, 280.0, 540.0, 860.0] {
            let sample = (time / 1000.0 * sample_rate) as usize;
            assert!(
                slices
                    .iter()
                    .any(|(start, end)| sample >= *start && sample < *end),
                "click at {time} ms is not inside a slice: {slices:?}"
            );
        }
        for pair in slices.windows(2) {
            assert!(pair[1].0 >= pair[0].1);
            assert!(pair[0].1 > pair[0].0);
        }
        let last_click = (0.860 * sample_rate) as usize;
        assert!(slices.last().unwrap().1 < last_click + (0.2 * sample_rate) as usize);
        assert!(slices.last().unwrap().1 < mono.len());
    }

    #[test]
    fn trailing_silence_is_cut_from_the_slice() {
        let sample_rate = 44_100.0;
        let mono = click_train(sample_rate, &[80.0], 0.9);
        let analysis = analyze(&mono, sample_rate);
        let slices = slices_for_sensitivity(&analysis, &mono, mono.len(), sample_rate, 0.5);
        assert!(!slices.is_empty());
        let end = slices.last().unwrap().1;
        assert!(
            end < (0.25 * sample_rate) as usize,
            "silence after the hit was kept, end sample {end}"
        );
    }

    #[test]
    fn higher_sensitivity_keeps_more_slices() {
        let sample_rate = 44_100.0;
        let mut mono = click_train(sample_rate, &[30.0, 400.0, 820.0, 1300.0], 1.0);
        let weak = click_train(sample_rate, &[180.0, 620.0, 1080.0], 0.28);
        for (slot, sample) in mono.iter_mut().zip(weak) {
            *slot += sample;
        }
        let analysis = analyze(&mono, sample_rate);
        let low = slices_for_sensitivity(&analysis, &mono, mono.len(), sample_rate, 0.05);
        let high = slices_for_sensitivity(&analysis, &mono, mono.len(), sample_rate, 0.95);
        assert!(
            high.len() > low.len(),
            "high {} should be > low {}",
            high.len(),
            low.len()
        );
    }

    #[test]
    fn sustained_tone_still_produces_slices() {
        let sample_rate = 44_100.0;
        let frames = sample_rate as usize;
        let mono: Vec<f32> = (0..frames)
            .map(|index| (index as f32 * 0.02).sin() * 0.4)
            .collect();
        let analysis = analyze(&mono, sample_rate);
        let slices = slices_for_sensitivity(&analysis, &mono, mono.len(), sample_rate, 0.4);
        assert!(slices.len() >= 2);
        assert_eq!(slices.last().unwrap().1, mono.len());
    }
}
