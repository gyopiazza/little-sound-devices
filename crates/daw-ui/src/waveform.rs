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
use gpui_kit::{
    Bounds, Corners, Hsla, PathBuilder, Pixels, RenderImage, Rgba, Window, fill, point, px, rgb,
    rgba, size,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

/// Zoom threshold (frames per pixel) below which we render a vector sample curve.
const SAMPLE_CURVE_MAX_FPP: f64 = 1.5;
/// Zoom threshold (frames per pixel) below which we render a vector envelope polygon
/// instead of 1px axis-aligned quads.
const VECTOR_ENVELOPE_MAX_FPP: f64 = 8.0;

/// Columns per cached waveform tile (256 cols × 8 bytes = 2 KB per tile).
const TILE_COLS: usize = 256;
/// Maximum cached peak tiles across the UI (~8 MB RAM cap).
const MAX_CACHED_TILES: usize = 4096;
/// Maximum GPU-uploaded `RenderImage` waveform tiles across the UI (~25–40 MB VRAM cap).
const MAX_IMAGE_TILES: usize = 512;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ImageTileKey {
    buffer_id: u64,
    /// `px_per_sec` quantized to 0.01 px/s so float jitter never busts the cache.
    px_per_sec_q: u64,
    tile_idx: u32,
    /// Tile height in device pixels.
    tex_h: u16,
    /// Logical-to-device vertical scale quantized to 0.01.
    scale_q: u16,
    /// Straight-alpha BGRA8 waveform color.
    color_bgra: [u8; 4],
}

/// Bounded cache of GPU-atlas-backed 256px `RenderImage` waveform tiles.
///
/// Replaces up to 256 per-column GPUI `Quad`s with a single `PolychromeSprite` per
/// tile, slashing scene primitive counts by ~256× on large/4K displays while sharing
/// one atlas entry across all looped repeats and duplicated clips.
struct WaveformImageEntry {
    img: Arc<RenderImage>,
    last_used: u64,
}

struct WaveformImageCache {
    map: HashMap<ImageTileKey, WaveformImageEntry>,
    clock: u64,
}

impl WaveformImageCache {
    fn new() -> Self {
        Self {
            map: HashMap::with_capacity(128),
            clock: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_build(
        &mut self,
        buffer: &AudioBuffer,
        px_per_sec: f64,
        px_per_sec_q: u64,
        tile_idx: u32,
        logical_h: f32,
        tex_h: u16,
        scale_q: u16,
        color_bgra: [u8; 4],
        evicted: &mut smallvec::SmallVec<[Arc<RenderImage>; 8]>,
    ) -> Arc<RenderImage> {
        let key = ImageTileKey {
            buffer_id: buffer.id,
            px_per_sec_q,
            tile_idx,
            tex_h,
            scale_q,
            color_bgra,
        };
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(entry) = self.map.get_mut(&key) {
            entry.last_used = now;
            return Arc::clone(&entry.img);
        }

        let peaks = WAVEFORM_TILE_CACHE.with(|cache| {
            cache
                .borrow_mut()
                .get_or_build(buffer, px_per_sec, tile_idx)
        });
        let max_buf_col = (buffer.duration_secs() * px_per_sec).ceil().max(0.0) as usize;
        let img = rasterize_waveform_tile(
            &peaks,
            (tile_idx as usize) * TILE_COLS,
            max_buf_col,
            logical_h,
            tex_h as usize,
            color_bgra,
        );

        // Incremental LRU eviction (8 coldest tiles instead of 128 at once) to avoid frame spikes.
        if self.map.len() >= MAX_IMAGE_TILES {
            for _ in 0..8 {
                let oldest_key = self
                    .map
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| *k);
                let Some(old_key) = oldest_key else {
                    break;
                };
                if let Some(old_entry) = self.map.remove(&old_key) {
                    evicted.push(old_entry.img);
                }
            }
        }
        self.map.insert(
            key,
            WaveformImageEntry {
                img: Arc::clone(&img),
                last_used: now,
            },
        );
        img
    }
}

#[inline]
fn hsla_to_bgra8(color: Hsla) -> [u8; 4] {
    let rgba: Rgba = color.into();
    [
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Rasterize one 256-column waveform peak tile into a straight-alpha BGRA8 `RenderImage`.
///
/// Transparent pixels retain `[b, g, r, 0]` so bilinear texture filtering in Metal
/// never introduces dark edge halos.
fn rasterize_waveform_tile(
    peaks: &[(f32, f32)],
    tile_base_col: usize,
    max_buf_col: usize,
    logical_h: f32,
    tex_h: usize,
    color_bgra: [u8; 4],
) -> Arc<RenderImage> {
    let w = TILE_COLS;
    let h = tex_h.max(1);
    let mut bytes = vec![0u8; w * h * 4];
    let clear_px = [color_bgra[0], color_bgra[1], color_bgra[2], 0];
    for px_bytes in bytes.chunks_exact_mut(4) {
        px_bytes.copy_from_slice(&clear_px);
    }

    let h_f = h as f32;
    let scale_y = h_f / logical_h.max(1.0);
    let mid_y = h_f * 0.5;
    let pad = (logical_h * 0.08).clamp(2.0, 6.0) * scale_y;
    let half_h = (h_f * 0.5 - pad).max(1.0);
    let min_bar = scale_y.max(1.0);
    let base_a = color_bgra[3] as f32;

    for (c, &(draw_min, draw_max)) in peaks.iter().enumerate().take(w) {
        if tile_base_col + c >= max_buf_col {
            continue;
        }
        let (top_y, bot_y) = if draw_min.abs().max(draw_max.abs()) < 1e-4 {
            let half_line = (0.5 * scale_y).max(0.5);
            ((mid_y - half_line).clamp(0.0, h_f), (mid_y + half_line).clamp(0.0, h_f))
        } else {
            let mut ty = mid_y - draw_max * half_h;
            let mut by = mid_y - draw_min * half_h;
            if by - ty < min_bar {
                let cy = 0.5 * (ty + by);
                ty = cy - 0.5 * min_bar;
                by = cy + 0.5 * min_bar;
            }
            (ty.clamp(0.0, h_f), by.clamp(0.0, h_f))
        };

        let y0 = (top_y.floor() as isize).clamp(0, h as isize - 1) as usize;
        let y1 = (bot_y.ceil() as isize).clamp(y0 as isize + 1, h as isize) as usize;
        for y in y0..y1 {
            let cov = ((y as f32 + 1.0).min(bot_y) - (y as f32).max(top_y)).clamp(0.0, 1.0);
            bytes[(y * w + c) * 4 + 3] = (base_a * cov).round() as u8;
        }
    }

    let img = RgbaImage::from_raw(w as u32, h as u32, bytes)
        .expect("waveform tile dimensions match byte buffer");
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(img), 1)))
}

thread_local! {
    static WAVEFORM_TILE_CACHE: RefCell<WaveformTileCache> = RefCell::new(WaveformTileCache::new());
    static WAVEFORM_IMAGE_CACHE: RefCell<WaveformImageCache> = RefCell::new(WaveformImageCache::new());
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
        paint_waveform_tiled_envelope(
            buffer,
            buf_dur,
            ox,
            oy,
            h,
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
fn paint_waveform_tiled_envelope(
    buffer: &AudioBuffer,
    buf_dur: f64,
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
    let max_buf_col = (buf_dur * px_per_sec).ceil().max(0.0) as i64;
    if max_buf_col <= 0 || h <= 1.0 {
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
    let scale_factor = window.scale_factor();
    let max_local_x = (max_buf_col as f64 - buf_x_at_zero) as f32;
    let clamped_draw_x1 = draw_x1.min(max_local_x);
    if clamped_draw_x1 <= draw_x0 {
        return;
    }

    let px_per_sec_q = (px_per_sec * 100.0).round().max(1.0) as u64;
    let tex_h = (h * scale_factor).round().clamp(4.0, 512.0) as u16;
    let scale_y = (tex_h as f32) / h.max(1.0);
    let scale_q = (scale_y * 100.0).round().clamp(1.0, 65535.0) as u16;
    let color_bgra = hsla_to_bgra8(color);

    let mut evicted: smallvec::SmallVec<[Arc<RenderImage>; 8]> = smallvec::SmallVec::new();
    WAVEFORM_IMAGE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        for tile_idx in first_tile..=last_tile {
            let tile_base_col = tile_idx * TILE_COLS;
            let tile_x0 = (tile_base_col as f64 - buf_x_at_zero) as f32;
            let tile_w = TILE_COLS as f32;
            let vis_x0 = tile_x0.max(draw_x0);
            let vis_x1 = (tile_x0 + tile_w).min(clamped_draw_x1);
            if vis_x1 - vis_x0 <= 0.1 {
                continue;
            }

            let img = cache.get_or_build(
                buffer,
                px_per_sec,
                px_per_sec_q,
                tile_idx as u32,
                h,
                tex_h,
                scale_q,
                color_bgra,
                &mut evicted,
            );

            let image_bounds =
                Bounds::new(point(px(ox + tile_x0), px(oy)), size(px(tile_w), px(h)));
            let clip_bounds = Bounds::new(
                point(px(ox + vis_x0), px(oy)),
                size(px(vis_x1 - vis_x0), px(h)),
            );
            let _ = window.paint_image(
                clip_bounds,
                image_bounds,
                Corners::default(),
                img,
                0,
                false,
            );
        }
    });

    for old_img in evicted {
        let _ = window.drop_image(old_img);
    }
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

    ENVELOPE_SCRATCH.with(|scratch| {
        let mut cols = scratch.borrow_mut();
        cols.clear();
        let min_half_stroke = 0.7f32;
        let inv_px_per_sec = 1.0 / px_per_sec;

        for xi in x_start..x_end {
            let x0 = (xi as f32).max(draw_x0);
            let x1 = ((xi + 1) as f32).min(draw_x1);
            if x1 - x0 <= 0.01 {
                continue;
            }
            let t0 = start_secs + (x0 as f64) * inv_px_per_sec;
            let t1 = start_secs + (x1 as f64) * inv_px_per_sec;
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
    });
}

thread_local! {
    static ENVELOPE_SCRATCH: RefCell<Vec<(f32, f32, f32)>> = RefCell::new(Vec::with_capacity(512));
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
    let start_px = start_secs * px_per_sec;
    let draw_dots = px_per_sample >= 8.0;

    if first_int <= last_int {
        for frame in first_int..=last_int {
            let lx = ((frame as f64) * px_per_sample - start_px) as f32;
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

/// Paint a crisp downward-pointing triangular marker (`▼`) centered horizontally at `center_x`
/// with top edge at `y`, width `w`, and height `h` (used for the Insert Marker in the Scrub Area).
pub fn paint_down_marker_triangle(
    center_x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Hsla,
    window: &mut Window,
) {
    let half_w = w * 0.5;
    let mut builder = PathBuilder::fill();
    builder.move_to(point(px(center_x - half_w), px(y)));
    builder.line_to(point(px(center_x + half_w), px(y)));
    builder.line_to(point(px(center_x), px(y + h)));
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Paint the shared time-selection overlay (translucent blue span with solid vertical start/end
/// lines for a range, or a thin white insert line for a point) in Arrangement, Audio Detail,
/// and MIDI Piano Roll views.
#[allow(clippy::too_many_arguments)]
pub fn paint_time_selection_overlay(
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    px_per_beat: f32,
    scroll_x: f32,
    selection: Option<(f64, f64, bool)>,
    window: &mut Window,
) {
    let Some((s0, s1, is_range)) = selection else {
        return;
    };
    if is_range {
        let x0 = (s0 as f32) * px_per_beat - scroll_x;
        let x1 = (s1 as f32) * px_per_beat - scroll_x;
        let left = x0.min(x1).max(0.0);
        let right = x0.max(x1).min(w);
        if right > left {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + left), px(oy)), size(px(right - left), px(h))),
                rgba(0x7CB8FF40),
            ));
        }
        if x0 >= 0.0 && x0 <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + x0 - 0.75), px(oy)), size(px(1.5), px(h))),
                rgb(0xA8D4FF),
            ));
        }
        if x1 >= 0.0 && x1 <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + x1 - 0.75), px(oy)), size(px(1.5), px(h))),
                rgb(0xA8D4FF),
            ));
        }
    } else {
        let hx = (s0 as f32) * px_per_beat - scroll_x;
        if hx >= 0.0 && hx <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + hx - 0.75), px(oy)), size(px(1.5), px(h))),
                rgb(0xFFFFFF),
            ));
        }
    }
}

