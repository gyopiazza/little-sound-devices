//! Offline / background audio clip rendering: sample-rate conversion (`rubato`),
//! Ableton-modeled warping (all 6 Warp Modes + pitch/transpose), caching in memory and on disk,
//! debounced latest-wins job queue, and chunked cancellation.
//!
//! Nothing here ever runs on the real-time audio thread.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use daw_core::{
    APP_ID,
    AudioBuffer, BeatsLoopMode, ClipId, RenderCacheKey, TrackId, WarpMap, WarpMode, WarpSegment,
    WarpSettings, sanitize_transpose_semitones,
};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use signalsmith_stretch::Stretch;

use crate::realtime::lower_thread_priority;
use crate::render_files::RenderFiles;

/// Maximum rendered buffer duration safeguard (30 minutes at 192 kHz ≈ 345M frames)
/// to prevent accidental OOM from extreme stretch ratios.
const MAX_RENDER_FRAMES: usize = 60 * 60 * 96_000;

/// Chunk size (~0.5 seconds at 48 kHz) used for cancellation checks during rendering.
const CHUNK_FRAMES: usize = 24_000;

/// Render an audio clip offline into a stereo `AudioBuffer` at `engine_sr`.
///
/// Returns `None` if cancelled via `cancel` or if `source` is empty.
pub fn render_audio_clip(
    source: &AudioBuffer,
    warp: &WarpSettings,
    project_bpm: f64,
    transpose_semitones: f32,
    engine_sr: u32,
    cancel: &AtomicBool,
) -> Option<AudioBuffer> {
    if cancel.load(Ordering::Relaxed) || source.frame_count() == 0 || engine_sr == 0 {
        return None;
    }

    let transpose = sanitize_transpose_semitones(transpose_semitones);

    if !warp.enabled {
        // Unwarped path: SRC + optional tape-style pitch/speed resample.
        let pitch_factor = 2.0_f64.powf(transpose as f64 / 12.0);
        let ratio = (engine_sr as f64 / source.sample_rate.max(1) as f64) / pitch_factor;
        if (ratio - 1.0).abs() < 1e-6 && source.sample_rate == engine_sr {
            return Some(source.clone());
        }
        let (out_l, out_r) = resample_stereo(
            &source.left,
            &source.right,
            ratio,
            cancel,
        )?;
        return Some(AudioBuffer::from_stereo(engine_sr, out_l, out_r));
    }

    // Warped path: build segments from WarpMap.
    let map = WarpMap::from_settings(warp, source.duration_secs());
    let segments = map.segments(engine_sr, project_bpm.max(1.0));
    if segments.is_empty() {
        return Some(AudioBuffer::from_stereo(engine_sr, Vec::new(), Vec::new()));
    }
    let total_out_frames = segments
        .last()
        .map_or(0, |s| s.output_end_frame)
        .min(MAX_RENDER_FRAMES);
    if total_out_frames == 0 {
        return Some(AudioBuffer::from_stereo(engine_sr, Vec::new(), Vec::new()));
    }

    // Re-Pitch combines SRC + segment ratio in one pass without pre-resampling.
    if matches!(warp.mode, WarpMode::RePitch) {
        let (out_l, out_r) = render_repitch(
            &source.left,
            &source.right,
            source.sample_rate.max(1),
            &segments,
            total_out_frames,
            cancel,
        )?;
        return Some(AudioBuffer::from_stereo(engine_sr, out_l, out_r));
    }

    // For all other Warp Modes, ensure source is at `engine_sr` first.
    let owned_src: Option<(Vec<f32>, Vec<f32>)> = if source.sample_rate != engine_sr {
        let ratio = engine_sr as f64 / source.sample_rate.max(1) as f64;
        Some(resample_stereo(&source.left, &source.right, ratio, cancel)?)
    } else {
        None
    };

    let (src_l, src_r): (&[f32], &[f32]) = match &owned_src {
        Some((l, r)) => (l.as_slice(), r.as_slice()),
        None => (&source.left, &source.right),
    };

    let (out_l, out_r) = match warp.mode {
        WarpMode::RePitch => unreachable!(),
        WarpMode::Beats {
            preserve,
            loop_mode,
            envelope,
        } => render_beats(
            src_l,
            src_r,
            engine_sr,
            &segments,
            total_out_frames,
            preserve.slice_beats(),
            loop_mode,
            envelope,
            transpose,
            cancel,
        )?,
        WarpMode::Texture { grain_size, flux } => render_texture(
            src_l,
            src_r,
            engine_sr,
            &segments,
            total_out_frames,
            grain_size,
            flux,
            transpose,
            cancel,
        )?,
        WarpMode::Tones { grain_size_ms } => {
            let block = (((grain_size_ms.clamp(12.0, 100.0) as f64) * 2.5 * 0.001)
                * engine_sr as f64)
                .round() as usize;
            let block = block.clamp(512, 8192);
            let interval = (block / 4).max(64);
            let mut stretch = Stretch::new(2, block, interval);
            if transpose.abs() > 1e-3 {
                stretch.set_transpose_factor_semitones(transpose, Some(0.15));
            }
            render_signalsmith(
                &mut stretch,
                src_l,
                src_r,
                engine_sr,
                &segments,
                total_out_frames,
                cancel,
            )?
        }
        WarpMode::Complex => {
            let mut stretch = Stretch::preset_default(2, engine_sr);
            if transpose.abs() > 1e-3 {
                stretch.set_transpose_factor_semitones(transpose, None);
            }
            render_signalsmith(
                &mut stretch,
                src_l,
                src_r,
                engine_sr,
                &segments,
                total_out_frames,
                cancel,
            )?
        }
        WarpMode::ComplexPro { formants, envelope } => {
            let block = ((0.12 * engine_sr as f64).round() as usize).clamp(1024, 16384);
            let interval = (block / 6).max(64);
            let mut stretch = Stretch::new(2, block, interval);
            if transpose.abs() > 1e-3 {
                stretch.set_transpose_factor_semitones(transpose, None);
            }
            let formants_clamped = formants.clamp(0.0, 1.0);
            // `compensate_pitch = true` counteracts transpose; shift by `(1 - formants) * transpose`
            // so `formants == 1.0` preserves 100% of original formants and `0.0` shifts with pitch.
            let formant_shift = transpose * (1.0 - formants_clamped);
            stretch.set_formant_factor_semitones(formant_shift, true);
            // Map Ableton-style envelope (8..=256, default 128) to formant base hint.
            let env_norm = ((envelope.clamp(8.0, 256.0) - 8.0) / 248.0).clamp(0.0, 1.0);
            let formant_base_hz = if (envelope - 128.0).abs() < 1.0 {
                0.0 // auto-detect fundamental
            } else {
                60.0 + env_norm * 440.0
            };
            stretch.signalsmith_stretch_set_formant_base(formant_base_hz);
            render_signalsmith(
                &mut stretch,
                src_l,
                src_r,
                engine_sr,
                &segments,
                total_out_frames,
                cancel,
            )?
        }
    };

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    Some(AudioBuffer::from_stereo(engine_sr, out_l, out_r))
}

