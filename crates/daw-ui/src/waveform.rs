//! High-performance, LOD-aware continuous audio waveform renderer for GPUI.
//!
//! Three automatic zoom tiers balance GPU throughput and visual crispness:
//! - **Coarse / medium zoom (`frames_per_px > 8.0`)**: contiguous 1px GPU-batched
//!   quads (`paint_quad`) queried in O(1) from [`daw_core::WaveformPyramid`].
//! - **Cycle-level zoom (`1.5 <= frames_per_px <= 8.0`)**: single antialiased vector
//!   envelope polygon (`PathBuilder::fill`) eliminating 1px stair-stepping on slopes.
//! - **Sample-level zoom (`frames_per_px < 1.5`)**: crisp antialiased sample-accurate
//!   polyline (`PathBuilder::stroke`), with sample vertex dots when `px_per_sample >= 8.0`.
//!
//! Every pixel maps directly to exact audio frames via `(start_secs, px_per_sec)`
//! so split clips render seamlessly across boundaries.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use daw_core::AudioBuffer;
use gpui_kit::{Bounds, Hsla, PathBuilder, Window, fill, point, px, size};

/// Zoom threshold (frames per pixel) below which we render a vector sample curve.
const SAMPLE_CURVE_MAX_FPP: f64 = 1.5;
/// Zoom threshold (frames per pixel) below which we render a vector envelope polygon
/// instead of 1px axis-aligned quads.
const VECTOR_ENVELOPE_MAX_FPP: f64 = 8.0;

/// Columns per cached waveform tile (256 cols × 8 bytes = 2 KB per tile).
const TILE_COLS: usize = 256;
/// Maximum cached tiles across the UI (~8 MB RAM cap).
const MAX_CACHED_TILES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TileKey {
    buffer_id: u64,
    /// `px_per_sec` quantized to 0.01 px/s so float jitter never busts the cache.
    px_per_sec_q: u64,
    tile_idx: u32,
}

/// Bounded FIFO/LRU-like cache of pre-computed 256px waveform envelope tiles,
/// keyed in buffer-time space so split clips, duplicated clips, looped repeats,
/// and scrolling viewports all share the exact same pre-computed columns.
struct WaveformTileCache {
    map: HashMap<TileKey, Arc<[(f32, f32)]>>,
    order: VecDeque<TileKey>,
}

impl WaveformTileCache {
    fn new() -> Self {
        Self {
            map: HashMap::with_capacity(128),
            order: VecDeque::with_capacity(MAX_CACHED_TILES),
        }
    }

    fn get_or_build(
        &mut self,
        buffer: &AudioBuffer,
        px_per_sec: f64,
        tile_idx: u32,
    ) -> Arc<[(f32, f32)]> {
        let px_per_sec_q = (px_per_sec * 100.0).round().max(1.0) as u64;
        let key = TileKey {
            buffer_id: buffer.id,
            px_per_sec_q,
            tile_idx,
        };
        if let Some(tile) = self.map.get(&key) {
            return Arc::clone(tile);
        }

        let tile = Self::build_tile(buffer, px_per_sec, tile_idx);
        if self.map.len() >= MAX_CACHED_TILES {
            // Evict oldest quarter in amortized O(1) to keep memory strictly bounded.
            let evict_count = MAX_CACHED_TILES / 4;
            for _ in 0..evict_count {
                if let Some(old_key) = self.order.pop_front() {
                    self.map.remove(&old_key);
                }
            }
        }
        self.order.push_back(key);
        self.map.insert(key, Arc::clone(&tile));
        tile
    }

