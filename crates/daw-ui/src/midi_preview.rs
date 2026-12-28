//! Fast, viewport-culled MIDI clip preview renderer for GPUI canvases.
//!
//! Always draws the real note bars (never an approximation), anchored to absolute
//! clip coordinates so the preview is identical at every scroll position. Cost is
//! bounded by merging, per pitch row, notes that touch or overlap at the current
//! pixel resolution:
//!
//! 1. One loop iteration's notes are folded into per-pitch beat-space runs
//!    (gaps under ~0.75 px merge), computed once per paint in `O(notes)`.
//! 2. Runs are stamped for each visible loop iteration in pitch-major order and
//!    merged again across iterations, so the emitted quad count is bounded by
//!    `pitch rows × visible pixel width` regardless of note or loop count.

use std::cell::RefCell;

use daw_core::{MidiNote, SharedNotes};
use gpui_kit::{Bounds, Hsla, Pixels, Window, fill, point, px, size};

use crate::theme::theme;

/// Minimum painted note width (logical px).
const MIN_NOTE_PX: f32 = 1.5;
/// Gaps narrower than this (logical px) between same-pitch notes merge into one bar.
const MERGE_GAP_PX: f32 = 0.75;
/// Below this loop width (px) every pitch present repeats faster than the eye can
/// resolve, so each pitch is drawn as a single continuous bar across the visible span.
const CONTINUOUS_LOOP_PX: f32 = 3.0;

/// A merged same-pitch bar inside one loop iteration, in loop-relative beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NoteRun {
    pub pitch: u8,
    pub start: f64,
    pub end: f64,
}

thread_local! {
    static RUN_SCRATCH: RefCell<Vec<NoteRun>> = const { RefCell::new(Vec::new()) };
}

/// Fold start-sorted notes of one loop iteration (`[offset_beats, offset_beats + loop_len)`)
/// into per-pitch runs (loop-relative beats in `[0, loop_len)`), merging same-pitch notes
/// separated by less than `merge_gap_beats`. Output is grouped by pitch (ascending) and
/// start-sorted within each pitch.
pub(crate) fn build_loop_runs(
    sorted: &[MidiNote],
    offset_beats: f64,
    loop_len: f64,
    merge_gap_beats: f64,
    out: &mut Vec<NoteRun>,
) {
    out.clear();
    let region_start = offset_beats.max(0.0);
    let region_end = region_start + loop_len;
    let start_idx = sorted.partition_point(|n| n.start_beat < region_start);
    let mut open: [Option<(f64, f64)>; 128] = [None; 128];
    for note in &sorted[start_idx..] {
        if note.start_beat >= region_end {
            break;
        }
        let s = (note.start_beat - region_start).max(0.0);
        let e = (note.start_beat + note.duration_beats - region_start)
            .min(loop_len)
            .max(s);
        let p = (note.pitch & 0x7F) as usize;
        match &mut open[p] {
            Some((_, oe)) if s <= *oe + merge_gap_beats => {
                *oe = oe.max(e);
            }
            slot => {
                if let Some((os, oe)) = slot.take() {
                    out.push(NoteRun {
                        pitch: p as u8,
                        start: os,
                        end: oe,
                    });
                }
                *slot = Some((s, e));
            }
        }
    }
    for (p, slot) in open.iter().enumerate() {
        if let Some((os, oe)) = *slot {
            out.push(NoteRun {
                pitch: p as u8,
                start: os,
                end: oe,
            });
        }
    }
    // Zero-allocation stable counting sort by pitch (0..=127), preserving start order within
    // each pitch without triggering `slice::sort_by_key`'s heap scratch buffer.
    if out.len() > 1 {
        let mut counts = [0u32; 128];
        for r in out.iter() {
            counts[(r.pitch & 0x7F) as usize] += 1;
        }
        let mut offsets = [0usize; 128];
        let mut acc = 0usize;
        for p in 0..128 {
            offsets[p] = acc;
            acc += counts[p] as usize;
        }
        SORT_SCRATCH.with(|scratch| {
            let mut tmp = scratch.borrow_mut();
            tmp.resize(
                out.len(),
                NoteRun {
                    pitch: 0,
                    start: 0.0,
                    end: 0.0,
                },
            );
            for &r in out.iter() {
                let p = (r.pitch & 0x7F) as usize;
                let dst = offsets[p];
                offsets[p] = dst + 1;
                tmp[dst] = r;
            }
            let n = out.len();
            out.copy_from_slice(&tmp[..n]);
        });
    }
}