/// High-quality stereo resampling via `rubato` `SincFixedIn` with chunked cancellation.
/// `ratio = out_frames / in_frames`.
fn resample_stereo(
    in_l: &[f32],
    in_r: &[f32],
    ratio: f64,
    cancel: &AtomicBool,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let in_len = in_l.len().min(in_r.len());
    if in_len == 0 || !ratio.is_finite() || ratio <= 0.0 {
        return Some((Vec::new(), Vec::new()));
    }
    let ratio = ratio.clamp(0.0625, 16.0);
    let target_len = ((in_len as f64 * ratio).round() as usize).clamp(1, MAX_RENDER_FRAMES);

    // Very short buffers: clean Catmull-Rom cubic interpolation avoids sinc window padding issues.
    if in_len < 64 {
        return Some(resample_cubic(in_l, in_r, target_len));
    }

    let chunk = 1024usize.min(in_len);
    let params = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let Ok(mut resampler) = SincFixedIn::<f32>::new(ratio, 2.0, params, chunk, 2) else {
        return Some(resample_cubic(in_l, in_r, target_len));
    };

    let delay = resampler.output_delay();
    let mut out_l = Vec::with_capacity(target_len + chunk);
    let mut out_r = Vec::with_capacity(target_len + chunk);
    let mut skip_remaining = delay;

    let mut pos = 0usize;
    let mut in_buf_l = vec![0.0f32; chunk];
    let mut in_buf_r = vec![0.0f32; chunk];
    let mut scratch_out = resampler.output_buffer_allocate(true);
    let mut chunks_done = 0usize;

    #[inline]
    fn append_resampled(
        l: &[f32],
        r: &[f32],
        skip_remaining: &mut usize,
        out_l: &mut Vec<f32>,
        out_r: &mut Vec<f32>,
        target_len: usize,
    ) {
        if *skip_remaining >= l.len() {
            *skip_remaining -= l.len();
            return;
        }
        let s = *skip_remaining;
        *skip_remaining = 0;
        let rem = target_len.saturating_sub(out_l.len());
        let take = (l.len() - s).min(rem);
        if take > 0 {
            out_l.extend_from_slice(&l[s..s + take]);
            out_r.extend_from_slice(&r[s..s + take]);
        }
    }

    while pos < in_len && out_l.len() < target_len {
        if chunks_done % 16 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let take = (in_len - pos).min(chunk);
        let waves: [&[f32]; 2] = if take == chunk {
            [&in_l[pos..pos + chunk], &in_r[pos..pos + chunk]]
        } else {
            in_buf_l[..take].copy_from_slice(&in_l[pos..pos + take]);
            in_buf_r[..take].copy_from_slice(&in_r[pos..pos + take]);
            in_buf_l[take..].fill(0.0);
            in_buf_r[take..].fill(0.0);
            [&in_buf_l[..], &in_buf_r[..]]
        };
        if let Ok((_, out_n)) = resampler.process_into_buffer(&waves, &mut scratch_out, None) {
            append_resampled(
                &scratch_out[0][..out_n],
                &scratch_out[1][..out_n],
                &mut skip_remaining,
                &mut out_l,
                &mut out_r,
                target_len,
            );
        }
        pos += take;
        chunks_done += 1;
    }

    // Flush resampler delay with zero-padded tail chunks.
    in_buf_l.fill(0.0);
    in_buf_r.fill(0.0);
    let waves = [&in_buf_l[..], &in_buf_r[..]];
    while out_l.len() < target_len {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok((_, out_n)) = resampler.process_into_buffer(&waves, &mut scratch_out, None) else {
            break;
        };
        if out_n == 0 {
            break;
        }
        append_resampled(
            &scratch_out[0][..out_n],
            &scratch_out[1][..out_n],
            &mut skip_remaining,
            &mut out_l,
            &mut out_r,
            target_len,
        );
    }

    out_l.resize(target_len, 0.0);
    out_r.resize(target_len, 0.0);
    Some((out_l, out_r))
}

/// Catmull-Rom cubic stereo resampler for tiny spans or fallback.
fn resample_cubic(in_l: &[f32], in_r: &[f32], target_len: usize) -> (Vec<f32>, Vec<f32>) {
    let n = in_l.len().min(in_r.len());
    if n == 0 || target_len == 0 {
        return (vec![0.0; target_len], vec![0.0; target_len]);
    }
    let mut out_l = Vec::with_capacity(target_len);
    let mut out_r = Vec::with_capacity(target_len);
    let scale = n as f64 / target_len as f64;
    for i in 0..target_len {
        let pos = i as f64 * scale;
        out_l.push(sample_cubic(in_l, pos));
        out_r.push(sample_cubic(in_r, pos));
    }
    (out_l, out_r)
}