    fn build_tile(buffer: &AudioBuffer, px_per_sec: f64, tile_idx: u32) -> Arc<[(f32, f32)]> {
        let total_frames = buffer.frame_count();
        let sr = buffer.sample_rate as f64;
        let buf_dur = buffer.duration_secs();
        let base_col = (tile_idx as usize) * TILE_COLS;
        let mut cols = Vec::with_capacity(TILE_COLS);

        // Seed continuity from the immediately preceding buffer pixel column if valid.
        let mut prev_range: Option<(f32, f32)> = if base_col > 0 && total_frames > 0 {
            let pt0 = ((base_col - 1) as f64) / px_per_sec;
            let pt1 = (base_col as f64) / px_per_sec;
            if pt0 < buf_dur {
                let pf0 = (pt0 * sr).floor() as usize;
                if pf0 < total_frames {
                    let pf1 =
                        ((pt1.min(buf_dur) * sr).ceil() as usize).clamp(pf0 + 1, total_frames);
                    let (mn, mx) = buffer.query_min_max(pf0, pf1);
                    Some((mn.clamp(-1.0, 1.0), mx.clamp(-1.0, 1.0)))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        for c in 0..TILE_COLS {
            let gcol = base_col + c;
            let t0 = (gcol as f64) / px_per_sec;
            let t1 = ((gcol + 1) as f64) / px_per_sec;
            if t0 >= buf_dur || total_frames == 0 {
                cols.push((0.0, 0.0));
                prev_range = None;
                continue;
            }
            let f0 = (t0 * sr).floor() as usize;
            if f0 >= total_frames {
                cols.push((0.0, 0.0));
                prev_range = None;
                continue;
            }
            let f1 = ((t1.min(buf_dur) * sr).ceil() as usize).clamp(f0 + 1, total_frames);
            let (mut min_v, mut max_v) = buffer.query_min_max(f0, f1);
            min_v = min_v.clamp(-1.0, 1.0);
            max_v = max_v.clamp(-1.0, 1.0);

            let (draw_min, draw_max) = if let Some((p_min, p_max)) = prev_range {
                (min_v.min(p_max), max_v.max(p_min))
            } else {
                (min_v, max_v)
            };
            prev_range = Some((min_v, max_v));
            cols.push((draw_min, draw_max));
        }

        cols.into()
    }
}

thread_local! {
    static WAVEFORM_TILE_CACHE: RefCell<WaveformTileCache> = RefCell::new(WaveformTileCache::new());
}

/// Paint a continuous, viewport-culled bipolar waveform for `[draw_x0, draw_x1]`
/// (in coordinates relative to `ox`).
///
/// - `ox, oy, h`: screen-space origin X (where `local_x = 0.0`), top Y, and height.
/// - `draw_x0..draw_x1`: visible local X span to paint (caller clips to viewport).
/// - `start_secs`: time in `buffer` (seconds) at `local_x = 0.0`.
/// - `px_per_sec`: horizontal scale in pixels per second (`px_per_beat * bpm / 60.0`).
#[allow(clippy::too_many_arguments)]
pub fn paint_waveform_segment(
    buffer: &AudioBuffer,
    ox: f32,
    oy: f32,
    h: f32,
    draw_x0: f32,
    draw_x1: f32,
    start_secs: f64,
    px_per_sec: f64,
    color: Hsla,
    window: &mut Window,
) {
    let total_frames = buffer.frame_count();
    if total_frames == 0 || buffer.sample_rate == 0 || px_per_sec <= 1e-6 || draw_x1 <= draw_x0 {
        return;
    }

    let sr = buffer.sample_rate as f64;
    let buf_dur = buffer.duration_secs();
    let mid_y = oy + h * 0.5;
    let pad = (h * 0.08).clamp(2.0, 6.0);
    let half_h = (h * 0.5 - pad).max(2.0);
    let frames_per_px = sr / px_per_sec;

    if frames_per_px > VECTOR_ENVELOPE_MAX_FPP {
        paint_waveform_quad_envelope(
            buffer,
            total_frames,
            sr,
            buf_dur,
            ox,
            mid_y,
            half_h,
            draw_x0,
            draw_x1,
            start_secs,
            px_per_sec,
            color,
            window,
        );
    } else if frames_per_px >= SAMPLE_CURVE_MAX_FPP {
        paint_waveform_vector_envelope(
            buffer,
            total_frames,
            sr,
            buf_dur,
            ox,
            mid_y,
            half_h,
            draw_x0,
            draw_x1,
            start_secs,
            px_per_sec,
            color,
            window,
        );
    } else {
        paint_waveform_samples(
            buffer,
            total_frames,
            sr,
            ox,
            mid_y,
            half_h,
            draw_x0,
            draw_x1,
            start_secs,
            px_per_sec,
            color,
            window,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_waveform_quad_envelope(
    buffer: &AudioBuffer,
    _total_frames: usize,
    _sr: f64,
    buf_dur: f64,
    ox: f32,
    mid_y: f32,
    half_h: f32,
    draw_x0: f32,
    draw_x1: f32,
    start_secs: f64,
    px_per_sec: f64,
    color: Hsla,
    window: &mut Window,
) {
    let max_buf_col = (buf_dur * px_per_sec).ceil().max(0.0) as i64;
    if max_buf_col <= 0 {
        return;
    }

    // Buffer-space pixel offset at local x = 0.0.
    let buf_x_at_zero = start_secs * px_per_sec;
    let first_col = ((buf_x_at_zero + draw_x0 as f64).floor() as i64).clamp(0, max_buf_col);
    let last_col = ((buf_x_at_zero + draw_x1 as f64).ceil() as i64).clamp(first_col, max_buf_col);
    if last_col <= first_col {
        return;
    }

    let first_tile = (first_col as usize) / TILE_COLS;
    let last_tile = ((last_col - 1) as usize) / TILE_COLS;
    let mut silent_span: Option<(f32, f32)> = None;
    let flush_silent = |span: &mut Option<(f32, f32)>, window: &mut Window| {
        if let Some((sx0, sx1)) = span.take() {
            if sx1 - sx0 > 0.01 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(ox + sx0), px(mid_y - 0.5)),
                        size(px(sx1 - sx0), px(1.0)),
                    ),
                    color,
                ));
            }
        }
    };

    for tile_idx in first_tile..=last_tile {
        let tile = WAVEFORM_TILE_CACHE.with(|cache| {
            cache
                .borrow_mut()
                .get_or_build(buffer, px_per_sec, tile_idx as u32)
        });
        let tile_base_col = tile_idx * TILE_COLS;
        let c_start = (first_col as usize).saturating_sub(tile_base_col);
        let c_end = ((last_col as usize).saturating_sub(tile_base_col)).min(TILE_COLS);

        for c in c_start..c_end {
            let gcol = (tile_base_col + c) as f64;
            let local_x0 = ((gcol - buf_x_at_zero) as f32).max(draw_x0);
            let local_x1 = ((gcol + 1.0 - buf_x_at_zero) as f32).min(draw_x1);
            let col_w = local_x1 - local_x0;
            if col_w <= 0.01 {
                continue;
            }
            let (draw_min, draw_max) = tile[c];
            if draw_min.abs().max(draw_max.abs()) < 1e-4 {
                match silent_span {
                    Some((_, ref mut sx1)) if (local_x0 - *sx1).abs() <= 0.5 => {
                        *sx1 = local_x1;
                    }
                    _ => {
                        flush_silent(&mut silent_span, window);
                        silent_span = Some((local_x0, local_x1));
                    }
                }
                continue;
            }
            flush_silent(&mut silent_span, window);

            let top_y = mid_y - draw_max * half_h;
            let bot_y = mid_y - draw_min * half_h;
            let bar_h = (bot_y - top_y).max(1.0);

            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox + local_x0), px(top_y)),
                    size(px(col_w), px(bar_h)),
                ),
                color,
            ));
        }
    }
    flush_silent(&mut silent_span, window);
}