/// Paint the subtle scrub-bar start/end marker triangles (`▼`) for an active time-range selection,
/// or a single Insert Marker triangle when no range is active.
#[allow(clippy::too_many_arguments)]
pub fn paint_scrub_selection_markers(
    ox: f32,
    oy: f32,
    bw: f32,
    bh: f32,
    tri_w: f32,
    tri_h: f32,
    range_x: Option<(f32, f32)>,
    point_x: Option<f32>,
    window: &mut Window,
) {
    let marker_color: Hsla = rgb(0x4DD6FF).into();
    let tri_y = oy + (bh - tri_h - 1.0).max(1.0);
    if let Some((sx0, sx1)) = range_x {
        let left = sx0.min(sx1);
        let right = sx0.max(sx1);
        if left >= -8.0 && left <= bw + 8.0 {
            paint_down_marker_triangle(ox + left, tri_y, tri_w, tri_h, marker_color, window);
        }
        if right >= -8.0 && right <= bw + 8.0 {
            paint_down_marker_triangle(ox + right, tri_y, tri_w, tri_h, marker_color, window);
        }
    } else if let Some(px_pos) = point_x {
        if px_pos >= -8.0 && px_pos <= bw + 8.0 {
            paint_down_marker_triangle(ox + px_pos, tri_y, tri_w, tri_h, marker_color, window);
        }
    }
}