#[inline]
fn sample_cubic(buf: &[f32], pos: f64) -> f32 {
    let n = buf.len();
    if n == 0 {
        return 0.0;
    }
    let clamped = pos.clamp(0.0, (n - 1) as f64);
    let i1 = clamped.floor() as usize;
    let t = (clamped - i1 as f64) as f32;
    let i0 = i1.saturating_sub(1);
    let i2 = (i1 + 1).min(n - 1);
    let i3 = (i1 + 2).min(n - 1);

    let y0 = buf[i0];
    let y1 = buf[i1];
    let y2 = buf[i2];
    let y3 = buf[i3];

    let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let a2 = -0.5 * y0 + 0.5 * y2;
    let a3 = y1;
    ((a0 * t + a1) * t + a2) * t + a3
}

/// **Re-Pitch** mode: resamples each segment directly so pitch and speed scale together.
fn render_repitch(
    src_l: &[f32],
    src_r: &[f32],
    src_sr: u32,
    segments: &[WarpSegment],
    total_out_frames: usize,
    cancel: &AtomicBool,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let n = src_l.len().min(src_r.len());
    let mut out_l = vec![0.0f32; total_out_frames];
    let mut out_r = vec![0.0f32; total_out_frames];
    let sr_f = src_sr as f64;

    for seg in segments {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let o0 = seg.output_start_frame.min(total_out_frames);
        let o1 = seg.output_end_frame.min(total_out_frames);
        let out_len = o1.saturating_sub(o0);
        if out_len == 0 {
            continue;
        }
        let s0 = ((seg.source_start_sec * sr_f).round() as usize).min(n);
        let s1 = ((seg.source_end_sec * sr_f).round() as usize).clamp(s0, n);
        if s1 <= s0 {
            continue;
        }
        let ratio = out_len as f64 / (s1 - s0) as f64;
        let (seg_l, seg_r) = resample_stereo(&src_l[s0..s1], &src_r[s0..s1], ratio, cancel)?;
        let copy_len = out_len.min(seg_l.len());
        out_l[o0..o0 + copy_len].copy_from_slice(&seg_l[..copy_len]);
        out_r[o0..o0 + copy_len].copy_from_slice(&seg_r[..copy_len]);
    }
    Some((out_l, out_r))
}

/// **Beats** mode: slices each segment at `slice_beats` intervals, plays slices at native
/// speed (or `2^(transpose/12)` when transposed) to preserve transients, and fills stretch
/// gaps with `loop_mode` + `envelope` decay.
#[allow(clippy::too_many_arguments)]
fn render_beats(
    src_l: &[f32],
    src_r: &[f32],
    sr: u32,
    segments: &[WarpSegment],
    total_out_frames: usize,
    slice_beats: f64,
    loop_mode: BeatsLoopMode,
    envelope: f32,
    transpose_semitones: f32,
    cancel: &AtomicBool,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let n = src_l.len().min(src_r.len());
    let mut out_l = vec![0.0f32; total_out_frames];
    let mut out_r = vec![0.0f32; total_out_frames];
    if n == 0 {
        return Some((out_l, out_r));
    }

    let sr_f = sr as f64;
    let slice_beats = slice_beats.max(daw_core::MIN_LENGTH_BEATS);
    let pitch_rate = 2.0_f64.powf(transpose_semitones as f64 / 12.0);
    let env_amt = envelope.clamp(0.0, 1.0);
    let xfade_frames = ((0.0025 * sr_f).round() as usize).max(8);

    for seg in segments {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let o0 = seg.output_start_frame.min(total_out_frames);
        let o1 = seg.output_end_frame.min(total_out_frames);
        let seg_out_frames = o1.saturating_sub(o0);
        let seg_beats = seg.beat_dur();
        let seg_src_secs = seg.source_dur_secs();
        if seg_out_frames == 0 || seg_beats <= 1e-6 || seg_src_secs <= 1e-6 {
            continue;
        }

        let num_slices = ((seg_beats / slice_beats).ceil() as usize).max(1);
        for k in 0..num_slices {
            if k % 32 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let frac0 = ((k as f64) * slice_beats / seg_beats).min(1.0);
            let frac1 = (((k + 1) as f64) * slice_beats / seg_beats).min(1.0);
            if frac1 <= frac0 + 1e-9 {
                continue;
            }

            let slice_o0 = o0 + (frac0 * seg_out_frames as f64).round() as usize;
            let slice_o1 = (o0 + (frac1 * seg_out_frames as f64).round() as usize).min(o1);
            let slice_out_len = slice_o1.saturating_sub(slice_o0);
            if slice_out_len == 0 {
                continue;
            }

            let slice_s0 = ((seg.source_start_sec + frac0 * seg_src_secs) * sr_f).round() as usize;
            let slice_s1 = ((seg.source_start_sec + frac1 * seg_src_secs) * sr_f)
                .round()
                .max((slice_s0 + 1) as f64) as usize;
            let slice_s0 = slice_s0.min(n - 1);
            let slice_s1 = slice_s1.clamp(slice_s0 + 1, n);
            let slice_src_len = (slice_s1 - slice_s0) as f64;

            // Envelope decay starts after `env_amt` of the slice output duration.
            let decay_start = (env_amt as f64) * (slice_out_len as f64);
            let decay_span = ((slice_out_len as f64) - decay_start).max(1.0);

            let fade_in = xfade_frames.min(slice_out_len / 4);
            let fade_out = xfade_frames.min(slice_out_len / 4);

            for i in 0..slice_out_len {
                let raw_pos = (i as f64) * pitch_rate;
                let (l, r) = if raw_pos < slice_src_len {
                    let p = slice_s0 as f64 + raw_pos;
                    (sample_cubic(src_l, p), sample_cubic(src_r, p))
                } else {
                    match loop_mode {
                        BeatsLoopMode::Off => (0.0, 0.0),
                        BeatsLoopMode::Forward => {
                            let wrapped = raw_pos % slice_src_len;
                            let p = slice_s0 as f64 + wrapped;
                            (sample_cubic(src_l, p), sample_cubic(src_r, p))
                        }
                        BeatsLoopMode::PingPong => {
                            let period = (2.0 * slice_src_len).max(2.0);
                            let m = raw_pos % period;
                            let ping = if m < slice_src_len {
                                m
                            } else {
                                (period - m).clamp(0.0, (slice_src_len - 1.0).max(0.0))
                            };
                            let p = slice_s0 as f64 + ping;
                            (sample_cubic(src_l, p), sample_cubic(src_r, p))
                        }
                    }
                };

                // Apply transient decay envelope.
                let mut gain = 1.0f32;
                if env_amt < 0.999 && (i as f64) > decay_start {
                    let t = (((i as f64) - decay_start) / decay_span).clamp(0.0, 1.0) as f32;
                    gain *= (1.0 - t) * (1.0 - t);
                }
                // De-click micro-fades at slice edges.
                if fade_in > 0 && i < fade_in {
                    gain *= (i as f32) / (fade_in as f32);
                }
                if fade_out > 0 && i + fade_out >= slice_out_len {
                    let rem = slice_out_len.saturating_sub(1 + i);
                    gain *= (rem as f32) / (fade_out as f32);
                }

                out_l[slice_o0 + i] = l * gain;
                out_r[slice_o0 + i] = r * gain;
            }
        }
    }

    Some((out_l, out_r))
}