/// Smooth antialiased vector envelope polygon for cycle-level zoom (`1.5..=8.0` frames/px).
/// Traces upper max-peaks left-to-right and lower min-peaks right-to-left in one GPU path.
#[allow(clippy::too_many_arguments)]
fn paint_waveform_vector_envelope(
    buffer: &AudioBuffer,
    total_frames: usize,
    sr: f64,
    buf_dur: f64,
    ox: f32,
    mid_y: f32,
    half_h: f32,
    draw_x0: f32,
    draw_x1: f32,
    start_secs: f64,
    px_per_sec: f64,
    color: Hsla,
    window: &mut Window,
) {
    let x_start = draw_x0.floor() as i32;
    let x_end = draw_x1.ceil() as i32;
    let capacity = (x_end - x_start).max(0) as usize;
    if capacity == 0 {
        return;
    }

    let mut cols: Vec<(f32, f32, f32)> = Vec::with_capacity(capacity);
    let min_half_stroke = 0.7f32;

    for xi in x_start..x_end {
        let x0 = (xi as f32).max(draw_x0);
        let x1 = ((xi + 1) as f32).min(draw_x1);
        if x1 - x0 <= 0.01 {
            continue;
        }
        let t0 = start_secs + (x0 as f64) / px_per_sec;
        let t1 = start_secs + (x1 as f64) / px_per_sec;
        if t1 <= 0.0 || t0 >= buf_dur {
            continue;
        }
        let f0 = (t0.max(0.0) * sr).floor() as usize;
        if f0 >= total_frames {
            continue;
        }
        let f1 = ((t1.min(buf_dur) * sr).ceil() as usize).clamp(f0 + 1, total_frames);
        let (min_v, max_v) = buffer.query_min_max(f0, f1);
        let mut top_y = mid_y - max_v.clamp(-1.0, 1.0) * half_h;
        let mut bot_y = mid_y - min_v.clamp(-1.0, 1.0) * half_h;
        if bot_y - top_y < min_half_stroke * 2.0 {
            let cy = 0.5 * (top_y + bot_y);
            top_y = cy - min_half_stroke;
            bot_y = cy + min_half_stroke;
        }
        cols.push((ox + 0.5 * (x0 + x1), top_y, bot_y));
    }

    if cols.len() < 2 {
        if let Some(&(cx, top_y, bot_y)) = cols.first() {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(cx - 0.5), px(top_y)),
                    size(px(1.0), px(bot_y - top_y)),
                ),
                color,
            ));
        }
        return;
    }

    let mut builder = PathBuilder::fill();
    builder.move_to(point(px(cols[0].0), px(cols[0].1)));
    for &(x, top_y, _) in &cols[1..] {
        builder.line_to(point(px(x), px(top_y)));
    }
    for &(x, _, bot_y) in cols.iter().rev() {
        builder.line_to(point(px(x), px(bot_y)));
    }
    builder.close();

    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