thread_local! {
    static SORT_SCRATCH: RefCell<Vec<NoteRun>> = RefCell::new(Vec::with_capacity(256));
}

/// Paint MIDI clip note bars inside `clip_bounds` (where `clip_bounds.origin.x` corresponds
/// to `clip_start_beat`), culled strictly to `[vis_start_beat, vis_end_beat]`. `cut_beats` of the
/// first loop iteration are cut off.
#[allow(clippy::too_many_arguments)]
pub fn paint_midi_clip_preview(
    notes: &SharedNotes,
    offset_beats: f64,
    clip_bounds: Bounds<Pixels>,
    clip_start_beat: f64,
    clip_length_beats: f64,
    loop_length_beats: f64,
    cut_beats: f64,
    px_per_beat: f32,
    vis_start_beat: f64,
    vis_end_beat: f64,
    color: Hsla,
    window: &mut Window,
) {
    if notes.is_empty() || clip_length_beats <= 0.0 || px_per_beat <= 0.0 {
        return;
    }
    let clip_end_beat = clip_start_beat + clip_length_beats;
    let draw_start = vis_start_beat.max(clip_start_beat);
    let draw_end = vis_end_beat.min(clip_end_beat);
    if draw_end <= draw_start {
        return;
    }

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
    let m = &theme().clip;
    let note_h = (inner_h / (eff_span + 1.0)).clamp(m.note_min_h, m.note_max_h);
    let y_travel = (inner_h - note_h).max(0.0);

    let clip_ox = f32::from(clip_bounds.origin.x);
    let clip_oy = f32::from(clip_bounds.origin.y);
    let clip_max_x = clip_ox + f32::from(clip_bounds.size.width);

    let pitch_to_y = |pitch: u8| -> f32 {
        let rel = (pitch.saturating_sub(min_p) as f32 + pitch_offset) / eff_span;
        clip_oy + pad_y + y_travel * (1.0 - rel.clamp(0.0, 1.0))
    };
    let beat_to_x = |beat: f64| -> f32 { clip_ox + ((beat - clip_start_beat) as f32) * px_per_beat };

    let loop_len = loop_length_beats.max(daw_core::MIN_LENGTH_BEATS);
    let loop_px = (loop_len as f32) * px_per_beat;
    let merge_gap_beats = (MERGE_GAP_PX / px_per_beat) as f64;
    let first_pass_beat = clip_start_beat - cut_beats;
    let first_iter = ((draw_start - first_pass_beat).max(0.0) / loop_len).floor() as u64;
    let last_iter = ((draw_end - first_pass_beat).max(0.0) / loop_len).floor() as u64;

    RUN_SCRATCH.with(|scratch| {
        let mut runs = scratch.borrow_mut();
        build_loop_runs(&stats.sorted, offset_beats, loop_len, merge_gap_beats, &mut runs);
        if runs.is_empty() {
            return;
        }

        let vis_x0 = beat_to_x(draw_start).max(clip_ox);
        let vis_x1 = beat_to_x(draw_end).min(clip_max_x);
        let paint_bar_at_y = |y: f32, x0: f32, x1: f32, window: &mut Window| {
            let cx0 = x0.max(vis_x0);
            let cx1 = x1.min(vis_x1);
            if cx1 - cx0 <= 0.1 {
                return;
            }
            window.paint_quad(fill(
                Bounds::new(point(px(cx0), px(y)), size(px(cx1 - cx0), px(note_h))),
                color,
            ));
        };

        // Very short loops at low zoom: every present pitch recurs every few pixels.
        if loop_px < CONTINUOUS_LOOP_PX && last_iter > first_iter {
            let mut last_pitch: Option<u8> = None;
            for run in runs.iter() {
                if last_pitch != Some(run.pitch) {
                    last_pitch = Some(run.pitch);
                    paint_bar_at_y(pitch_to_y(run.pitch), vis_x0, vis_x1, window);
                }
            }
            return;
        }

        let mut group_start = 0usize;
        while group_start < runs.len() {
            let pitch = runs[group_start].pitch;
            let y = pitch_to_y(pitch);
            let mut group_end = group_start + 1;
            while group_end < runs.len() && runs[group_end].pitch == pitch {
                group_end += 1;
            }
            let group = &runs[group_start..group_end];
            group_start = group_end;

            let mut open: Option<(f32, f32)> = None;
            for iter in first_iter..=last_iter {
                let iter_start = first_pass_beat + (iter as f64) * loop_len;
                if iter_start >= draw_end {
                    break;
                }
                let iter_end = (iter_start + loop_len).min(clip_end_beat);
                for run in group {
                    let rs = iter_start + run.start;
                    if rs >= draw_end || rs >= iter_end {
                        break;
                    }
                    let re = (iter_start + run.end).min(iter_end);
                    let x0 = beat_to_x(rs);
                    let x1 = beat_to_x(re).max(x0 + MIN_NOTE_PX);
                    if x1 <= vis_x0 {
                        continue;
                    }
                    match &mut open {
                        Some((_, ox1)) if x0 <= *ox1 + MERGE_GAP_PX => {
                            *ox1 = ox1.max(x1);
                        }
                        slot => {
                            if let Some((ox0, ox1)) = slot.take() {
                                paint_bar_at_y(y, ox0, ox1, window);
                            }
                            *slot = Some((x0, x1));
                        }
                    }
                }
            }
            if let Some((ox0, ox1)) = open {
                paint_bar_at_y(y, ox0, ox1, window);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(pitch: u8, start: f64, dur: f64) -> MidiNote {
        MidiNote {
            pitch,
            start_beat: start,
            duration_beats: dur,
            velocity: 100,
            ..Default::default()
        }
    }

    #[test]
    fn loop_runs_merge_touching_same_pitch_notes_and_clip_to_loop() {
        let sorted = vec![
            note(60, 0.0, 0.5),
            note(64, 0.25, 0.25),
            note(60, 0.5, 0.5),  // touches previous 60 -> merges
            note(60, 2.0, 0.5),  // separate run
            note(64, 3.5, 2.0),  // clipped to loop end (4.0)
            note(67, 4.0, 1.0),  // outside loop -> ignored
        ];
        let mut runs = Vec::new();
        build_loop_runs(&sorted, 0.0, 4.0, 0.01, &mut runs);
        assert_eq!(
            runs,
            vec![
                NoteRun { pitch: 60, start: 0.0, end: 1.0 },
                NoteRun { pitch: 60, start: 2.0, end: 2.5 },
                NoteRun { pitch: 64, start: 0.25, end: 0.5 },
                NoteRun { pitch: 64, start: 3.5, end: 4.0 },
            ]
        );
    }

    #[test]
    fn loop_runs_respect_region_offset_beats() {
        let sorted = vec![
            note(60, 0.0, 0.5),  // before region -> excluded
            note(62, 2.0, 0.5),  // at region start -> 0.0..0.5
            note(64, 3.5, 2.0),  // clipped to region end (4.0) -> 1.5..2.0
            note(67, 4.0, 1.0),  // after region -> excluded
        ];
        let mut runs = Vec::new();
        build_loop_runs(&sorted, 2.0, 2.0, 0.01, &mut runs);
        assert_eq!(
            runs,
            vec![
                NoteRun { pitch: 62, start: 0.0, end: 0.5 },
                NoteRun { pitch: 64, start: 1.5, end: 2.0 },
            ]
        );
    }

    #[test]
    fn loop_runs_merge_sub_pixel_gaps_only() {
        let sorted = vec![note(60, 0.0, 1.0), note(60, 1.05, 1.0)];
        let mut runs = Vec::new();
        // 0.05-beat gap: merged at coarse zoom (gap threshold 0.1 beat) ...
        build_loop_runs(&sorted, 0.0, 8.0, 0.1, &mut runs);
        assert_eq!(runs.len(), 1);
        // ... but kept distinct when zoomed in (gap threshold 0.01 beat).
        build_loop_runs(&sorted, 0.0, 8.0, 0.01, &mut runs);
        assert_eq!(runs.len(), 2);
    }
}