/// **Texture** mode: Hann-windowed granular overlap-add with `grain_size` and randomized `flux`.
#[allow(clippy::too_many_arguments)]
fn render_texture(
    src_l: &[f32],
    src_r: &[f32],
    sr: u32,
    segments: &[WarpSegment],
    total_out_frames: usize,
    grain_size: f32,
    flux: f32,
    transpose_semitones: f32,
    cancel: &AtomicBool,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let n = src_l.len().min(src_r.len());
    let mut out_l = vec![0.0f32; total_out_frames];
    let mut out_r = vec![0.0f32; total_out_frames];
    let mut weight = vec![0.0f32; total_out_frames];
    if n == 0 {
        return Some((out_l, out_r));
    }

    let sr_f = sr as f64;
    let grain_len = (((grain_size.clamp(2.0, 263.0) as f64) * 0.001 * sr_f).round() as usize)
        .clamp(64, (sr / 2).max(256) as usize);
    let hop = (grain_len / 4).max(16);
    let flux_amt = flux.clamp(0.0, 1.0) as f64;
    let pitch_rate = 2.0_f64.powf(transpose_semitones as f64 / 12.0);

    // Precompute Hann window once.
    let mut window = Vec::with_capacity(grain_len);
    let denom = (grain_len.saturating_sub(1)).max(1) as f64;
    for i in 0..grain_len {
        let w = 0.5 * (1.0 - (std::f64::consts::TAU * i as f64 / denom).cos());
        window.push(w as f32);
    }

    // Deterministic xorshift64 PRNG so identical settings produce identical renders.
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_bipolar = || -> f64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let u = (rng >> 11) as f64 / ((1u64 << 53) as f64);
        u * 2.0 - 1.0
    };

    for seg in segments {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let o0 = seg.output_start_frame.min(total_out_frames);
        let o1 = seg.output_end_frame.min(total_out_frames);
        let seg_out_frames = o1.saturating_sub(o0);
        if seg_out_frames == 0 {
            continue;
        }
        let src_start = seg.source_start_sec * sr_f;
        let src_span = seg.source_dur_secs() * sr_f;

        let mut grain_pos = 0usize;
        let mut grain_count = 0usize;
        while grain_pos < seg_out_frames {
            if grain_count % 64 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let frac = (grain_pos as f64) / (seg_out_frames as f64);
            let jitter = next_bipolar() * flux_amt * (grain_len as f64) * 0.75;
            let src_center = (src_start + frac * src_span + jitter)
                .clamp(0.0, (n.saturating_sub(1)) as f64);
            let half_src = 0.5 * (grain_len as f64) * pitch_rate;
            let src_origin = src_center - half_src;

            let out_base = o0 + grain_pos;
            for j in 0..grain_len {
                let dst = out_base + j;
                if dst >= o1 {
                    break;
                }
                let w = window[j];
                let sp = src_origin + (j as f64) * pitch_rate;
                out_l[dst] += sample_cubic(src_l, sp) * w;
                out_r[dst] += sample_cubic(src_r, sp) * w;
                weight[dst] += w;
            }
            grain_pos += hop;
            grain_count += 1;
        }
    }

    for i in 0..total_out_frames {
        let w = weight[i];
        if w > 1e-5 {
            let inv = 1.0 / w;
            out_l[i] *= inv;
            out_r[i] *= inv;
        }
    }

    Some((out_l, out_r))
}