#[inline]
fn sample_mono_interp(buffer: &AudioBuffer, frame_pos: f64, total_frames: usize) -> f32 {
    if total_frames == 0 {
        return 0.0;
    }
    let clamped = frame_pos.clamp(0.0, (total_frames - 1) as f64);
    let i0 = clamped.floor() as usize;
    let i1 = (i0 + 1).min(total_frames - 1);
    let frac = (clamped - i0 as f64) as f32;
    let s0 = buffer.sample_mono(i0);
    let s1 = buffer.sample_mono(i1);
    (s0 + (s1 - s0) * frac).clamp(-1.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn paint_waveform_samples(
    buffer: &AudioBuffer,
    total_frames: usize,
    sr: f64,
    ox: f32,
    mid_y: f32,
    half_h: f32,
    draw_x0: f32,
    draw_x1: f32,
    start_secs: f64,
    px_per_sec: f64,
    color: Hsla,
    window: &mut Window,
) {
    let t0 = start_secs + (draw_x0 as f64) / px_per_sec;
    let t1 = start_secs + (draw_x1 as f64) / px_per_sec;
    let buf_dur = (total_frames as f64) / sr;
    if t1 <= 0.0 || t0 >= buf_dur {
        return;
    }

    let clamped_t0 = t0.max(0.0);
    let clamped_t1 = t1.min(buf_dur);
    let f_start_exact = clamped_t0 * sr;
    let f_end_exact = clamped_t1 * sr;
    let first_int = (f_start_exact.ceil() as usize).min(total_frames - 1);
    let last_int = (f_end_exact.floor() as usize).min(total_frames - 1);

    let mut builder = PathBuilder::stroke(px(1.5));
    let x_start = ((clamped_t0 - start_secs) * px_per_sec) as f32;
    let y_start = mid_y - sample_mono_interp(buffer, f_start_exact, total_frames) * half_h;
    builder.move_to(point(px(ox + x_start), px(y_start)));

    let px_per_sample = px_per_sec / sr;
    let draw_dots = px_per_sample >= 8.0;

    if first_int <= last_int {
        for frame in first_int..=last_int {
            let t = (frame as f64) / sr;
            let lx = ((t - start_secs) * px_per_sec) as f32;
            let s = buffer.sample_mono(frame).clamp(-1.0, 1.0);
            let sy = mid_y - s * half_h;
            builder.line_to(point(px(ox + lx), px(sy)));

            if draw_dots && lx >= draw_x0 && lx <= draw_x1 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(ox + lx - 1.5), px(sy - 1.5)),
                        size(px(3.0), px(3.0)),
                    ),
                    color,
                ));
            }
        }
    }

    let x_end = ((clamped_t1 - start_secs) * px_per_sec) as f32;
    let y_end = mid_y - sample_mono_interp(buffer, f_end_exact, total_frames) * half_h;
    builder.line_to(point(px(ox + x_end), px(y_end)));

    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Paint a crisp Ableton-style triangular region marker (`▶` when `pointing_right` is `true`,
/// `◀` when `false`) anchored at `(x, y)` with width `w` and height `h`.
pub fn paint_region_marker_triangle(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    pointing_right: bool,
    color: Hsla,
    window: &mut Window,
) {
    let mut builder = PathBuilder::fill();
    if pointing_right {
        // Right-pointing flag anchored with vertical edge at `x`:
        // (x, y) -> (x + w, y + h*0.5) -> (x, y + h)
        builder.move_to(point(px(x), px(y)));
        builder.line_to(point(px(x + w), px(y + h * 0.5)));
        builder.line_to(point(px(x), px(y + h)));
        builder.close();
    } else {
        // Left-pointing flag anchored with vertical edge at `x`:
        // (x, y) -> (x - w, y + h*0.5) -> (x, y + h)
        builder.move_to(point(px(x), px(y)));
        builder.line_to(point(px(x - w), px(y + h * 0.5)));
        builder.line_to(point(px(x), px(y + h)));
        builder.close();
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_cache_reuses_arc_across_requests_and_enforces_memory_bound() {
        let buf = AudioBuffer::from_stereo(48_000, vec![0.5; 48_000 * 4], vec![0.5; 48_000 * 4]);
        let mut cache = WaveformTileCache::new();

        let t1 = cache.get_or_build(&buf, 128.0, 0);
        let t2 = cache.get_or_build(&buf, 128.0, 0);
        assert!(
            Arc::ptr_eq(&t1, &t2),
            "identical tile lookup must reuse cached Arc"
        );
        assert_eq!(t1.len(), TILE_COLS);
        assert!((t1[0].1 - 0.5).abs() < 1e-5);

        // Distinct zoom levels stay separate, and cache stays bounded under MAX_CACHED_TILES.
        for i in 0..(MAX_CACHED_TILES + 64) {
            let _ = cache.get_or_build(&buf, 50.0 + i as f64, 0);
        }
        assert!(cache.map.len() <= MAX_CACHED_TILES);
    }
}
