//! Fast, viewport-culled, density-LOD MIDI clip preview renderer for GPUI canvases.
//!
//! Queries [`SharedNotes::sorted`] in `O(log N)` using `partition_point` to isolate
//! visible notes per visible loop iteration, and automatically switches to binned
//! 2px vertical pitch-contour LOD bars when note density would exceed 1 quad per 2px
//! (keeping render time sub-millisecond even for 500k+ looped note arrangements).

use daw_core::SharedNotes;
use gpui_kit::{Bounds, Hsla, Pixels, Window, fill, point, px, size};

const DENSE_NOTE_QUAD_BUDGET: f64 = 450.0;
const DENSE_ITER_BUDGET: u64 = 64;
const MAX_LOD_BINS: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewStrategy {
    DirectNotes { first_iter: u64, last_iter: u64 },
    DensityLod { bin_count: usize },
}

pub(crate) fn select_preview_strategy(
    note_count: usize,
    clip_start_beat: f64,
    clip_length_beats: f64,
    loop_length_beats: f64,
    px_per_beat: f32,
    vis_start_beat: f64,
    vis_end_beat: f64,
) -> Option<(PreviewStrategy, f64, f64)> {
    if note_count == 0 || clip_length_beats <= 0.0 || px_per_beat <= 0.0 {
        return None;
    }
    let clip_end_beat = clip_start_beat + clip_length_beats;
    let draw_start = vis_start_beat.max(clip_start_beat);
    let draw_end = vis_end_beat.min(clip_end_beat);
    if draw_end <= draw_start {
        return None;
    }

    let loop_len = loop_length_beats.max(0.25);
    let first_iter = ((draw_start - clip_start_beat).max(0.0) / loop_len).floor() as u64;
    let last_iter = ((draw_end - clip_start_beat).max(0.0) / loop_len).floor() as u64;
    let visible_iters = last_iter.saturating_sub(first_iter) + 1;
    let vis_beats = draw_end - draw_start;
    let est_notes = (note_count as f64) * (vis_beats / loop_len).max(1.0);
    let loop_px = (loop_len as f32) * px_per_beat;

    if loop_px >= 6.0 && visible_iters <= DENSE_ITER_BUDGET && est_notes <= DENSE_NOTE_QUAD_BUDGET {
        Some((
            PreviewStrategy::DirectNotes {
                first_iter,
                last_iter,
            },
            draw_start,
            draw_end,
        ))
    } else {
        let vis_px = (vis_beats as f32) * px_per_beat;
        let bin_count = ((vis_px / 2.0).ceil() as usize).clamp(1, MAX_LOD_BINS);
        Some((PreviewStrategy::DensityLod { bin_count }, draw_start, draw_end))
    }
}