/// **Tones**, **Complex**, and **Complex Pro** modes via `signalsmith-stretch` streamed
/// continuously across all segments with latency compensation and chunked cancellation.
fn render_signalsmith(
    stretch: &mut Stretch,
    src_l: &[f32],
    src_r: &[f32],
    sr: u32,
    segments: &[WarpSegment],
    total_out_frames: usize,
    cancel: &AtomicBool,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let n = src_l.len().min(src_r.len());
    if n == 0 || total_out_frames == 0 {
        return Some((vec![0.0; total_out_frames], vec![0.0; total_out_frames]));
    }

    let sr_f = sr as f64;
    let in_lat = stretch.input_latency();
    let out_lat = stretch.output_latency();

    // Prime stretcher with `input_latency` frames of silence (or pre-roll) so output aligns cleanly.
    let mut pre_roll = vec![0.0f32; in_lat * 2];
    let first_rate = segments.first().map_or(1.0, |s| 1.0 / s.stretch_ratio.max(0.125));
    stretch.seek(&pre_roll, first_rate);
    pre_roll.clear();

    // De-interleave directly into final planar output buffers while skipping `out_lat` frames,
    // avoiding a second full-clip interleaved allocation.
    let mut out_l = vec![0.0f32; total_out_frames];
    let mut out_r = vec![0.0f32; total_out_frames];
    let mut skip_remaining = out_lat;
    let mut write_pos = 0usize;
    let mut in_chunk = Vec::<f32>::new();
    let mut out_chunk = Vec::<f32>::new();

    #[inline]
    fn drain_interleaved(
        interleaved: &[f32],
        skip_remaining: &mut usize,
        write_pos: &mut usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
        total_out_frames: usize,
    ) {
        let frames = interleaved.len() / 2;
        if *skip_remaining >= frames {
            *skip_remaining -= frames;
            return;
        }
        let start_f = *skip_remaining;
        *skip_remaining = 0;
        let rem = total_out_frames.saturating_sub(*write_pos);
        let take = (frames - start_f).min(rem);
        for i in 0..take {
            let idx = (start_f + i) * 2;
            out_l[*write_pos + i] = interleaved[idx];
            out_r[*write_pos + i] = interleaved[idx + 1];
        }
        *write_pos += take;
    }

    for seg in segments {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let seg_out_frames = seg.output_frames();
        if seg_out_frames == 0 {
            continue;
        }
        let s0 = ((seg.source_start_sec * sr_f).round() as usize).min(n);
        let s1 = ((seg.source_end_sec * sr_f).round() as usize).clamp(s0, n);
        let seg_in_frames = s1 - s0;

        // Process segment in cancel-checked chunks proportional in input/output.
        let mut out_done = 0usize;
        let mut in_done = 0usize;
        while out_done < seg_out_frames {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let out_step = (seg_out_frames - out_done).min(CHUNK_FRAMES);
            let target_in_end = if out_done + out_step >= seg_out_frames {
                seg_in_frames
            } else {
                (((out_done + out_step) as f64 / seg_out_frames as f64) * seg_in_frames as f64)
                    .round() as usize
            };
            let in_step = target_in_end.saturating_sub(in_done);

            in_chunk.clear();
            in_chunk.reserve(in_step * 2);
            for i in (s0 + in_done)..(s0 + in_done + in_step) {
                in_chunk.push(src_l[i]);
                in_chunk.push(src_r[i]);
            }

            out_chunk.resize(out_step * 2, 0.0);
            stretch.process(&in_chunk, &mut out_chunk);
            drain_interleaved(
                &out_chunk,
                &mut skip_remaining,
                &mut write_pos,
                &mut out_l,
                &mut out_r,
                total_out_frames,
            );

            in_done += in_step;
            out_done += out_step;
        }
    }

    // Flush remaining `output_latency` frames from the stretcher, reusing `out_chunk`.
    if out_lat > 0 && write_pos < total_out_frames {
        out_chunk.resize(out_lat * 2, 0.0);
        out_chunk.fill(0.0);
        stretch.flush(&mut out_chunk);
        drain_interleaved(
            &out_chunk,
            &mut skip_remaining,
            &mut write_pos,
            &mut out_l,
            &mut out_r,
            total_out_frames,
        );
    }

    Some((out_l, out_r))
}

// ============================================================================
// Background Render Worker & Weak-Ref In-Memory Cache
// ============================================================================

/// Parameters describing one background audio clip render request.
#[derive(Debug, Clone)]
pub struct AudioRenderRequest {
    pub track_id: TrackId,
    pub clip_id: ClipId,
    pub generation: u64,
    pub key: RenderCacheKey,
    pub source: Arc<AudioBuffer>,
    pub warp: WarpSettings,
    pub project_bpm: f64,
    pub transpose_semitones: f32,
    pub engine_sr: u32,
    /// Optional debounce delay (e.g. `150ms` while dragging markers; `Duration::ZERO` on click/load).
    pub debounce: Duration,
}

/// Completed render delivered back to the UI thread.
#[derive(Debug, Clone)]
pub struct AudioRenderCompleted {
    pub track_id: TrackId,
    pub clip_id: ClipId,
    pub generation: u64,
    pub key: RenderCacheKey,
    pub buffer: Arc<AudioBuffer>,
}

struct PendingJob {
    req: AudioRenderRequest,
    ready_at: Instant,
    cancel: Arc<AtomicBool>,
}

struct ActiveJob {
    clip: (TrackId, ClipId),
    key: RenderCacheKey,
    cancel: Arc<AtomicBool>,
}

/// A render to write to disk, if it is still in use by then.
struct UnsavedRender {
    key: RenderCacheKey,
    audio: Weak<AudioBuffer>,
    due: Instant,
}

enum Job {
    Render(PendingJob),
    Save(RenderCacheKey, Arc<AudioBuffer>),
}

#[derive(Default)]
struct WorkerState {
    shutdown: bool,
    /// Pending jobs keyed by `(TrackId, ClipId)` (latest-wins per clip).
    pending: HashMap<(TrackId, ClipId), PendingJob>,
    active: Vec<ActiveJob>,
    /// The last render of each clip that is not on disk.
    unsaved: HashMap<(TrackId, ClipId), UnsavedRender>,
    /// Whether a thread is writing. The others leave the disk alone.
    is_saving: bool,
    /// Weak-ref in-memory cache shared across split/duplicated clips & undo/redo.
    cache: HashMap<RenderCacheKey, Weak<AudioBuffer>>,
}

impl WorkerState {
    fn cached(&mut self, key: &RenderCacheKey) -> Option<Arc<AudioBuffer>> {
        let audio = self.cache.get(key)?.upgrade();
        if audio.is_none() {
            self.cache.remove(key);
        }
        audio
    }