/// Paint a full Scrub Area canvas (adaptive bar ticks + start/end or single Insert Marker `▼`),
/// shared between Arrangement and Clip Detail panels.
#[allow(clippy::too_many_arguments)]
pub fn paint_scrub_area_canvas(
    bounds: Bounds<Pixels>,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    range_x: Option<(f32, f32)>,
    point_x: Option<f32>,
    window: &mut Window,
) {
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw <= 1.0 || bh <= 1.0 {
        return;
    }
    let bpb = beats_per_bar.max(1) as f32;
    let px_per_bar = (px_per_beat * bpb).max(1.0);
    let mut bar_step = 1usize;
    while (bar_step as f32) * px_per_bar < 40.0 {
        bar_step *= 2;
    }
    let first_bar = ((scroll_x / px_per_bar).floor().max(0.0) as usize / bar_step) * bar_step;
    let visible_bars = ((bw + 160.0) / px_per_bar).ceil() as usize + bar_step;
    let end_bar = first_bar + visible_bars;

    window.with_content_mask(Some(gpui_kit::ContentMask { bounds }), |window| {
        let tick_color = rgb(0x252830);
        let mut bar = first_bar;
        while bar <= end_bar {
            let beat = (bar * beats_per_bar.max(1) as usize) as f32;
            let tx = beat * px_per_beat - scroll_x;
            if tx > bw + 4.0 {
                break;
            }
            if tx >= -1.0 {
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + tx), px(oy)), size(px(1.0), px(bh))),
                    tick_color,
                ));
            }
            bar += bar_step;
        }
        paint_scrub_selection_markers(ox, oy, bw, bh, 9.0, 6.0, range_x, point_x, window);
    });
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

    #[test]
    fn image_tile_cache_rasterizes_bgra_and_evicts_cleanly() {
        let buf = AudioBuffer::from_stereo(48_000, vec![0.5; 48_000 * 2], vec![0.5; 48_000 * 2]);
        let mut cache = WaveformImageCache::new();
        let mut evicted = smallvec::SmallVec::new();
        let color: Hsla = gpui_kit::rgb(0xE8A85A).into();
        let color_bgra = hsla_to_bgra8(color);

        let img1 = cache.get_or_build(&buf, 128.0, 12800, 0, 40.0, 80, 200, color_bgra, &mut evicted);
        let img2 = cache.get_or_build(&buf, 128.0, 12800, 0, 40.0, 80, 200, color_bgra, &mut evicted);
        assert!(Arc::ptr_eq(&img1, &img2));
        assert!(evicted.is_empty());

        let sz = img1.size(0);
        assert_eq!(sz.width.0, TILE_COLS as i32);
        assert_eq!(sz.height.0, 80);

        let bytes = img1.as_bytes(0).expect("tile pixels present");
        // Top row (y = 0, inside vertical padding) must stay transparent with edge-safe RGB.
        assert_eq!(bytes[3], 0);
        assert_eq!(&bytes[0..3], &hsla_to_bgra8(color)[0..3]);
        // Active waveform pixel above center (positive peak +0.5) must be opaque.
        let sample_y = 30usize;
        assert_eq!(bytes[(sample_y * TILE_COLS + 10) * 4 + 3], 255);

        // Eviction returns dropped images so callers can release GPU atlas slots.
        for i in 0..(MAX_IMAGE_TILES + 16) {
            let pps = 60.0 + i as f64;
            let _ = cache.get_or_build(
                &buf,
                pps,
                (pps * 100.0).round() as u64,
                0,
                40.0,
                80,
                200,
                color_bgra,
                &mut evicted,
            );
        }
        assert!(cache.map.len() <= MAX_IMAGE_TILES);
        assert!(!evicted.is_empty());
    }
}