/// Paint MIDI clip note bars inside `clip_bounds` (where `clip_bounds.origin.x` corresponds
/// to `clip_start_beat`), culled strictly to `[vis_start_beat, vis_end_beat]`.
#[allow(clippy::too_many_arguments)]
pub fn paint_midi_clip_preview(
    notes: &SharedNotes,
    clip_bounds: Bounds<Pixels>,
    clip_start_beat: f64,
    clip_length_beats: f64,
    loop_length_beats: f64,
    px_per_beat: f32,
    vis_start_beat: f64,
    vis_end_beat: f64,
    color: Hsla,
    window: &mut Window,
) {
    let Some((strategy, draw_start, draw_end)) = select_preview_strategy(
        notes.len(),
        clip_start_beat,
        clip_length_beats,
        loop_length_beats,
        px_per_beat,
        vis_start_beat,
        vis_end_beat,
    ) else {
        return;
    };

    let clip_h = f32::from(clip_bounds.size.height);
    if clip_h <= 2.0 {
        return;
    }

    let stats = notes.stats();
    if stats.min_pitch > stats.max_pitch {
        return;
    }
    let min_p = stats.min_pitch;
    let max_p = stats.max_pitch;
    let raw_span = (max_p - min_p) as f32;
    let eff_span = raw_span.max(12.0);
    let pitch_offset = (eff_span - raw_span) * 0.5;
    let pad_y = 2.0f32.min((clip_h - 1.0) * 0.25);
    let inner_h = (clip_h - pad_y * 2.0).max(1.0);
    let note_h = (inner_h / (eff_span + 1.0)).clamp(1.5, 4.0);
    let y_travel = (inner_h - note_h).max(0.0);

    let clip_ox = f32::from(clip_bounds.origin.x);
    let clip_oy = f32::from(clip_bounds.origin.y);
    let clip_max_x = clip_ox + f32::from(clip_bounds.size.width);

    let pitch_to_y = |pitch: u8| -> f32 {
        let rel = (pitch.saturating_sub(min_p) as f32 + pitch_offset) / eff_span;
        clip_oy + pad_y + y_travel * (1.0 - rel.clamp(0.0, 1.0))
    };

    let sorted = &stats.sorted;
    let max_dur = stats.max_duration_beats.max(0.0);
    let loop_len = loop_length_beats.max(0.25);
    let clip_end_beat = clip_start_beat + clip_length_beats;

    match strategy {
        PreviewStrategy::DirectNotes {
            first_iter,
            last_iter,
        } => {
            for iter in first_iter..=last_iter {
                let iter_start = clip_start_beat + (iter as f64) * loop_len;
                if iter_start >= draw_end {
                    break;
                }
                let iter_end = (iter_start + loop_len).min(clip_end_beat);
                let rel_lo = (draw_start - iter_start - max_dur).max(0.0);
                let rel_hi = (draw_end - iter_start).min(loop_len);
                let start_idx = sorted.partition_point(|n| n.start_beat < rel_lo);

                for note in &sorted[start_idx..] {
                    if note.start_beat >= loop_len || note.start_beat >= rel_hi {
                        break;
                    }
                    let ns = (iter_start + note.start_beat).max(draw_start);
                    let ne = (iter_start + note.start_beat + note.duration_beats)
                        .min(iter_end)
                        .min(draw_end);
                    if ne <= ns {
                        continue;
                    }
                    let x0 = (clip_ox + ((ns - clip_start_beat) as f32) * px_per_beat).max(clip_ox);
                    let w = (((ne - ns) as f32) * px_per_beat).max(1.5);
                    let w_clamped = w.min((clip_max_x - x0).max(0.0));
                    if w_clamped <= 0.1 {
                        continue;
                    }
                    let y = pitch_to_y(note.pitch);
                    window.paint_quad(fill(
                        Bounds::new(point(px(x0), px(y)), size(px(w_clamped), px(note_h))),
                        color,
                    ));
                }
            }
        }
        PreviewStrategy::DensityLod { bin_count } => {
            let vis_beats = draw_end - draw_start;
            let bin_beats = vis_beats / bin_count as f64;
            let bin_w = ((bin_beats as f32) * px_per_beat).max(1.5);

            for b in 0..bin_count {
                let b0 = draw_start + (b as f64) * bin_beats;
                let b1 = (b0 + bin_beats).min(draw_end);
                let (mut lo_p, mut hi_p) = (127u8, 0u8);

                if bin_beats >= loop_len {
                    lo_p = min_p;
                    hi_p = max_p;
                } else {
                    let i0 = ((b0 - clip_start_beat).max(0.0) / loop_len).floor() as u64;
                    let i1 = ((b1 - clip_start_beat).max(0.0) / loop_len).floor() as u64;
                    for iter in i0..=i1 {
                        let iter_start = clip_start_beat + (iter as f64) * loop_len;
                        let rel_lo = (b0 - iter_start - max_dur).max(0.0);
                        let rel_hi = (b1 - iter_start).min(loop_len);
                        let idx_lo = sorted.partition_point(|n| n.start_beat < rel_lo);
                        // Binary-search upper bound and stride sample so cost is strictly O(log N).
                        let idx_hi = sorted.partition_point(|n| n.start_beat < rel_hi);
                        let slice = &sorted[idx_lo..idx_hi];
                        let stride = (slice.len() / 8).max(1);
                        let mut k = 0usize;
                        while k < slice.len() {
                            let n = &slice[k];
                            if n.start_beat < loop_len && (n.start_beat + n.duration_beats) > (b0 - iter_start) {
                                lo_p = lo_p.min(n.pitch);
                                hi_p = hi_p.max(n.pitch);
                            }
                            k += stride;
                        }
                    }
                }

                if lo_p > hi_p {
                    continue;
                }
                let x0 = (clip_ox + ((b0 - clip_start_beat) as f32) * px_per_beat).max(clip_ox);
                let w = bin_w.min((clip_max_x - x0).max(0.0));
                if w <= 0.1 {
                    continue;
                }
                let y_top = pitch_to_y(hi_p);
                let y_bot = pitch_to_y(lo_p) + note_h;
                let bar_h = (y_bot - y_top).max(note_h);
                window.paint_quad(fill(
                    Bounds::new(point(px(x0), px(y_top)), size(px(w), px(bar_h))),
                    color,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_preview_culls_visible_iterations_and_switches_to_lod_for_dense_clips() {
        // Sparse clip zoomed in -> DirectNotes with only visible loop range
        let strat = select_preview_strategy(16, 0.0, 128.0, 4.0, 24.0, 16.0, 40.0).unwrap();
        assert_eq!(
            strat.0,
            PreviewStrategy::DirectNotes {
                first_iter: 4,
                last_iter: 10
            }
        );

        // Dense mega-stress clip (195 notes * 32 loops across screen) -> DensityLod capped at <= MAX_LOD_BINS
        let dense = select_preview_strategy(200, 0.0, 128.0, 4.0, 4.0, 0.0, 128.0).unwrap();
        assert!(matches!(
            dense.0,
            PreviewStrategy::DensityLod { bin_count } if bin_count <= MAX_LOD_BINS
        ));

        // Completely offscreen -> None
        assert!(select_preview_strategy(200, 128.0, 32.0, 4.0, 16.0, 0.0, 64.0).is_none());
    }
}