    /// Forget what is under way for a clip.
    fn cancel(&mut self, clip: (TrackId, ClipId)) {
        if let Some(old) = self.pending.remove(&clip) {
            old.cancel.store(true, Ordering::Relaxed);
        }
        for job in self.active.iter().filter(|job| job.clip == clip) {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.unsaved.remove(&clip);
    }

    /// The next thing to do, or when there may be one.
    fn next_job(&mut self, now: Instant) -> Result<Job, Option<Instant>> {
        // What another thread renders already is worth waiting for. That thread tells when it is
        // done.
        let active = &self.active;
        let is_under_way = |key: &RenderCacheKey| {
            active.iter().any(|job| job.key == *key && !job.cancel.load(Ordering::Relaxed))
        };
        let renders = self.pending.iter().filter(|(_, job)| !is_under_way(&job.req.key));
        let render = renders.min_by_key(|(_, job)| job.ready_at).map(|(k, job)| (*k, job.ready_at));
        if let Some((clip, ready_at)) = render
            && ready_at <= now
        {
            let job = self.pending.remove(&clip).expect("key exists");
            self.active.push(ActiveJob {
                clip,
                key: job.req.key,
                cancel: Arc::clone(&job.cancel),
            });
            return Ok(Job::Render(job));
        }
        let mut save = None;
        while !self.is_saving {
            save = self.unsaved.iter().min_by_key(|(_, r)| r.due).map(|(k, r)| (*k, r.due));
            let Some((clip, _)) = save.filter(|(_, due)| *due <= now) else {
                break;
            };
            let render = self.unsaved.remove(&clip).expect("key exists");
            if let Some(audio) = render.audio.upgrade() {
                self.is_saving = true;
                return Ok(Job::Save(render.key, audio));
            }
        }
        let times = [render, save].into_iter().flatten().map(|(_, time)| time);
        Err(times.min())
    }
}

/// Renders use a lot of memory, and leave the rest of the computer to the audio threads.
const MAX_RENDER_THREADS: usize = 4;

/// Background render service on a few threads of low priority, with debouncing, chunked
/// cancellation, generation counters, and caching in memory and on disk.
pub struct AudioRenderService {
    state: Arc<(Mutex<WorkerState>, Condvar)>,
    completed_rx: Mutex<Receiver<AudioRenderCompleted>>,
    on_complete: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    workers: Vec<JoinHandle<()>>,
}

impl AudioRenderService {
    /// Without `files`, renders are only kept in memory.
    pub fn new(files: Option<RenderFiles>) -> Self {
        let state = Arc::new((Mutex::new(WorkerState::default()), Condvar::new()));
        let (tx, rx): (Sender<AudioRenderCompleted>, Receiver<AudioRenderCompleted>) =
            mpsc::channel();
        let on_complete: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> =
            Arc::new(Mutex::new(None));

        let files = files.map(Arc::new);
        let cores = thread::available_parallelism().map_or(1, |n| n.get());
        let workers = (0..(cores / 2).clamp(1, MAX_RENDER_THREADS)).filter_map(|i| {
            let worker = Worker {
                state: Arc::clone(&state),
                completed: tx.clone(),
                on_complete: Arc::clone(&on_complete),
                files: files.clone(),
            };
            thread::Builder::new()
                .name(format!("{APP_ID}-audio-render-{i}"))
                .spawn(move || {
                    lower_thread_priority();
                    worker.run();
                })
                .ok()
        });
        let workers = workers.collect();

        Self {
            state,
            completed_rx: Mutex::new(rx),
            on_complete,
            workers,
        }
    }

    /// Register a wake callback invoked from the render thread whenever a job completes
    /// (used to schedule a single GPUI refresh without any polling timer).
    pub fn set_on_complete(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.on_complete.lock() {
            *guard = Some(cb);
        }
    }

    /// Look up an already-rendered buffer in the weak-ref cache.
    pub fn lookup_cached(&self, key: RenderCacheKey) -> Option<Arc<AudioBuffer>> {
        self.state.0.lock().ok()?.cached(&key)
    }

    /// Queue a render request. Returns `Some(Arc<AudioBuffer>)` immediately on cache hit;
    /// otherwise cancels any stale in-flight render for the same clip and enqueues the job.
    pub fn request(&self, req: AudioRenderRequest) -> Option<Arc<AudioBuffer>> {
        let (lock, cvar) = &*self.state;
        let mut st = lock.lock().ok()?;
        let clip = (req.track_id, req.clip_id);
        st.cancel(clip);
        // Others may have waited for what was cancelled.
        cvar.notify_all();
        if let Some(audio) = st.cached(&req.key) {
            return Some(audio);
        }
        let ready_at = Instant::now() + req.debounce;
        st.pending.insert(
            clip,
            PendingJob {
                req,
                ready_at,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        None
    }

    /// Cancel any pending or active render for `(track_id, clip_id)`.
    pub fn cancel_clip(&self, track_id: TrackId, clip_id: ClipId) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut st) = lock.lock() {
            st.cancel((track_id, clip_id));
            cvar.notify_all();
        }
    }

    /// True if `(track_id, clip_id)` currently has a pending or in-flight render job.
    pub fn is_rendering(&self, track_id: TrackId, clip_id: ClipId) -> bool {
        let (lock, _) = &*self.state;
        let Ok(st) = lock.lock() else {
            return false;
        };
        let clip_key = (track_id, clip_id);
        st.pending.contains_key(&clip_key)
            || st
                .active
                .iter()
                .any(|job| job.clip == clip_key && !job.cancel.load(Ordering::Relaxed))
    }

    /// Drain all completed renders on the UI thread.
    pub fn drain_completed(&self) -> Vec<AudioRenderCompleted> {
        let mut out = Vec::new();
        if let Ok(rx) = self.completed_rx.lock() {
            while let Ok(item) = rx.try_recv() {
                out.push(item);
            }
        }
        out
    }
}

struct Worker {
    state: Arc<(Mutex<WorkerState>, Condvar)>,
    completed: Sender<AudioRenderCompleted>,
    on_complete: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    files: Option<Arc<RenderFiles>>,
}

impl Worker {
    fn run(self) {
        while let Some(job) = self.wait_for_job() {
            let is_ok = match job {
                Job::Render(job) => self.render(job),
                Job::Save(key, audio) => self.save(&key, &audio),
            };
            if is_ok.is_none() {
                return;
            }
        }
    }

    /// `None` once the service is gone.
    fn wait_for_job(&self) -> Option<Job> {
        let (lock, cvar) = &*self.state;
        let mut st = lock.lock().ok()?;
        while !st.shutdown {
            let now = Instant::now();
            st = match st.next_job(now) {
                Ok(job) => return Some(job),
                Err(Some(time)) => {
                    let wait = time.saturating_duration_since(now);
                    cvar.wait_timeout(st, wait).ok()?.0
                }
                Err(None) => cvar.wait(st).ok()?,
            };
        }
        None
    }

    fn save(&self, key: &RenderCacheKey, audio: &AudioBuffer) -> Option<()> {
        if let Some(files) = &self.files {
            files.write(key, audio);
        }
        let (lock, cvar) = &*self.state;
        lock.lock().ok()?.is_saving = false;
        cvar.notify_all();
        Some(())
    }

    fn render(&self, job: PendingJob) -> Option<()> {
        let PendingJob { req, cancel, .. } = job;
        let (lock, cvar) = &*self.state;

        // Another clip may have needed the same since the request.
        let cached = lock.lock().ok()?.cached(&req.key);
        let files = self.files.as_ref();
        let mut save_at = None;
        let rendered = cached
            .or_else(|| files?.read(&req.key).map(Arc::new))
            .or_else(|| {
                let start = Instant::now();
                let audio = render_audio_clip(
                    &req.source,
                    &req.warp,
                    req.project_bpm,
                    req.transpose_semitones,
                    req.engine_sr,
                    &cancel,
                )?;
                save_at = files
                    .filter(|files| start.elapsed() >= files.min_render_time)
                    .map(|files| Instant::now() + files.save_after);
                Some(Arc::new(audio))
            });

        let clip = (req.track_id, req.clip_id);
        let finished = {
            let mut st = lock.lock().ok()?;
            st.active.retain(|job| !Arc::ptr_eq(&job.cancel, &cancel));
            // Checked while nothing can be cancelled.
            let finished = rendered.filter(|_| !cancel.load(Ordering::Relaxed));
            if let Some(audio) = &finished {
                // Opportunistically prune dead weak refs when cache grows.
                if st.cache.len() > 256 {
                    st.cache.retain(|_, w| w.strong_count() > 0);
                }
                st.cache.insert(req.key, Arc::downgrade(audio));
                if let Some(due) = save_at {
                    let audio = Arc::downgrade(audio);
                    st.unsaved.insert(clip, UnsavedRender { key: req.key, audio, due });
                }
            }
            finished
        };
        // Clips that need the same audio have waited.
        cvar.notify_all();

        if let Some(buffer) = finished {
            let _ = self.completed.send(AudioRenderCompleted {
                track_id: req.track_id,
                clip_id: req.clip_id,
                generation: req.generation,
                key: req.key,
                buffer,
            });
            if let Ok(guard) = self.on_complete.lock()
                && let Some(cb) = guard.as_ref()
            {
                cb();
            }
        }
        Some(())
    }
}

impl Default for AudioRenderService {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Drop for AudioRenderService {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            for (_, job) in st.pending.drain() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            for job in &st.active {
                job.cancel.store(true, Ordering::Relaxed);
            }
            cvar.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use super::*;
    use daw_core::{AudioFileId, BeatsPreserve, WarpMarker};

    fn make_sine_buffer(sr: u32, secs: f64, freq_hz: f64) -> AudioBuffer {
        let frames = (sr as f64 * secs).round() as usize;
        let mut l = Vec::with_capacity(frames);
        let mut r = Vec::with_capacity(frames);
        for i in 0..frames {
            let s = (std::f64::consts::TAU * freq_hz * (i as f64 / sr as f64)).sin() as f32 * 0.5;
            l.push(s);
            r.push(s);
        }
        AudioBuffer::from_stereo(sr, l, r)
    }

    #[test]
    fn src_44100_to_48000_preserves_duration() {
        let src = make_sine_buffer(44_100, 1.0, 440.0);
        let cancel = AtomicBool::new(false);
        let out = render_audio_clip(
            &src,
            &WarpSettings::default(),
            120.0,
            0.0,
            48_000,
            &cancel,
        )
        .expect("rendered");
        assert_eq!(out.sample_rate, 48_000);
        assert!((out.frame_count() as isize - 48_000).abs() <= 4);
    }

    #[test]
    fn all_six_warp_modes_render_expected_length_and_signal() {
        let src = make_sine_buffer(48_000, 1.0, 220.0);
        let cancel = AtomicBool::new(false);

        let modes = [
            WarpMode::Beats {
                preserve: BeatsPreserve::Sixteenth,
                loop_mode: BeatsLoopMode::PingPong,
                envelope: 1.0,
            },
            WarpMode::Tones { grain_size_ms: 30.0 },
            WarpMode::Texture {
                grain_size: 65.0,
                flux: 0.25,
            },
            WarpMode::RePitch,
            WarpMode::Complex,
            WarpMode::ComplexPro {
                formants: 1.0,
                envelope: 128.0,
            },
        ];

        // Source is 1.0s at seg_bpm = 120 (2 beats). Project is 60 BPM => 2.0s output = 96_000 frames.
        for mode in modes {
            let warp = WarpSettings {
                enabled: true,
                seg_bpm: 120.0,
                lead_bpm: None,
                mode,
                markers: vec![WarpMarker::new(0.0, 0.0), WarpMarker::new(1.0, 2.0)],
            };
            let out = render_audio_clip(&src, &warp, 60.0, 3.0, 48_000, &cancel)
                .expect("mode rendered");
            assert_eq!(out.sample_rate, 48_000);
            assert!(
                (out.frame_count() as isize - 96_000).abs() <= 16,
                "mode {:?} produced {} frames",
                mode,
                out.frame_count()
            );
            let peak = out
                .left
                .iter()
                .fold(0.0f32, |acc, &x| acc.max(x.abs()));
            assert!(peak > 0.05, "mode {:?} produced silent output", mode);
        }
    }

    #[test]
    fn cancel_flag_aborts_render() {
        let src = make_sine_buffer(48_000, 1.0, 440.0);
        let cancel = AtomicBool::new(true);
        assert!(
            render_audio_clip(&src, &WarpSettings::default(), 120.0, 0.0, 48_000, &cancel).is_none()
        );
    }

    /// Asks for `source` stretched to `bpm`, for one of several clips.
    fn request(clip: u64, source: &Arc<AudioBuffer>, bpm: f64) -> AudioRenderRequest {
        let warp = WarpSettings {
            enabled: true,
            seg_bpm: 120.0,
            lead_bpm: None,
            mode: WarpMode::Complex,
            markers: Vec::new(),
        };
        // Each test has one source.
        static FILE: OnceLock<AudioFileId> = OnceLock::new();
        let file = *FILE.get_or_init(AudioFileId::random);
        AudioRenderRequest {
            track_id: TrackId(1),
            clip_id: ClipId(clip),
            generation: 1,
            key: RenderCacheKey::build(file, source.file_version, 48_000, &warp, bpm, 0.0),
            source: Arc::clone(source),
            warp,
            project_bpm: bpm,
            transpose_semitones: 0.0,
            engine_sr: 48_000,
            debounce: Duration::ZERO,
        }
    }

    fn wait_for(svc: &AudioRenderService, count: usize) -> Vec<AudioRenderCompleted> {
        let mut done = Vec::new();
        for _ in 0..1_000 {
            done.extend(svc.drain_completed());
            if done.len() >= count {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(done.len(), count);
        done
    }

    #[test]
    fn background_service_renders_and_caches() {
        let svc = AudioRenderService::default();
        let src = Arc::new(make_sine_buffer(48_000, 0.25, 440.0));
        let req = request(10, &src, 90.0);
        assert!(svc.request(req.clone()).is_none());
        let rendered = wait_for(&svc, 1).remove(0).buffer;
        // Second request with same key hits weak cache immediately!
        let cached = svc.lookup_cached(req.key).expect("cache hit");
        assert!(Arc::ptr_eq(&rendered, &cached));
        assert!(svc.request(req).is_some());
    }

    #[test]
    fn clips_that_need_the_same_audio_share_one_render() {
        let svc = AudioRenderService::default();
        let src = Arc::new(make_sine_buffer(48_000, 5.0, 440.0));
        for clip in 0..8 {
            assert!(svc.request(request(clip, &src, 90.0)).is_none());
        }
        // The others still get theirs if the clip it is rendered for changes.
        svc.cancel_clip(TrackId(1), ClipId(0));
        assert!(!svc.is_rendering(TrackId(1), ClipId(0)));
        let done = wait_for(&svc, 7);
        assert!(done.iter().all(|d| Arc::ptr_eq(&d.buffer, &done[0].buffer)));
        assert!((1..8).all(|clip| !svc.is_rendering(TrackId(1), ClipId(clip))));
    }

    #[test]
    fn many_different_clips_all_get_their_own_audio() {
        let svc = AudioRenderService::default();
        let src = Arc::new(make_sine_buffer(48_000, 0.5, 440.0));
        let bpm = |clip: u64| 80.0 + clip as f64;
        for clip in 0..24 {
            // Only the last request of a clip counts.
            svc.request(request(clip, &src, 200.0));
            svc.request(request(clip, &src, bpm(clip)));
        }
        let mut done = wait_for(&svc, 24);
        done.sort_by_key(|d| d.clip_id.0);
        for (clip, done) in done.iter().enumerate() {
            assert_eq!(done.key, request(clip as u64, &src, bpm(clip as u64)).key);
            let expected = 0.5 * 120.0 / bpm(clip as u64) * 48_000.0;
            assert!((done.buffer.frame_count() as f64 - expected).abs() < 16.0);
        }
    }

    #[test]
    fn renders_in_use_are_read_from_disk_the_next_time() {
        let dir = std::env::temp_dir().join(format!("daw-renders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let service = || {
            let mut files = RenderFiles::new(dir.clone());
            files.save_after = Duration::from_millis(300);
            files.min_render_time = Duration::ZERO;
            AudioRenderService::new(Some(files))
        };
        let count = || std::fs::read_dir(&dir).map_or(0, |files| files.count());
        let src = Arc::new(make_sine_buffer(48_000, 0.25, 440.0));

        let svc = service();
        // Dragged on at once, so that only the last one stays.
        svc.request(request(1, &src, 80.0));
        let passed = wait_for(&svc, 1);
        svc.request(request(1, &src, 90.0));
        let kept = wait_for(&svc, 1).remove(0).buffer;
        // Not in use any more.
        svc.request(request(2, &src, 100.0));
        drop(wait_for(&svc, 1));
        for _ in 0..500 {
            if count() > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(100));
        assert_eq!(count(), 1);
        drop((svc, passed));

        // Silence as the source shows that nothing is rendered.
        let mut silence = (*src).clone();
        silence.left.fill(0.0);
        silence.right.fill(0.0);
        let silence = Arc::new(silence);
        let svc = service();
        svc.request(request(1, &silence, 90.0));
        let read = wait_for(&svc, 1).remove(0).buffer;
        assert!(read.left == kept.left && read.right == kept.right);

        // Another version of the file.
        let edited = Arc::new((*silence).clone().with_file_version(7));
        svc.request(request(1, &edited, 90.0));
        let rendered = wait_for(&svc, 1).remove(0).buffer;
        assert!(rendered.left.iter().all(|s| s.abs() < 1e-6));
        drop(svc);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
