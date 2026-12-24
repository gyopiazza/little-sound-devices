//! Hardware-composited live playback overlay (macOS Core Animation `CALayer`s).
//!
//! Renders dynamic 8 Hz playback indicators (arrangement & clip-detail playheads,
//! digital time/bars-beats readouts, and mixer peak meters) on independent Core Animation
//! sublayers so GPUI does not re-render or present full Retina Metal frames during
//! steady playback (`present_hz == 0`).

use std::time::{Duration, Instant};

use daw_core::{TrackId, TransportSnapshot, samples_to_beats};

const OVERLAY_TICK_SECS: f64 = 1.0 / 8.0;

/// A stretch the playhead covers at a steady speed. It jumps between one step and the next.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GlideStep {
    secs: f64,
    from: f64,
    to: f64,
}

/// Result of computing the playhead glide target for a single overlay tick.
#[derive(Debug, Clone, PartialEq)]
struct PlayheadTarget {
    /// Clamped current musical beat (never exceeding `stop_at_sample` while playing toward it).
    current_beat: f64,
    /// Clamped current time in seconds (for the digital transport readout).
    current_secs: f64,
    /// The way there from `current_beat`, in beats. Never empty; has a jump at the loop's end.
    steps: Vec<GlideStep>,
    /// Core Animation glide duration in seconds (`0.0` means snap immediately).
    glide_duration_secs: f64,
    /// True when the lookahead target was clamped to `stop_at_sample`.
    clamped_to_stop: bool,
}

/// Compute the playhead target beat and glide duration for an overlay tick.
///
/// While `moving`, the playhead leads by one tick (`tick_secs`) so Core Animation's linear
/// glide tracks the live audio clock with zero lag. Two things bend that glide:
/// - `stop_at_sample` (e.g. `Option+Space` Play Selection) ends it early, so that the playhead
///   arrives at the exact stop point at 1x speed without overshooting and snapping back.
/// - At the end of `loop_samples` it jumps to the loop's start at the exact time, and goes on.
fn compute_playhead_target(
    current_sample: f64,
    sample_rate: f64,
    bpm: f64,
    tick_secs: f64,
    moving: bool,
    stop_at_sample: Option<u64>,
    loop_samples: Option<(u64, u64)>,
) -> PlayheadTarget {
    let sr = sample_rate.max(1.0);
    let bpm = bpm.max(1.0);
    let to_beat = |sample: f64| (sample / sr) * (bpm / 60.0);

    let mut sample = current_sample.max(0.0);
    let mut left = if moving { sr * tick_secs } else { 0.0 };
    let mut clamped_to_stop = false;
    let mut loop_ahead = None;
    if let Some(stop) = stop_at_sample.filter(|_| moving) {
        sample = sample.min(stop as f64);
        let remaining = stop as f64 - sample;
        if remaining <= left {
            clamped_to_stop = true;
            left = remaining;
        }
    } else if moving {
        // Playback that starts past the loop never enters it.
        loop_ahead = loop_samples
            .map(|(start, end)| (start as f64, end as f64))
            .filter(|&(start, end)| start < end && sample <= end);
        if let Some((start, _)) = loop_ahead.filter(|&(_, end)| sample == end) {
            sample = start;
        }
    }

    let current_beat = to_beat(sample);
    let current_secs = sample / sr;
    let glide_duration_secs = if left <= sr * 0.002 { 0.0 } else { left / sr };
    let mut steps = Vec::with_capacity(2);
    if glide_duration_secs == 0.0 {
        let beat = match stop_at_sample.filter(|_| clamped_to_stop) {
            Some(stop) => samples_to_beats(stop, sr, bpm),
            None => current_beat,
        };
        steps.push(GlideStep { secs: 0.0, from: beat, to: beat });
    }
    while glide_duration_secs > 0.0 {
        let run = loop_ahead.map_or(left, |(_, end)| left.min(end - sample));
        steps.push(GlideStep {
            secs: run / sr,
            from: to_beat(sample),
            to: to_beat(sample + run),
        });
        left -= run;
        match loop_ahead {
            Some((start, _)) if left > 0.0 => sample = start,
            _ => break,
        }
    }
    PlayheadTarget {
        current_beat,
        current_secs,
        steps,
        glide_duration_secs,
        clamped_to_stop,
    }
}

/// How far playback is ahead of the engine's last report, given a position predicted by the
/// clock, which does not know about the loop.
fn samples_ahead(predicted: f64, snap: &TransportSnapshot) -> f64 {
    let ahead = predicted - snap.sample_position as f64;
    match snap.loop_samples {
        Some((start, end)) if (start..=end).contains(&snap.sample_position) => {
            let len = (end - start) as f64;
            ahead - len * (ahead / len).round()
        }
        _ => ahead,
    }
}

/// Where the playhead is drawn, out of sight, while it is outside the clip in Clip Detail.
const OUTSIDE_X: f64 = -1000.0;

/// Logical window-space rectangle in top-left origin points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct OverlayRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl OverlayRect {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

/// Classification of a mixer meter slot (scrollable track strip vs pinned Return/Master).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterSlotKind {
    Track,
    Return,
    Master,
}

/// Geometry of a stereo L/R meter slot registered during UI paint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterSlot {
    pub id: TrackId,
    pub kind: MeterSlotKind,
    pub bounds: OverlayRect,
    pub clipped_to_scroll: bool,
}

/// Playhead of a sample preview. It runs at a constant speed from `started`, so its position
/// follows from the time alone and nothing has to poll the engine for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewPlayhead {
    pub started: Instant,
    /// Position in the sample at `started`.
    pub from_secs: f64,
    /// Length of the sample.
    pub duration_secs: f64,
}

impl PreviewPlayhead {
    /// Position at `now` as a fraction of the sample's length.
    pub fn position(&self, now: Instant) -> f32 {
        let secs = self.from_secs + now.saturating_duration_since(self.started).as_secs_f64();
        (secs / self.duration_secs.max(1e-6)).clamp(0.0, 1.0) as f32
    }

    /// Time left at `now` until the sample ends.
    pub fn remaining(&self, now: Instant) -> Duration {
        let total = Duration::from_secs_f64((self.duration_secs - self.from_secs).max(0.0));
        total.saturating_sub(now.saturating_duration_since(self.started))
    }
}

/// Current viewport layout synchronized from GPUI panels to [`LiveOverlay`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OverlayLayout {
    /// Arrangement tracks canvas viewport (top-left window coordinates).
    pub arr_clip: OverlayRect,
    pub arr_px_per_beat: f32,
    pub arr_scroll_x: f32,

    /// Clip Detail canvas viewport (audio waveform ruler/area OR piano roll grid).
    pub detail_clip: OverlayRect,
    pub detail_open: bool,
    pub detail_clip_start_beat: f64,
    pub detail_clip_length_beats: f64,
    pub detail_clip_loop_beats: f64,
    pub detail_wrap_loop: bool,
    pub detail_px_per_beat: f32,
    pub detail_scroll_x: f32,

    /// Transport readout rectangles (`MM:SS.mmm` and `Bar.Beat.16th`).
    pub time_rect: OverlayRect,
    pub bars_rect: OverlayRect,
    pub beats_per_bar: u32,

    /// Mixer clipping rectangles and active visible meter slots.
    pub mixer_scroll_clip: OverlayRect,
    pub mixer_pinned_clip: OverlayRect,
    pub meter_slots: Vec<MeterSlot>,

    /// Waveform of the sample preview in the browser, and its playhead while it plays.
    pub preview_clip: OverlayRect,
    pub preview: Option<PreviewPlayhead>,

    /// True when modal dialogs/popups/settings occlude the main DAW workspace.
    pub occluded: bool,
    /// Area of an open popover, where nothing is drawn so that it stays readable.
    pub cutout: OverlayRect,
    /// True when GPUI needs an 8 Hz UI tick (recording live preview, follow-scroll, or expanded automation).
    pub needs_ui_tick: bool,
}

impl OverlayLayout {
    /// `steps` in the Arrangement's points.
    fn arrangement_path(&self, steps: &[GlideStep]) -> Vec<GlideStep> {
        let x = |beat: f64| beat * self.arr_px_per_beat as f64 - self.arr_scroll_x as f64;
        steps
            .iter()
            .map(|s| GlideStep { secs: s.secs, from: x(s.from), to: x(s.to) })
            .collect()
    }

    /// `steps` in Clip Detail's points, going round the clip's own loop.
    fn detail_path(&self, steps: &[GlideStep]) -> Vec<GlideStep> {
        let px_per_beat = self.detail_px_per_beat as f64;
        let clip_start = self.detail_clip_start_beat;
        let clip_end = clip_start + self.detail_clip_length_beats;
        let loop_len = self.detail_clip_loop_beats.max(0.01);
        let mut path = Vec::with_capacity(steps.len() + 1);
        for step in steps {
            let moving = step.to > step.from;
            let mut beat = step.from;
            loop {
                let past_end = if moving { beat >= clip_end } else { beat > clip_end };
                let (next, x) = if beat < clip_start {
                    (clip_start.min(step.to), None)
                } else if past_end {
                    (step.to, None)
                } else {
                    let mut in_loop = beat - clip_start;
                    let mut next = clip_end.min(step.to);
                    if self.detail_wrap_loop {
                        in_loop %= loop_len;
                        // Rounding can leave it a hair before the end of the round it finished.
                        if loop_len - in_loop < 1e-9 {
                            in_loop = 0.0;
                        }
                        next = next.min(beat + loop_len - in_loop);
                    }
                    (next, Some(in_loop * px_per_beat - self.detail_scroll_x as f64))
                };
                let share = if moving { (next - beat) / (step.to - step.from) } else { 1.0 };
                path.push(GlideStep {
                    secs: step.secs * share,
                    from: x.unwrap_or(OUTSIDE_X),
                    to: x.map_or(OUTSIDE_X, |x| x + (next - beat) * px_per_beat),
                });
                beat = next;
                if beat >= step.to {
                    break;
                }
            }
        }
        path
    }

    /// Copy all fields from `other`, reusing `self.meter_slots` heap capacity.
    #[inline]
    pub fn copy_from(&mut self, other: &Self) {
        self.arr_clip = other.arr_clip;
        self.arr_px_per_beat = other.arr_px_per_beat;
        self.arr_scroll_x = other.arr_scroll_x;
        self.detail_clip = other.detail_clip;
        self.detail_open = other.detail_open;
        self.detail_clip_start_beat = other.detail_clip_start_beat;
        self.detail_clip_length_beats = other.detail_clip_length_beats;
        self.detail_clip_loop_beats = other.detail_clip_loop_beats;
        self.detail_wrap_loop = other.detail_wrap_loop;
        self.detail_px_per_beat = other.detail_px_per_beat;
        self.detail_scroll_x = other.detail_scroll_x;
        self.time_rect = other.time_rect;
        self.bars_rect = other.bars_rect;
        self.beats_per_bar = other.beats_per_bar;
        self.mixer_scroll_clip = other.mixer_scroll_clip;
        self.mixer_pinned_clip = other.mixer_pinned_clip;
        self.meter_slots.clear();
        self.meter_slots.extend_from_slice(&other.meter_slots);
        self.preview_clip = other.preview_clip;
        self.preview = other.preview;
        self.occluded = other.occluded;
        self.cutout = other.cutout;
        self.needs_ui_tick = other.needs_ui_tick;
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::rc::{Rc, Weak};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Instant;

    use block2::RcBlock;
    use daw_core::{MeterLevel, MeterSnapshot, TrackId, TransportSnapshot};
    use daw_engine::SharedTransport;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2_app_kit::{
        NSFont, NSFontWeight, NSFontWeightMedium, NSFontWeightSemibold, NSView, NSWindow,
    };
    use objc2_core_foundation::{CFRetained, CFType, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext,
        CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    };
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSDictionary, NSNumber, NSRunLoop, NSRunLoopCommonModes,
        NSString, NSTimer, NSValue, ns_string,
    };
    use objc2_quartz_core::{
        CAAction, CABasicAnimation, CAKeyframeAnimation, CALayer, CAMediaTiming,
        CAMediaTimingFunction, CATextLayer, CATransaction, kCAAlignmentCenter,
        kCAFillModeBackwards, kCAMediaTimingFunctionLinear,
    };
    use parking_lot::Mutex;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::{
        GlideStep, MeterSlot, MeterSlotKind, OVERLAY_TICK_SECS, OverlayLayout, OverlayRect,
        PlayheadTarget, PreviewPlayhead, compute_playhead_target, samples_ahead,
    };

    const TIME_SLOTS: usize = 9; // MM:SS.mmm
    const BARS_SLOTS: usize = 10; // BBBB.BB.SS (centered up to 10 chars)

    #[derive(Debug, Default, Clone)]
    struct CachedLayerState {
        frame: Option<CGRect>,
        hidden: Option<bool>,
        color_tag: u8,
        glyph: u8,
    }

    struct DigitAtlas {
        scale: f64,
        advances: [f32; 12],
        render_w: [f32; 12],
        slot_h: f32,
        /// Glyphs 0..=9 (tabular digits), 10 (':'), 11 ('.')
        glyphs: [Option<CFRetained<CGImage>>; 12],
    }

    impl DigitAtlas {
        fn new(scale: f64, font_size: f64, weight: NSFontWeight, color_hex: u32) -> Self {
            const GLYPH_STRS: [&str; 12] =
                ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ":", "."];

            let font = NSFont::monospacedDigitSystemFontOfSize_weight(font_size, weight);
            let font_cf: &CFType = unsafe { &*(&*font as *const NSFont as *const CFType) };
            let r = ((color_hex >> 16) & 0xFF) as f64 / 255.0;
            let g = ((color_hex >> 8) & 0xFF) as f64 / 255.0;
            let b = (color_hex & 0xFF) as f64 / 255.0;
            let cg_color = CGColor::new_srgb(r, g, b, 1.0);

            let snap_up = |v: f64| (v * scale).ceil() / scale;
            let measure_str = |probe: &CATextLayer, text: &str| -> CGSize {
                let s = NSString::from_str(text);
                let obj: &AnyObject = s.as_ref();
                unsafe { probe.setString(Some(obj)) };
                probe.preferredFrameSize()
            };

            let probe = CATextLayer::layer();
            unsafe { probe.setFont(Some(font_cf)) };
            probe.setFontSize(font_size);
            probe.setContentsScale(scale);
            probe.setAlignmentMode(unsafe { kCAAlignmentCenter });

            let mut single_w = [0.0f64; 12];
            let mut raw_adv = [0.0f64; 12];
            let mut max_h = font_size * 1.15;
            for (idx, ch) in GLYPH_STRS.iter().enumerate() {
                let s1 = measure_str(&probe, ch);
                let s10 = measure_str(&probe, &ch.repeat(10));
                single_w[idx] = s1.width;
                raw_adv[idx] = ((s10.width - s1.width) / 9.0).max(0.0);
                if s1.height > max_h {
                    max_h = s1.height;
                }
            }

            let digit_adv = raw_adv[..10]
                .iter()
                .copied()
                .fold(0.0f64, f64::max)
                .max(font_size * 0.45) as f32;
            let colon_adv = raw_adv[10].max(2.0) as f32;
            let dot_adv = raw_adv[11].max(2.0) as f32;
            let mut advances = [digit_adv; 12];
            advances[10] = colon_adv;
            advances[11] = dot_adv;

            let max_digit_single_w = single_w[..10].iter().copied().fold(0.0f64, f64::max);
            let digit_render_w =
                snap_up(max_digit_single_w.max(digit_adv as f64) + 1.0) as f32;
            let mut render_w = [digit_render_w; 12];
            render_w[10] = snap_up(single_w[10].max(colon_adv as f64) + 1.0) as f32;
            render_w[11] = snap_up(single_w[11].max(dot_adv as f64) + 1.0) as f32;
            let slot_h = snap_up(max_h) as f32;

            let mut glyphs: [Option<CFRetained<CGImage>>; 12] = Default::default();
            for (idx, ch) in GLYPH_STRS.iter().enumerate() {
                glyphs[idx] = render_glyph_image(
                    ch,
                    font_cf,
                    font_size,
                    &cg_color,
                    scale,
                    render_w[idx] as f64,
                    slot_h as f64,
                );
            }

            Self {
                scale,
                advances,
                render_w,
                slot_h,
                glyphs,
            }
        }

        #[inline]
        fn get(&self, idx: u8) -> Option<&CGImage> {
            self.glyphs.get(idx as usize).and_then(|o| o.as_deref())
        }
    }

    struct DigitSlotLayer {
        layer: Retained<CALayer>,
        cache: CachedLayerState,
    }

    struct MeterPairLayers {
        bound_slot: Option<(TrackId, MeterSlotKind, OverlayRect)>,
        left: Retained<CALayer>,
        left_cache: CachedLayerState,
        right: Retained<CALayer>,
        right_cache: CachedLayerState,
    }

    struct PlayheadTracker {
        last_playing: bool,
        last_sample: u64,
        anchor_sample: u64,
        anchor_time: Instant,
    }

    impl PlayheadTracker {
        fn new() -> Self {
            Self {
                last_playing: false,
                last_sample: 0,
                anchor_sample: 0,
                anchor_time: Instant::now(),
            }
        }

        /// The engine's last report, and the sample playing at `now`.
        fn current_state(
            &mut self,
            transport: &SharedTransport,
            now: Instant,
        ) -> (TransportSnapshot, f64) {
            let snap = transport.snapshot();
            let sr = snap.sample_rate.max(1) as f64;
            let elapsed = now.duration_since(self.anchor_time).as_secs_f64();
            let mut ahead = samples_ahead(self.anchor_sample as f64 + elapsed * sr, &snap);
            let drifted = snap.sample_position != self.last_sample && ahead.abs() > sr * 0.05;
            if !snap.is_playing || !self.last_playing || drifted {
                self.anchor_sample = snap.sample_position;
                self.anchor_time = now;
                ahead = 0.0;
            }
            self.last_playing = snap.is_playing;
            self.last_sample = snap.sample_position;
            let effective_sample = if snap.is_playing {
                snap.position_after(ahead.clamp(0.0, sr * 0.06))
            } else {
                snap.sample_position as f64
            };
            (snap, effective_sample)
        }
    }

    struct PaletteColors {
        accent: CFRetained<CGColor>,
        green: CFRetained<CGColor>,
        amber: CFRetained<CGColor>,
        red: CFRetained<CGColor>,
        text: CFRetained<CGColor>,
    }

    impl PaletteColors {
        fn new() -> Self {
            Self {
                // StudioPalette::DARK tokens
                // accent: 0xE8A85A
                accent: CGColor::new_srgb(
                    0xE8 as f64 / 255.0,
                    0xA8 as f64 / 255.0,
                    0x5A as f64 / 255.0,
                    1.0,
                ),
                // meter_green: 0x52B788
                green: CGColor::new_srgb(
                    0x52 as f64 / 255.0,
                    0xB7 as f64 / 255.0,
                    0x88 as f64 / 255.0,
                    1.0,
                ),
                // meter_amber: 0xE8A85A
                amber: CGColor::new_srgb(
                    0xE8 as f64 / 255.0,
                    0xA8 as f64 / 255.0,
                    0x5A as f64 / 255.0,
                    1.0,
                ),
                // meter_red: 0xE05A5A
                red: CGColor::new_srgb(
                    0xE0 as f64 / 255.0,
                    0x5A as f64 / 255.0,
                    0x5A as f64 / 255.0,
                    1.0,
                ),
                // text_primary: 0xE2E5EA
                text: CGColor::new_srgb(
                    0xE2 as f64 / 255.0,
                    0xE5 as f64 / 255.0,
                    0xEA as f64 / 255.0,
                    1.0,
                ),
            }
        }

        #[inline]
        fn color_for_tag(&self, tag: u8) -> Option<&CGColor> {
            match tag {
                1 => Some(&self.green),
                2 => Some(&self.amber),
                3 => Some(&self.red),
                4 => Some(&self.accent),
                _ => None,
            }
        }
    }

    struct OverlayInner {
        self_weak: Weak<RefCell<OverlayInner>>,
        timer: Option<Retained<NSTimer>>,
        parent_layer: Retained<CALayer>,
        _window: Retained<NSWindow>,
        root: Retained<CALayer>,
        root_hidden: Option<bool>,
        root_frame: Option<CGRect>,
        /// Cutout and root size the present mask was made for.
        masked: (OverlayRect, CGSize),

        arr_clip: Retained<CALayer>,
        arr_clip_cache: CachedLayerState,
        arr_line: Retained<CALayer>,
        arr_line_cache: CachedLayerState,
        arr_cap: Retained<CALayer>,
        arr_cap_cache: CachedLayerState,

        detail_clip: Retained<CALayer>,
        detail_clip_cache: CachedLayerState,
        detail_line: Retained<CALayer>,
        detail_line_cache: CachedLayerState,

        time_container: Retained<CALayer>,
        time_container_cache: CachedLayerState,
        time_slots: Vec<DigitSlotLayer>,

        bars_container: Retained<CALayer>,
        bars_container_cache: CachedLayerState,
        bars_slots: Vec<DigitSlotLayer>,

        mixer_scroll_clip: Retained<CALayer>,
        mixer_scroll_clip_cache: CachedLayerState,
        scroll_meter_pool: Vec<MeterPairLayers>,

        mixer_pinned_clip: Retained<CALayer>,
        mixer_pinned_clip_cache: CachedLayerState,
        pinned_meter_pool: Vec<MeterPairLayers>,

        preview_clip: Retained<CALayer>,
        preview_clip_cache: CachedLayerState,
        preview_line: Retained<CALayer>,
        /// What `preview_line` was last animated for.
        preview_shown: (OverlayRect, Option<PreviewPlayhead>),

        linear: Retained<CAMediaTimingFunction>,
        time_atlas: DigitAtlas,
        bars_atlas: DigitAtlas,
        colors: PaletteColors,
        tracker: PlayheadTracker,
        was_playing: bool,
        last_arr_geom: (f32, f32, f32),
        last_detail_geom: (f32, f32, f32, f64),
        meter_cache: MeterSnapshot,
        meters_active: bool,
        monitoring_active: bool,
        wake_grace_until: Option<Instant>,
        pending_start_sample: Option<u64>,
        pending_stop_sample: Option<u64>,
        stop_at_sample: Option<u64>,
        initial_glide_active: bool,
        layout_dirty: bool,
        layout: OverlayLayout,

        transport: Arc<SharedTransport>,
        meters: Arc<Mutex<triple_buffer::Output<MeterSnapshot>>>,
        ticks: Arc<AtomicU64>,
        commits: Arc<AtomicU64>,
        ui_tick_tx: Option<async_channel::Sender<()>>,
        shutdown: Arc<AtomicBool>,
    }

    /// macOS Core Animation overlay hosting independent 8 Hz playheads, digital counters,
    /// and peak meter bars above `GPUIView`.
    pub struct LiveOverlay {
        inner: Option<Rc<RefCell<OverlayInner>>>,
        ticks: Arc<AtomicU64>,
        commits: Arc<AtomicU64>,
        shutdown: Arc<AtomicBool>,
    }

    impl LiveOverlay {
        pub fn disabled(
            ticks: Arc<AtomicU64>,
            commits: Arc<AtomicU64>,
        ) -> Self {
            Self {
                inner: None,
                ticks,
                commits,
                shutdown: Arc::new(AtomicBool::new(true)),
            }
        }

        pub fn attach<W: HasWindowHandle>(
            window: &W,
            transport: Arc<SharedTransport>,
            meters: Arc<Mutex<triple_buffer::Output<MeterSnapshot>>>,
            ticks: Arc<AtomicU64>,
            commits: Arc<AtomicU64>,
            ui_tick_tx: Option<async_channel::Sender<()>>,
        ) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let handle = window.window_handle().ok()?;
            let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
                return None;
            };
            let ns_view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
            if ns_view.layer().is_none() {
                ns_view.setWantsLayer(true);
            }
            let parent_layer = ns_view.layer()?;
            let ns_window = ns_view.window()?;
            let scale = ns_window.backingScaleFactor().max(1.0);

            let colors = PaletteColors::new();
            let linear =
                CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionLinear });
            let time_atlas =
                DigitAtlas::new(scale, 13.0, unsafe { NSFontWeightSemibold }, 0xE2E5EA);
            let bars_atlas =
                DigitAtlas::new(scale, 12.0, unsafe { NSFontWeightMedium }, 0xE8A85A);
            let geom_flipped = !parent_layer.isGeometryFlipped();

            let root = CALayer::new();
            root.setGeometryFlipped(geom_flipped);
            root.setZPosition(8.0);
            root.setMasksToBounds(false);
            root.setHidden(true);
            let p_bounds = parent_layer.bounds();
            root.setFrame(p_bounds);
            parent_layer.addSublayer(&root);

            // Child clip/digit containers inherit `root`'s coordinate space (`geometryFlipped = false`)
            // so coordinates stay top-left Y-down without double-flipping.
            let arr_clip = make_clip_layer(true);
            root.addSublayer(&arr_clip);
            let arr_line = make_solid_layer(Some(&colors.accent), true);
            arr_clip.addSublayer(&arr_line);
            let arr_cap = make_solid_layer(Some(&colors.accent), true);
            arr_clip.addSublayer(&arr_cap);

            let detail_clip = make_clip_layer(true);
            root.addSublayer(&detail_clip);
            let detail_line = make_solid_layer(Some(&colors.accent), true);
            detail_clip.addSublayer(&detail_line);

            let time_container = make_clip_layer(false);
            root.addSublayer(&time_container);
            let time_slots = make_digit_slots(&time_container, TIME_SLOTS, scale);

            let bars_container = make_clip_layer(false);
            root.addSublayer(&bars_container);
            let bars_slots = make_digit_slots(&bars_container, BARS_SLOTS, scale);

            let mixer_scroll_clip = make_clip_layer(true);
            root.addSublayer(&mixer_scroll_clip);
            let mixer_pinned_clip = make_clip_layer(true);
            root.addSublayer(&mixer_pinned_clip);

            // White: the waveform under it already has the accent colour.
            let preview_clip = make_clip_layer(true);
            root.addSublayer(&preview_clip);
            let preview_line = make_solid_layer(Some(&colors.text), false);
            preview_clip.addSublayer(&preview_line);

            let shutdown = Arc::new(AtomicBool::new(false));
            let inner = Rc::new_cyclic(|weak| {
                RefCell::new(OverlayInner {
                    self_weak: weak.clone(),
                    timer: None,
                    parent_layer,
                    _window: ns_window,
                    root,
                    root_hidden: Some(true),
                    root_frame: Some(p_bounds),
                    masked: (OverlayRect::default(), p_bounds.size),
                arr_clip,
                arr_clip_cache: CachedLayerState {
                    hidden: Some(true),
                    ..Default::default()
                },
                arr_line,
                arr_line_cache: CachedLayerState {
                    hidden: Some(true),
                    color_tag: 4,
                    ..Default::default()
                },
                arr_cap,
                arr_cap_cache: CachedLayerState {
                    hidden: Some(true),
                    color_tag: 4,
                    ..Default::default()
                },
                detail_clip,
                detail_clip_cache: CachedLayerState {
                    hidden: Some(true),
                    ..Default::default()
                },
                detail_line,
                detail_line_cache: CachedLayerState {
                    hidden: Some(true),
                    color_tag: 4,
                    ..Default::default()
                },
                time_container,
                time_container_cache: CachedLayerState {
                    hidden: Some(true),
                    ..Default::default()
                },
                time_slots,
                bars_container,
                bars_container_cache: CachedLayerState {
                    hidden: Some(true),
                    ..Default::default()
                },
                bars_slots,
                mixer_scroll_clip,
                mixer_scroll_clip_cache: CachedLayerState {
                    hidden: Some(true),
                    ..Default::default()
                },
                scroll_meter_pool: Vec::new(),
                mixer_pinned_clip,
                mixer_pinned_clip_cache: CachedLayerState {
                    hidden: Some(true),
                    ..Default::default()
                },
                pinned_meter_pool: Vec::new(),
                preview_clip,
                preview_clip_cache: CachedLayerState {
                    hidden: Some(true),
                    ..Default::default()
                },
                preview_line,
                preview_shown: (OverlayRect::default(), None),
                linear,
                time_atlas,
                bars_atlas,
                colors,
                tracker: PlayheadTracker::new(),
                was_playing: false,
                last_arr_geom: (0.0, 0.0, 0.0),
                last_detail_geom: (0.0, 0.0, 0.0, 0.0),
                meter_cache: MeterSnapshot::default(),
                meters_active: false,
                monitoring_active: false,
                wake_grace_until: None,
                pending_start_sample: None,
                pending_stop_sample: None,
                stop_at_sample: None,
                initial_glide_active: false,
                layout_dirty: true,
                layout: OverlayLayout::default(),
                transport,
                meters,
                ticks: Arc::clone(&ticks),
                commits: Arc::clone(&commits),
                    ui_tick_tx,
                    shutdown: Arc::clone(&shutdown),
                })
            });

            let _ = mtm;

            Some(Self {
                inner: Some(inner),
                ticks,
                commits,
                shutdown,
            })
        }

        #[inline]
        pub fn is_ready(&self) -> bool {
            self.inner.is_some() && !self.shutdown.load(Ordering::Acquire)
        }

        pub fn wake(&self) {
            let Some(ref inner) = self.inner else {
                return;
            };
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = inner.try_borrow_mut() {
                guard.wake_grace_until =
                    Some(Instant::now() + std::time::Duration::from_millis(500));
                guard.pending_start_sample = None;
                guard.pending_stop_sample = None;
                guard.stop_at_sample = None;
                guard.initial_glide_active = false;
                guard.layout_dirty = true;
                guard.tick(true);
            }
        }

        /// Wake the overlay for an explicit playback start/jump at `start_sample`:
        /// snaps the playhead immediately to `start_sample`, flushes that snap so
        /// Core Animation never animates from the previous position, then starts a
        /// 1x-velocity linear glide to `start_sample + OVERLAY_TICK_SECS` (clamped
        /// to `stop_at_sample` when playing a bounded selection). While `counting_in`, the
        /// playhead waits at `start_sample` instead.
        pub fn wake_at_sample(
            &self,
            start_sample: u64,
            stop_at_sample: Option<u64>,
            counting_in: bool,
        ) {
            let Some(ref inner) = self.inner else {
                return;
            };
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = inner.try_borrow_mut() {
                guard.wake_grace_until =
                    Some(Instant::now() + std::time::Duration::from_millis(500));
                guard.pending_start_sample = Some(start_sample);
                guard.pending_stop_sample = None;
                guard.stop_at_sample = stop_at_sample;
                guard.initial_glide_active = false;
                guard.stop_timer();
                guard.layout_dirty = true;
                guard.tick(true);
                // Flush the snapped transaction so Core Animation commits `start_sample`
                // before the subsequent glide transaction begins (no backward animation).
                CATransaction::flush();
                if !counting_in {
                    guard.start_initial_playhead_glide(start_sample);
                }
            }
        }

        /// Immediately freeze the playhead at `stop_sample`, cancelling any in-flight
        /// Core Animation glide so pausing never jumps forward or backward.
        pub fn wake_for_stop(&self, stop_sample: u64) {
            let Some(ref inner) = self.inner else {
                return;
            };
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = inner.try_borrow_mut() {
                guard.wake_grace_until =
                    Some(Instant::now() + std::time::Duration::from_millis(200));
                guard.pending_start_sample = None;
                guard.pending_stop_sample = Some(stop_sample);
                guard.stop_at_sample = None;
                guard.initial_glide_active = false;
                guard.layout_dirty = true;
                guard.tick(true);
            }
        }

        pub fn set_monitoring_active(&self, active: bool) {
            if let Some(ref inner) = self.inner {
                if let Ok(mut guard) = inner.try_borrow_mut() {
                    if guard.monitoring_active != active {
                        guard.monitoring_active = active;
                        guard.layout_dirty = true;
                        if active {
                            guard.tick(true);
                        }
                    }
                }
            }
        }

        pub fn sync_layout(&self, layout: &OverlayLayout) {
            let Some(ref inner) = self.inner else {
                return;
            };
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = inner.try_borrow_mut() {
                let p_bounds = guard.parent_layer.bounds();
                let root_resized = guard.root_frame != Some(p_bounds);
                if root_resized || guard.layout != *layout {
                    guard.layout.copy_from(layout);
                    guard.layout_dirty = true;
                    guard.tick_with_bounds(true, Some(p_bounds));
                }
            }
        }

        pub fn ticks(&self) -> u64 {
            self.ticks.load(Ordering::Relaxed)
        }

        pub fn commits(&self) -> u64 {
            self.commits.load(Ordering::Relaxed)
        }

        pub fn shutdown(&mut self) {
            self.shutdown.store(true, Ordering::Release);
            if let Some(inner) = self.inner.take() {
                if let Ok(mut guard) = inner.try_borrow_mut() {
                    guard.stop_timer();
                    CATransaction::begin();
                    CATransaction::setDisableActions(true);
                    guard.root.removeFromSuperlayer();
                    CATransaction::commit();
                }
            }
        }
    }

    impl Drop for LiveOverlay {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    impl OverlayInner {
        fn ensure_timer(&mut self) {
            if self.timer.is_some() || self.shutdown.load(Ordering::Acquire) {
                return;
            }
            let weak = self.self_weak.clone();
            let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                if let Some(inner) = weak.upgrade() {
                    if let Ok(mut guard) = inner.try_borrow_mut() {
                        guard.tick(false);
                    }
                }
            });
            let timer = unsafe {
                NSTimer::timerWithTimeInterval_repeats_block(OVERLAY_TICK_SECS, true, &block)
            };
            unsafe {
                let run_loop = NSRunLoop::mainRunLoop();
                run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
            }
            self.timer = Some(timer);
        }

        fn stop_timer(&mut self) {
            if let Some(timer) = self.timer.take() {
                timer.invalidate();
            }
        }

        fn tick(&mut self, from_layout: bool) {
            self.tick_with_bounds(from_layout, None);
        }

        /// Start a 1x-speed Core Animation glide from `start_sample` to
        /// `start_sample + OVERLAY_TICK_SECS` (clamped to `stop_at_sample`) in a fresh
        /// transaction right after snapping.
        fn start_initial_playhead_glide(&mut self, start_sample: u64) {
            if self.layout.occluded || self.shutdown.load(Ordering::Acquire) {
                return;
            }
            let snap = self.transport.snapshot();
            let sr = snap.sample_rate.max(1) as f64;
            let bpm = snap.bpm.max(1.0);
            let ph = compute_playhead_target(
                start_sample as f64,
                sr,
                bpm,
                OVERLAY_TICK_SECS,
                true,
                self.stop_at_sample,
                snap.loop_samples,
            );
            if ph.glide_duration_secs == 0.0 {
                return;
            }
            let scale = self.time_atlas.scale;
            let linear = &self.linear;
            let mut tx_open = false;

            let arr = self.layout.arr_clip;
            if !arr.is_empty() && self.layout.arr_px_per_beat > 0.0 {
                let path = self.layout.arrangement_path(&ph.steps);
                if shows(&path, arr.w) && self.arr_line_cache.hidden == Some(false) {
                    for (layer, cache, w, h) in [
                        (&self.arr_line, &mut self.arr_line_cache, 1.5, arr.h),
                        (&self.arr_cap, &mut self.arr_cap_cache, 8.0, 6.0),
                    ] {
                        move_playhead(
                            layer, cache, &path, w, h, scale, &ph, linear, &mut tx_open,
                        );
                    }
                }
            }

            let det = self.layout.detail_clip;
            if self.layout.detail_open && !det.is_empty() && self.layout.detail_px_per_beat > 0.0 {
                let path = self.layout.detail_path(&ph.steps);
                if shows(&path, det.w) && self.detail_line_cache.hidden == Some(false) {
                    move_playhead(
                        &self.detail_line,
                        &mut self.detail_line_cache,
                        &path,
                        1.5,
                        det.h,
                        scale,
                        &ph,
                        linear,
                        &mut tx_open,
                    );
                }
            }

            if tx_open {
                CATransaction::commit();
                self.commits.fetch_add(1, Ordering::Relaxed);
                self.initial_glide_active = true;
            }
        }

        fn tick_with_bounds(&mut self, from_layout: bool, new_root_bounds: Option<CGRect>) {
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            if !from_layout {
                self.initial_glide_active = false;
            }
            let now = Instant::now();
            let (snap, mut effective_sample) = self.tracker.current_state(&self.transport, now);
            let mut is_playing = snap.is_playing;
            let (counting_in, is_recording) = (snap.counting_in, snap.is_recording);
            let snap_sample = snap.sample_position;
            let sr = snap.sample_rate.max(1) as f64;
            let bpm = snap.bpm.max(1.0);
            let in_grace = self.wake_grace_until.is_some_and(|until| now < until);
            let mut force_stop_snap = false;
            let auto_stop_reached = !is_playing
                && self
                    .stop_at_sample
                    .is_some_and(|stop| snap_sample >= stop);
            if auto_stop_reached || (!is_playing && !counting_in && !in_grace) {
                self.stop_at_sample = None;
            }
            let use_pending = if let Some(stop_sample) = self.pending_stop_sample {
                if is_playing && in_grace {
                    is_playing = false;
                    effective_sample = stop_sample as f64;
                    force_stop_snap = true;
                    true
                } else {
                    self.pending_stop_sample = None;
                    false
                }
            } else if let Some(pending) = self.pending_start_sample {
                if from_layout || (!is_playing && in_grace && !auto_stop_reached) {
                    effective_sample = pending as f64;
                    true
                } else {
                    self.pending_start_sample = None;
                    false
                }
            } else {
                false
            };
            if (is_playing && self.pending_stop_sample.is_none())
                || is_recording
                || auto_stop_reached
                || !in_grace
            {
                self.wake_grace_until = None;
            }

            // Only advance stats/meters when active, monitoring, in wake grace, or a layout update arrived.
            let active_now = is_playing
                || counting_in
                || is_recording
                || self.meters_active
                || self.monitoring_active
                || in_grace;
            if !from_layout && !self.layout_dirty && !active_now {
                self.stop_timer();
                return;
            }

            if from_layout || active_now {
                if let Some(mut rx) = self.meters.try_lock() {
                    self.meter_cache.clone_from(rx.read());
                }
                self.meters_active = self.meter_cache.master_meter.left > 1e-4
                    || self.meter_cache.master_meter.right > 1e-4
                    || self
                        .meter_cache
                        .track_meters
                        .iter()
                        .any(|(_, m)| m.left > 1e-4 || m.right > 1e-4)
                    || self
                        .meter_cache
                        .return_meters
                        .iter()
                        .any(|(_, m)| m.left > 1e-4 || m.right > 1e-4);
            }

            let keep_timer = !self.layout.occluded
                && (is_playing
                    || counting_in
                    || is_recording
                    || self.meters_active
                    || self.monitoring_active
                    || in_grace);
            if keep_timer {
                self.ensure_timer();
            } else {
                self.stop_timer();
            }

            self.ticks.fetch_add(1, Ordering::Relaxed);

            let scale = self.time_atlas.scale;
            let linear = &self.linear;
            let mut tx_open = false;

            if let Some(bounds) = new_root_bounds {
                if self.root_frame != Some(bounds) {
                    begin_tx(&mut tx_open, linear);
                    CATransaction::setDisableActions(true);
                    self.root.setFrame(bounds);
                    CATransaction::setDisableActions(false);
                    self.root_frame = Some(bounds);
                }
            }

            if self.layout.occluded {
                if self.root_hidden != Some(true) {
                    begin_tx(&mut tx_open, linear);
                    CATransaction::setDisableActions(true);
                    self.root.setHidden(true);
                    CATransaction::setDisableActions(false);
                    self.root_hidden = Some(true);
                }
                if tx_open {
                    CATransaction::commit();
                    self.commits.fetch_add(1, Ordering::Relaxed);
                }
                self.was_playing = is_playing;
                self.layout_dirty = false;
                return;
            }

            if self.root_hidden != Some(false) {
                begin_tx(&mut tx_open, linear);
                CATransaction::setDisableActions(true);
                self.root.setHidden(false);
                CATransaction::setDisableActions(false);
                self.root_hidden = Some(false);
            }

            let masked = (self.layout.cutout, self.root.bounds().size);
            if self.masked != masked {
                let (cutout, size) = masked;
                let mask = (!cutout.is_empty())
                    .then(|| make_cutout_mask(cutout, size, &self.colors.accent));
                begin_tx(&mut tx_open, linear);
                CATransaction::setDisableActions(true);
                unsafe { self.root.setMask(mask.as_deref()) };
                CATransaction::setDisableActions(false);
                self.masked = masked;
            }

            let stop_just_happened =
                (self.was_playing && !is_playing) || force_stop_snap || auto_stop_reached;
            // Lead the Core Animation glide target by one tick duration during steady playback
            // so the visual presentation layer tracks the live audio clock with 0ms lag,
            // stopping at `stop_at_sample` and going round the loop.
            let ph = compute_playhead_target(
                effective_sample,
                sr,
                bpm,
                OVERLAY_TICK_SECS,
                is_playing && !use_pending,
                self.stop_at_sample,
                snap.loop_samples,
            );
            let beat = ph.current_beat;
            let secs = ph.current_secs;
            // Whether an unrelated layout sync should leave the glide under way alone.
            let gliding = from_layout && (self.initial_glide_active || is_playing) && !use_pending;
            let cancel_glide = stop_just_happened || ph.clamped_to_stop;

            // 1. Arrangement Playhead
            let arr = self.layout.arr_clip;
            let arr_geom = (self.layout.arr_px_per_beat, self.layout.arr_scroll_x, arr.h);
            let arr_geom_changed = arr_geom != self.last_arr_geom;
            if arr.is_empty() || self.layout.arr_px_per_beat <= 0.0 {
                set_hidden_cached(
                    &self.arr_clip,
                    &mut self.arr_clip_cache,
                    true,
                    linear,
                    &mut tx_open,
                );
            } else {
                set_hidden_cached(
                    &self.arr_clip,
                    &mut self.arr_clip_cache,
                    false,
                    linear,
                    &mut tx_open,
                );
                let clip_rect = snap_rect(arr.x, arr.y, arr.w, arr.h, scale);
                set_frame_cached(
                    &self.arr_clip,
                    &mut self.arr_clip_cache,
                    clip_rect,
                    linear,
                    &mut tx_open,
                );

                let path = self.layout.arrangement_path(&ph.steps);
                if !shows(&path, arr.w) {
                    set_hidden_cached(
                        &self.arr_line,
                        &mut self.arr_line_cache,
                        true,
                        linear,
                        &mut tx_open,
                    );
                    set_hidden_cached(
                        &self.arr_cap,
                        &mut self.arr_cap_cache,
                        true,
                        linear,
                        &mut tx_open,
                    );
                } else {
                    let was_hidden = self.arr_line_cache.hidden != Some(false);
                    set_hidden_cached(
                        &self.arr_line,
                        &mut self.arr_line_cache,
                        false,
                        linear,
                        &mut tx_open,
                    );
                    set_hidden_cached(
                        &self.arr_cap,
                        &mut self.arr_cap_cache,
                        false,
                        linear,
                        &mut tx_open,
                    );
                    let restart = arr_geom_changed || was_hidden;
                    if !gliding || restart {
                        for (layer, cache, w, h) in [
                            (&self.arr_line, &mut self.arr_line_cache, 1.5, arr.h),
                            (&self.arr_cap, &mut self.arr_cap_cache, 8.0, 6.0),
                        ] {
                            if ph.glide_duration_secs > 0.0 {
                                move_playhead(
                                    layer, cache, &path, w, h, scale, &ph, linear, &mut tx_open,
                                );
                            } else {
                                place_playhead(
                                    layer, cache, &path, w, h, scale, cancel_glide, linear,
                                    &mut tx_open,
                                );
                            }
                        }
                    }
                }
            }
            self.last_arr_geom = arr_geom;

            // 2. Clip Detail Playhead (piano roll or audio clip detail)
            let det = self.layout.detail_clip;
            let detail_geom = (
                self.layout.detail_px_per_beat,
                self.layout.detail_scroll_x,
                det.h,
                self.layout.detail_clip_start_beat,
            );
            let detail_geom_changed = detail_geom != self.last_detail_geom;
            if !self.layout.detail_open || det.is_empty() || self.layout.detail_px_per_beat <= 0.0 {
                set_hidden_cached(
                    &self.detail_clip,
                    &mut self.detail_clip_cache,
                    true,
                    linear,
                    &mut tx_open,
                );
            } else {
                let path = self.layout.detail_path(&ph.steps);
                if shows(&path, det.w) {
                    let was_hidden = self.detail_clip_cache.hidden != Some(false)
                        || self.detail_line_cache.hidden != Some(false);
                    set_hidden_cached(
                        &self.detail_clip,
                        &mut self.detail_clip_cache,
                        false,
                        linear,
                        &mut tx_open,
                    );
                    let det_rect = snap_rect(det.x, det.y, det.w, det.h, scale);
                    set_frame_cached(
                        &self.detail_clip,
                        &mut self.detail_clip_cache,
                        det_rect,
                        linear,
                        &mut tx_open,
                    );
                    set_hidden_cached(
                        &self.detail_line,
                        &mut self.detail_line_cache,
                        false,
                        linear,
                        &mut tx_open,
                    );
                    let restart = detail_geom_changed || was_hidden;
                    if gliding && !restart {
                        // Keep the in-flight glide uninterrupted.
                    } else if ph.glide_duration_secs > 0.0 {
                        move_playhead(
                            &self.detail_line,
                            &mut self.detail_line_cache,
                            &path,
                            1.5,
                            det.h,
                            scale,
                            &ph,
                            linear,
                            &mut tx_open,
                        );
                    } else {
                        place_playhead(
                            &self.detail_line,
                            &mut self.detail_line_cache,
                            &path,
                            1.5,
                            det.h,
                            scale,
                            cancel_glide,
                            linear,
                            &mut tx_open,
                        );
                    }
                } else {
                    set_hidden_cached(
                        &self.detail_clip,
                        &mut self.detail_clip_cache,
                        true,
                        linear,
                        &mut tx_open,
                    );
                }
            }
            self.last_detail_geom = detail_geom;

            // 3. Transport Digital Readouts (MM:SS.mmm and Bar.Beat.16th via system-font CGImage atlas)
            if self.layout.time_rect.is_empty() {
                set_hidden_cached(
                    &self.time_container,
                    &mut self.time_container_cache,
                    true,
                    linear,
                    &mut tx_open,
                );
            } else {
                let mut codes = [12u8; TIME_SLOTS];
                format_time_codes(secs, &mut codes);
                update_digit_readout(
                    &self.time_container,
                    &mut self.time_container_cache,
                    &mut self.time_slots,
                    self.layout.time_rect,
                    &codes,
                    &self.time_atlas,
                    scale,
                    linear,
                    &mut tx_open,
                );
            }

            if self.layout.bars_rect.is_empty() {
                set_hidden_cached(
                    &self.bars_container,
                    &mut self.bars_container_cache,
                    true,
                    linear,
                    &mut tx_open,
                );
            } else {
                let mut codes = [12u8; BARS_SLOTS];
                let used = format_bars_codes(beat, self.layout.beats_per_bar.max(1), &mut codes);
                update_digit_readout(
                    &self.bars_container,
                    &mut self.bars_container_cache,
                    &mut self.bars_slots,
                    self.layout.bars_rect,
                    &codes[..used],
                    &self.bars_atlas,
                    scale,
                    linear,
                    &mut tx_open,
                );
            }

            // 4. Mixer Meter Bars (scroll + pinned pools)
            let scroll_count = self
                .layout
                .meter_slots
                .iter()
                .filter(|s| s.clipped_to_scroll)
                .count();
            let pinned_count = self.layout.meter_slots.len() - scroll_count;

            if self.layout.mixer_scroll_clip.is_empty() || scroll_count == 0 {
                set_hidden_cached(
                    &self.mixer_scroll_clip,
                    &mut self.mixer_scroll_clip_cache,
                    true,
                    linear,
                    &mut tx_open,
                );
                for pair in &mut self.scroll_meter_pool {
                    pair.bound_slot = None;
                }
            } else {
                set_hidden_cached(
                    &self.mixer_scroll_clip,
                    &mut self.mixer_scroll_clip_cache,
                    false,
                    linear,
                    &mut tx_open,
                );
                let r = snap_rect(
                    self.layout.mixer_scroll_clip.x,
                    self.layout.mixer_scroll_clip.y,
                    self.layout.mixer_scroll_clip.w,
                    self.layout.mixer_scroll_clip.h,
                    scale,
                );
                set_frame_cached(
                    &self.mixer_scroll_clip,
                    &mut self.mixer_scroll_clip_cache,
                    r,
                    linear,
                    &mut tx_open,
                );
                sync_meter_pool(
                    &self.mixer_scroll_clip,
                    &mut self.scroll_meter_pool,
                    self.layout
                        .meter_slots
                        .iter()
                        .filter(|s| s.clipped_to_scroll),
                    self.layout.mixer_scroll_clip,
                    &self.meter_cache,
                    &self.colors,
                    scale,
                    from_layout,
                    linear,
                    &mut tx_open,
                );
            }

            if self.layout.mixer_pinned_clip.is_empty() || pinned_count == 0 {
                set_hidden_cached(
                    &self.mixer_pinned_clip,
                    &mut self.mixer_pinned_clip_cache,
                    true,
                    linear,
                    &mut tx_open,
                );
                for pair in &mut self.pinned_meter_pool {
                    pair.bound_slot = None;
                }
            } else {
                set_hidden_cached(
                    &self.mixer_pinned_clip,
                    &mut self.mixer_pinned_clip_cache,
                    false,
                    linear,
                    &mut tx_open,
                );
                let r = snap_rect(
                    self.layout.mixer_pinned_clip.x,
                    self.layout.mixer_pinned_clip.y,
                    self.layout.mixer_pinned_clip.w,
                    self.layout.mixer_pinned_clip.h,
                    scale,
                );
                set_frame_cached(
                    &self.mixer_pinned_clip,
                    &mut self.mixer_pinned_clip_cache,
                    r,
                    linear,
                    &mut tx_open,
                );
                sync_meter_pool(
                    &self.mixer_pinned_clip,
                    &mut self.pinned_meter_pool,
                    self.layout
                        .meter_slots
                        .iter()
                        .filter(|s| !s.clipped_to_scroll),
                    self.layout.mixer_pinned_clip,
                    &self.meter_cache,
                    &self.colors,
                    scale,
                    from_layout,
                    linear,
                    &mut tx_open,
                );
            }

            // 5. Sample preview playhead: one animation to the end of the sample, so that a
            // preview needs no ticks while it plays.
            let preview = (self.layout.preview_clip, self.layout.preview);
            if self.preview_shown != preview {
                self.preview_shown = preview;
                let (clip, playhead) = preview;
                let playhead = playhead.filter(|_| !clip.is_empty());
                set_hidden_cached(
                    &self.preview_clip,
                    &mut self.preview_clip_cache,
                    playhead.is_none(),
                    linear,
                    &mut tx_open,
                );
                if let Some(playhead) = playhead {
                    let frame = snap_rect(clip.x, clip.y, clip.w, clip.h, scale);
                    set_frame_cached(
                        &self.preview_clip,
                        &mut self.preview_clip_cache,
                        frame,
                        linear,
                        &mut tx_open,
                    );
                    let line_at = |x: f32| snap_rect(x - 0.75, 0.0, 1.5, clip.h, scale);
                    begin_tx(&mut tx_open, linear);
                    CATransaction::setDisableActions(true);
                    animate_frame(
                        &self.preview_line,
                        line_at(playhead.position(now) * clip.w),
                        line_at(clip.w),
                        playhead.remaining(now).as_secs_f64(),
                        linear,
                    );
                    CATransaction::setDisableActions(false);
                }
            }

            if tx_open {
                CATransaction::commit();
                self.commits.fetch_add(1, Ordering::Relaxed);
            }
            self.was_playing = is_playing;
            self.layout_dirty = false;

            if !from_layout
                && ((self.layout.needs_ui_tick && (is_playing || is_recording))
                    || stop_just_happened)
            {
                if let Some(ref tx) = self.ui_tick_tx {
                    let _ = tx.try_send(());
                }
            }
        }
    }

    fn install_glides(layer: &CALayer, paths: &[&str], linear: &CAMediaTimingFunction) {
        let animations: Vec<Retained<CABasicAnimation>> = paths
            .iter()
            .map(|path| {
                let anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(path)));
                anim.setDuration(OVERLAY_TICK_SECS);
                anim.setTimingFunction(Some(linear));
                anim
            })
            .collect();
        let keys: Vec<Retained<NSString>> = paths.iter().map(|p| NSString::from_str(p)).collect();
        let key_refs: Vec<&NSString> = keys.iter().map(|k| k.as_ref()).collect();
        let action_refs: Vec<&ProtocolObject<dyn CAAction>> = animations
            .iter()
            .map(|a| ProtocolObject::from_ref(&**a))
            .collect();
        let actions = NSDictionary::from_slices::<NSString>(&key_refs, &action_refs);
        layer.setActions(Some(&actions));
    }

    #[inline]
    fn begin_tx(tx_open: &mut bool, linear: &CAMediaTimingFunction) {
        if !*tx_open {
            CATransaction::begin();
            CATransaction::setDisableActions(false);
            CATransaction::setAnimationDuration(OVERLAY_TICK_SECS);
            CATransaction::setAnimationTimingFunction(Some(linear));
            *tx_open = true;
        }
    }

    #[inline]
    fn snap_val(v: f32, scale: f64) -> f64 {
        ((v as f64) * scale).round() / scale
    }

    #[inline]
    fn snap_rect(x: f32, y: f32, w: f32, h: f32, scale: f64) -> CGRect {
        let sx = snap_val(x, scale);
        let sy = snap_val(y, scale);
        let sw = snap_val(w.max(0.0), scale);
        let sh = snap_val(h.max(0.0), scale);
        CGRect::new(CGPoint::new(sx, sy), CGSize::new(sw, sh))
    }

    #[inline]
    fn set_hidden_cached(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        hidden: bool,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        if cache.hidden != Some(hidden) {
            begin_tx(tx_open, linear);
            CATransaction::setDisableActions(true);
            layer.setHidden(hidden);
            CATransaction::setDisableActions(false);
            cache.hidden = Some(hidden);
        }
    }

    #[inline]
    fn set_frame_cached(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        frame: CGRect,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        if cache.frame != Some(frame) {
            begin_tx(tx_open, linear);
            CATransaction::setDisableActions(true);
            layer.setFrame(frame);
            CATransaction::setDisableActions(false);
            cache.frame = Some(frame);
        }
    }

    #[inline]
    fn set_frame_snapped(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        frame: CGRect,
        remove_keys: &[&NSString],
        force_cancel: bool,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        let changed = cache.frame != Some(frame);
        if !changed && !force_cancel {
            return;
        }
        begin_tx(tx_open, linear);
        CATransaction::setDisableActions(true);
        for key in remove_keys {
            layer.removeAnimationForKey(key);
        }
        if changed {
            layer.setFrame(frame);
            cache.frame = Some(frame);
        }
        CATransaction::setDisableActions(false);
    }

    #[inline]
    fn rect_center(frame: CGRect) -> CGPoint {
        CGPoint::new(
            frame.origin.x + frame.size.width * 0.5,
            frame.origin.y + frame.size.height * 0.5,
        )
    }

    #[inline]
    fn set_frame_glided(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        frame: CGRect,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        if cache.frame != Some(frame) {
            begin_tx(tx_open, linear);
            CATransaction::setDisableActions(false);
            layer.setFrame(frame);
            cache.frame = Some(frame);
        }
    }

    /// Whether a playhead on `path` comes into a view `w` wide.
    fn shows(path: &[GlideStep], w: f32) -> bool {
        path.iter()
            .any(|s| s.from.max(s.to) >= -4.0 && s.from.min(s.to) <= w as f64 + 4.0)
    }

    /// Put a playhead layer, `w` wide and centred on the playhead, at the end of `path`.
    #[allow(clippy::too_many_arguments)]
    fn place_playhead(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        path: &[GlideStep],
        w: f32,
        h: f32,
        scale: f64,
        force_cancel: bool,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        let Some(last) = path.last() else {
            return;
        };
        let frame = snap_rect(last.to as f32 - w * 0.5, 0.0, w, h, scale);
        let keys = [ns_string!("position")];
        set_frame_snapped(layer, cache, frame, &keys, force_cancel, linear, tx_open);
    }

    /// Move a playhead layer, `w` wide and centred on the playhead, along `path`, in
    /// place of any glide under way.
    #[allow(clippy::too_many_arguments)]
    fn move_playhead(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        path: &[GlideStep],
        w: f32,
        h: f32,
        scale: f64,
        ph: &PlayheadTarget,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        let Some(last) = path.last() else {
            return;
        };
        let left = |x: f64| x - w as f64 * 0.5;
        let frame = if ph.clamped_to_stop {
            snap_rect(left(last.to) as f32, 0.0, w, h, scale)
        } else {
            CGRect::new(
                CGPoint::new(left(last.to), 0.0),
                CGSize::new(w as f64, snap_val(h, scale)),
            )
        };
        begin_tx(tx_open, linear);
        CATransaction::setDisableActions(true);
        animate_along(layer, frame, path, linear);
        CATransaction::setDisableActions(false);
        cache.frame = Some(frame);
    }

    /// Move `layer` along `path`, which gives the x of its centre, to end up at `to`, in place of
    /// any move under way. Call with implicit actions disabled.
    fn animate_along(
        layer: &CALayer,
        to: CGRect,
        path: &[GlideStep],
        linear: &CAMediaTimingFunction,
    ) {
        let pos_key = ns_string!("position");
        layer.removeAnimationForKey(pos_key);
        layer.setFrame(to);
        let total: f64 = path.iter().map(|s| s.secs).sum();
        if total <= 0.0 {
            return;
        }
        let y = rect_center(to).y;
        let mut values = Vec::with_capacity(path.len() * 2);
        let mut times = Vec::with_capacity(path.len() * 2);
        let mut elapsed = 0.0;
        let point = |x: f64| unsafe { NSValue::valueWithPoint(CGPoint::new(x, y)) };
        // Two values at the same time make a jump.
        for step in path {
            values.push(point(step.from));
            times.push(NSNumber::new_f64(elapsed / total));
            elapsed += step.secs;
            values.push(point(step.to));
            times.push(NSNumber::new_f64((elapsed / total).min(1.0)));
        }
        let anim = CAKeyframeAnimation::animationWithKeyPath(Some(pos_key));
        let values = NSArray::from_retained_slice(&values);
        // SAFETY: `position` takes points.
        unsafe { anim.setValues(Some(values.cast_unchecked())) };
        anim.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
        anim.setDuration(total);
        anim.setTimingFunction(Some(linear));
        // Never show the end of the path before the glide has begun.
        anim.setFillMode(unsafe { kCAFillModeBackwards });
        layer.addAnimation_forKey(&anim, Some(pos_key));
    }

    /// Move `layer` to `to`, starting at `from` and taking `secs`, in place of any move under
    /// way. Call with implicit actions disabled.
    fn animate_frame(
        layer: &CALayer,
        from: CGRect,
        to: CGRect,
        secs: f64,
        linear: &CAMediaTimingFunction,
    ) {
        let pos_key = ns_string!("position");
        layer.removeAnimationForKey(pos_key);
        layer.setFrame(to);
        let anim = CABasicAnimation::animationWithKeyPath(Some(pos_key));
        let from_val = unsafe { NSValue::valueWithPoint(rect_center(from)) };
        let to_val = unsafe { NSValue::valueWithPoint(rect_center(to)) };
        unsafe {
            anim.setFromValue(Some(from_val.as_ref()));
            anim.setToValue(Some(to_val.as_ref()));
        }
        anim.setDuration(secs);
        anim.setTimingFunction(Some(linear));
        layer.addAnimation_forKey(&anim, Some(pos_key));
    }

    fn set_color_cached(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        tag: u8,
        colors: &PaletteColors,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        if cache.color_tag != tag {
            if let Some(col) = colors.color_for_tag(tag) {
                begin_tx(tx_open, linear);
                CATransaction::setDisableActions(true);
                layer.setBackgroundColor(Some(col));
                CATransaction::setDisableActions(false);
                cache.color_tag = tag;
            }
        }
    }

    fn make_clip_layer(masks_to_bounds: bool) -> Retained<CALayer> {
        let layer = CALayer::new();
        layer.setMasksToBounds(masks_to_bounds);
        layer.setHidden(true);
        layer
    }

    fn make_solid_layer(color: Option<&CGColor>, hidden: bool) -> Retained<CALayer> {
        let layer = CALayer::new();
        layer.setBackgroundColor(color);
        layer.setHidden(hidden);
        layer
    }

    /// Mask showing everything in `size` but `cutout`: four opaque layers around it.
    fn make_cutout_mask(cutout: OverlayRect, size: CGSize, opaque: &CGColor) -> Retained<CALayer> {
        let (x, y) = (cutout.x as f64, cutout.y as f64);
        let (right, bottom) = (x + cutout.w as f64, y + cutout.h as f64);
        let mask = CALayer::new();
        mask.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), size));
        for (left, top, w, h) in [
            (0.0, 0.0, size.width, y),
            (0.0, bottom, size.width, size.height - bottom),
            (0.0, y, x, bottom - y),
            (right, y, size.width - right, bottom - y),
        ] {
            let side = make_solid_layer(Some(opaque), false);
            side.setFrame(CGRect::new(
                CGPoint::new(left, top),
                CGSize::new(w.max(0.0), h.max(0.0)),
            ));
            mask.addSublayer(&side);
        }
        mask
    }

    fn make_digit_slots(parent: &CALayer, count: usize, scale: f64) -> Vec<DigitSlotLayer> {
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let layer = CALayer::new();
            layer.setContentsScale(scale);
            layer.setHidden(true);
            parent.addSublayer(&layer);
            out.push(DigitSlotLayer {
                layer,
                cache: CachedLayerState {
                    hidden: Some(true),
                    glyph: 255,
                    ..Default::default()
                },
            });
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn update_digit_readout(
        container: &CALayer,
        container_cache: &mut CachedLayerState,
        slots: &mut [DigitSlotLayer],
        rect: OverlayRect,
        codes: &[u8],
        atlas: &DigitAtlas,
        scale: f64,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        set_hidden_cached(container, container_cache, false, linear, tx_open);
        let c_rect = snap_rect(rect.x, rect.y, rect.w, rect.h, scale);
        set_frame_cached(container, container_cache, c_rect, linear, tx_open);

        let slot_h = atlas.slot_h.min(rect.h);
        let top_y = ((rect.h - slot_h) * 0.5).max(0.0);
        let total_w: f32 = codes
            .iter()
            .copied()
            .filter(|&c| c < 12)
            .map(|c| atlas.advances[c as usize])
            .sum();
        let start_x = ((rect.w - total_w) * 0.5).max(0.0);
        let mut cur_x = start_x;

        for (i, slot) in slots.iter_mut().enumerate() {
            let Some(&code) = codes.get(i) else {
                set_hidden_cached(&slot.layer, &mut slot.cache, true, linear, tx_open);
                continue;
            };
            if code >= 12 {
                set_hidden_cached(&slot.layer, &mut slot.cache, true, linear, tx_open);
                continue;
            }
            let adv = atlas.advances[code as usize];
            let rw = atlas.render_w[code as usize];
            let slot_x = cur_x - (rw - adv) * 0.5;
            set_hidden_cached(&slot.layer, &mut slot.cache, false, linear, tx_open);
            let f = snap_rect(slot_x, top_y, rw, slot_h, scale);
            cur_x += adv;
            set_frame_cached(&slot.layer, &mut slot.cache, f, linear, tx_open);
            if slot.cache.glyph != code {
                begin_tx(tx_open, linear);
                CATransaction::setDisableActions(true);
                if let Some(img) = atlas.get(code) {
                    let obj: &objc2::runtime::AnyObject =
                        unsafe { &*(img as *const CGImage as *const _) };
                    unsafe { slot.layer.setContents(Some(obj)) };
                } else {
                    unsafe { slot.layer.setContents(None) };
                }
                CATransaction::setDisableActions(false);
                slot.cache.glyph = code;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_meter_pool<'a>(
        clip_layer: &CALayer,
        pool: &mut Vec<MeterPairLayers>,
        slots: impl Iterator<Item = &'a MeterSlot>,
        clip_rect: OverlayRect,
        meter_snapshot: &MeterSnapshot,
        colors: &PaletteColors,
        scale: f64,
        from_layout: bool,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        let mut idx = 0usize;
        for slot in slots {
            if idx >= pool.len() {
                let left = make_solid_layer(Some(&colors.green), true);
                let right = make_solid_layer(Some(&colors.green), true);
                install_glides(&left, &["position", "bounds"], linear);
                install_glides(&right, &["position", "bounds"], linear);
                clip_layer.addSublayer(&left);
                clip_layer.addSublayer(&right);
                pool.push(MeterPairLayers {
                    bound_slot: None,
                    left,
                    left_cache: CachedLayerState {
                        hidden: Some(true),
                        color_tag: 1,
                        ..Default::default()
                    },
                    right,
                    right_cache: CachedLayerState {
                        hidden: Some(true),
                        color_tag: 1,
                        ..Default::default()
                    },
                });
            }

            let pair = &mut pool[idx];
            idx += 1;

            let lx = slot.bounds.x - clip_rect.x;
            let ly = slot.bounds.y - clip_rect.y;
            let sw = slot.bounds.w;
            let sh = slot.bounds.h;
            let local_rect = OverlayRect {
                x: lx,
                y: ly,
                w: sw,
                h: sh,
            };
            let key = (slot.id, slot.kind, local_rect);
            let slot_changed = pair.bound_slot != Some(key);
            if from_layout && !slot_changed && pair.left_cache.frame.is_some() {
                continue;
            }
            pair.bound_slot = Some(key);

            let level = lookup_meter(meter_snapshot, slot.kind, slot.id);
            let gap = 1.5f32;
            let bar_w = ((sw - gap) * 0.5).max(1.0);

            update_single_meter_bar(
                &pair.left,
                &mut pair.left_cache,
                lx,
                ly,
                bar_w,
                sh,
                level.left,
                colors,
                scale,
                slot_changed,
                linear,
                tx_open,
            );
            update_single_meter_bar(
                &pair.right,
                &mut pair.right_cache,
                lx + sw - bar_w,
                ly,
                bar_w,
                sh,
                level.right,
                colors,
                scale,
                slot_changed,
                linear,
                tx_open,
            );
        }

        for unused in &mut pool[idx..] {
            unused.bound_slot = None;
            set_hidden_cached(&unused.left, &mut unused.left_cache, true, linear, tx_open);
            set_hidden_cached(
                &unused.right,
                &mut unused.right_cache,
                true,
                linear,
                tx_open,
            );
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn update_single_meter_bar(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        x: f32,
        y: f32,
        w: f32,
        total_h: f32,
        level: f32,
        colors: &PaletteColors,
        scale: f64,
        snap: bool,
        linear: &CAMediaTimingFunction,
        tx_open: &mut bool,
    ) {
        let clamped = level.clamp(0.0, 1.0);
        let fill_h = clamped * total_h;
        if fill_h < (1.0 / scale as f32) || total_h <= 0.0 {
            if !snap
                && cache.hidden == Some(false)
                && total_h > 0.0
                && cache.frame.is_some_and(|f| f.size.height > 0.0)
            {
                let zero_r = snap_rect(x, y + total_h, w, 0.0, scale);
                set_frame_glided(layer, cache, zero_r, linear, tx_open);
            } else {
                set_hidden_cached(layer, cache, true, linear, tx_open);
            }
            return;
        }
        let was_hidden = cache.hidden != Some(false);
        set_hidden_cached(layer, cache, false, linear, tx_open);
        let tag = if clamped > 0.95 {
            3u8
        } else if clamped > 0.72 {
            2u8
        } else {
            1u8
        };
        set_color_cached(layer, cache, tag, colors, linear, tx_open);
        let r = snap_rect(x, y + (total_h - fill_h), w, fill_h, scale);
        if snap || was_hidden {
            let keys: [&NSString; 2] = [ns_string!("position"), ns_string!("bounds")];
            set_frame_snapped(layer, cache, r, &keys, false, linear, tx_open);
        } else {
            set_frame_glided(layer, cache, r, linear, tx_open);
        }
    }

    #[inline]
    fn lookup_meter(snap: &MeterSnapshot, kind: MeterSlotKind, id: TrackId) -> MeterLevel {
        match kind {
            MeterSlotKind::Master => snap.master_meter,
            MeterSlotKind::Track => snap
                .track_meters
                .iter()
                .find(|(tid, _)| *tid == id)
                .map(|(_, m)| *m)
                .unwrap_or_default(),
            MeterSlotKind::Return => snap
                .return_meters
                .iter()
                .find(|(tid, _)| *tid == id)
                .map(|(_, m)| *m)
                .unwrap_or_default(),
        }
    }

    /// Encode `secs` into 9 digit/separator codes (`MM:SS.mmm`).
    fn format_time_codes(secs: f64, out: &mut [u8; TIME_SLOTS]) {
        let total_ms = (secs.max(0.0) * 1000.0).floor() as u64;
        let ms = total_ms % 1000;
        let total_s = total_ms / 1000;
        let s = total_s % 60;
        let m = (total_s / 60).min(99);
        out[0] = (m / 10) as u8;
        out[1] = (m % 10) as u8;
        out[2] = 10; // ':'
        out[3] = (s / 10) as u8;
        out[4] = (s % 10) as u8;
        out[5] = 11; // '.'
        out[6] = ((ms / 100) % 10) as u8;
        out[7] = ((ms / 10) % 10) as u8;
        out[8] = (ms % 10) as u8;
    }

    /// Encode `beat` into `Bar.Beat.16th` codes returning used prefix length.
    fn format_bars_codes(beat: f64, beats_per_bar: u32, out: &mut [u8; BARS_SLOTS]) -> usize {
        let bpb = beats_per_bar.max(1) as u64;
        let total_sixteenths = (beat.max(0.0) * 4.0).floor() as u64;
        let sixteenths_per_bar = bpb * 4;
        let bar = total_sixteenths / sixteenths_per_bar + 1;
        let rem = total_sixteenths % sixteenths_per_bar;
        let beat_in_bar = rem / 4 + 1;
        let sixteenth = rem % 4 + 1;

        let mut len = 0usize;
        let mut bar_digits = [0u8; 5];
        let mut d_count = 0usize;
        let mut b = bar;
        loop {
            if d_count < bar_digits.len() {
                bar_digits[d_count] = (b % 10) as u8;
                d_count += 1;
            }
            b /= 10;
            if b == 0 {
                break;
            }
        }
        for i in (0..d_count).rev() {
            if len < out.len() {
                out[len] = bar_digits[i];
                len += 1;
            }
        }
        if len < out.len() {
            out[len] = 11; // '.'
            len += 1;
        }
        if beat_in_bar >= 10 && len < out.len() {
            out[len] = (beat_in_bar / 10) as u8;
            len += 1;
        }
        if len < out.len() {
            out[len] = (beat_in_bar % 10) as u8;
            len += 1;
        }
        if len < out.len() {
            out[len] = 11; // '.'
            len += 1;
        }
        if len < out.len() {
            out[len] = sixteenth as u8;
            len += 1;
        }
        len
    }

    /// Pre-rasterize a single system-font glyph (`NSFont::monospacedDigitSystemFontOfSize_weight`)
    /// via `CATextLayer` into a Retina `CGImage` bitmap.
    fn render_glyph_image(
        ch: &str,
        font: &CFType,
        font_size: f64,
        color: &CGColor,
        scale: f64,
        slot_w: f64,
        slot_h: f64,
    ) -> Option<CFRetained<CGImage>> {
        let text = CATextLayer::layer();
        unsafe { text.setFont(Some(font)) };
        text.setFontSize(font_size);
        text.setAlignmentMode(unsafe { kCAAlignmentCenter });
        text.setForegroundColor(Some(color));
        text.setContentsScale(scale);
        text.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(slot_w, slot_h)));
        let s = NSString::from_str(ch);
        let obj: &AnyObject = s.as_ref();
        unsafe { text.setString(Some(obj)) };

        let px_w = ((slot_w * scale).ceil() as usize).max(1);
        let px_h = ((slot_h * scale).ceil() as usize).max(1);
        let cs = CGColorSpace::new_device_rgb()?;
        let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        let ctx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                px_w,
                px_h,
                8,
                0,
                Some(&cs),
                info,
            )
        }?;
        CGContext::scale_ctm(Some(&ctx), scale, scale);
        text.renderInContext(&ctx);
        CGBitmapContextCreateImage(Some(&ctx))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn inspect_cg_image_bgra(img: &CGImage) -> (usize, usize, Vec<u8>) {
            let w = CGImage::width(Some(img));
            let h = CGImage::height(Some(img));
            let mut buf = vec![0u8; w * h * 4];
            let cs = CGColorSpace::new_device_rgb().unwrap();
            let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
            let ctx = unsafe {
                CGBitmapContextCreate(
                    buf.as_mut_ptr().cast(),
                    w,
                    h,
                    8,
                    w * 4,
                    Some(&cs),
                    info,
                )
            }
            .unwrap();
            CGContext::draw_image(
                Some(&ctx),
                CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
                Some(img),
            );
            (w, h, buf)
        }

        fn check_atlas(atlas: &DigitAtlas, expected_rgb: (u8, u8, u8), label: &str) {
            let d0 = atlas.advances[0];
            for code in 0..10usize {
                assert!(
                    (atlas.advances[code] - d0).abs() < 1e-4,
                    "{label}: digits must have uniform advance width (got {} vs {d0})",
                    atlas.advances[code]
                );
            }
            assert!(
                atlas.advances[10] < d0 && atlas.advances[11] < d0,
                "{label}: ':' ({}) and '.' ({}) should be narrower than digits ({d0})",
                atlas.advances[10],
                atlas.advances[11]
            );
            for code in 0..12usize {
                assert!(
                    atlas.render_w[code] >= atlas.advances[code],
                    "{label}: render_w ({}) must cover advance ({}) for code {code}",
                    atlas.render_w[code],
                    atlas.advances[code]
                );
            }

            for code in 0..12u8 {
                let img = atlas
                    .get(code)
                    .unwrap_or_else(|| panic!("{label}: missing CGImage for code {code}"));
                let (w, h, buf) = inspect_cg_image_bgra(img);
                let mut opaque_count = 0usize;
                let mut sum_a = 0f64;
                let mut weighted_row = 0f64;
                let mut max_rgb_dist = 0i32;

                for row in 0..h {
                    for col in 0..w {
                        let i = (row * w + col) * 4;
                        let b = buf[i] as f64;
                        let g = buf[i + 1] as f64;
                        let r = buf[i + 2] as f64;
                        let a = buf[i + 3] as f64;
                        if a > 0.0 {
                            sum_a += a;
                            weighted_row += (row as f64) * a;
                        }
                        if buf[i + 3] >= 220 {
                            opaque_count += 1;
                            let unmul = 255.0 / a;
                            let dr = ((r * unmul).round() as i32 - expected_rgb.0 as i32).abs();
                            let dg = ((g * unmul).round() as i32 - expected_rgb.1 as i32).abs();
                            let db = ((b * unmul).round() as i32 - expected_rgb.2 as i32).abs();
                            max_rgb_dist = max_rgb_dist.max(dr).max(dg).max(db);
                        }
                    }
                }

                assert!(
                    sum_a > 10.0,
                    "{label}: code {code} rendered near-blank pixels (sum_a={sum_a})"
                );
                if opaque_count > 0 {
                    assert!(
                        max_rgb_dist <= 28,
                        "{label}: code {code} color drifted by {max_rgb_dist} from {:?}",
                        expected_rgb
                    );
                }
                if code == 11 {
                    let mean_row = weighted_row / sum_a;
                    assert!(
                        mean_row > (h as f64) * 0.55,
                        "{label}: period '.' should sit in bottom half (mean_row={mean_row}, h={h})"
                    );
                }
            }
        }

        #[test]
        fn overlay_digit_formatting_and_atlas_render_cleanly() {
            let mut time_codes = [0u8; TIME_SLOTS];
            format_time_codes(65.123, &mut time_codes);
            assert_eq!(time_codes, [0, 1, 10, 0, 5, 11, 1, 2, 3]);

            let mut bars_codes = [0u8; BARS_SLOTS];
            let used = format_bars_codes(9.5, 4, &mut bars_codes);
            assert_eq!(&bars_codes[..used], &[3, 11, 2, 11, 3]); // 3.2.3

            let time_atlas =
                DigitAtlas::new(2.0, 13.0, unsafe { NSFontWeightSemibold }, 0xE2E5EA);
            let bars_atlas =
                DigitAtlas::new(2.0, 12.0, unsafe { NSFontWeightMedium }, 0xE8A85A);

            check_atlas(&time_atlas, (0xE2, 0xE5, 0xEA), "time_atlas");
            check_atlas(&bars_atlas, (0xE8, 0xA8, 0x5A), "bars_atlas");

            let time_w: f32 = time_codes.iter().map(|&c| time_atlas.advances[c as usize]).sum();
            assert!(
                time_w <= 78.0,
                "00:00.000 width ({time_w}) must fit inside 78.0pt container"
            );

            // Check widest normal bar.beat.16th string ("999.4.4" = 5 digits + 2 dots) fits in 62pt.
            let wide_bars = [9u8, 9, 9, 11, 4, 11, 4];
            let bars_w: f32 = wide_bars.iter().map(|&c| bars_atlas.advances[c as usize]).sum();
            assert!(
                bars_w <= 62.0,
                "999.4.4 width ({bars_w}) must fit inside 62.0pt container"
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos::LiveOverlay;

#[cfg(not(target_os = "macos"))]
mod stub {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use daw_core::MeterSnapshot;
    use daw_engine::SharedTransport;
    use parking_lot::Mutex;
    use raw_window_handle::HasWindowHandle;

    use super::OverlayLayout;

    pub struct LiveOverlay {
        ticks: Arc<AtomicU64>,
        commits: Arc<AtomicU64>,
    }

    impl LiveOverlay {
        pub fn disabled(ticks: Arc<AtomicU64>, commits: Arc<AtomicU64>) -> Self {
            Self { ticks, commits }
        }

        pub fn attach<W: HasWindowHandle>(
            _window: &W,
            _transport: Arc<SharedTransport>,
            _meters: Arc<Mutex<triple_buffer::Output<MeterSnapshot>>>,
            ticks: Arc<AtomicU64>,
            commits: Arc<AtomicU64>,
            _ui_tick_tx: Option<async_channel::Sender<()>>,
        ) -> Option<Self> {
            let _ = (ticks, commits);
            None
        }

        pub fn is_ready(&self) -> bool {
            false
        }

        pub fn wake(&self) {}

        pub fn wake_at_sample(
            &self,
            _start_sample: u64,
            _stop_at_sample: Option<u64>,
            _counting_in: bool,
        ) {
        }

        pub fn wake_for_stop(&self, _stop_sample: u64) {}

        pub fn set_monitoring_active(&self, _active: bool) {}

        pub fn sync_layout(&self, _layout: &OverlayLayout) {}

        pub fn ticks(&self) -> u64 {
            self.ticks.load(Ordering::Relaxed)
        }

        pub fn commits(&self) -> u64 {
            self.commits.load(Ordering::Relaxed)
        }

        pub fn shutdown(&mut self) {}
    }
}

#[cfg(not(target_os = "macos"))]
pub use stub::LiveOverlay;

#[cfg(test)]
mod tests {
    use super::*;

    fn target_beat(ph: &PlayheadTarget) -> f64 {
        ph.steps.last().unwrap().to
    }

    #[test]
    fn playhead_target_leads_by_full_tick_without_stop_target() {
        let sr = 48_000.0;
        let bpm = 120.0; // 2 beats/sec -> 0.25 beats per 0.125s tick
        let ph = compute_playhead_target(sr * 1.0, sr, bpm, OVERLAY_TICK_SECS, true, None, None);
        assert!(!ph.clamped_to_stop);
        assert!((ph.current_beat - 2.0).abs() < 1e-9);
        assert!((target_beat(&ph) - 2.25).abs() < 1e-9);
        assert!((ph.glide_duration_secs - OVERLAY_TICK_SECS).abs() < 1e-9);
    }

    #[test]
    fn playhead_target_clamps_lookahead_and_scales_duration_approaching_stop() {
        let sr = 48_000.0;
        let bpm = 120.0; // 2 beats/sec
        // Stop at beat 4.0 (2.0s = 96_000 samples); currently at 1.95s (50ms before stop).
        let stop_sample = 96_000u64;
        let current_sample = sr * 1.95;
        let ph = compute_playhead_target(
            current_sample,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(ph.clamped_to_stop);
        assert!((ph.current_beat - 3.9).abs() < 1e-9);
        assert!(
            (target_beat(&ph) - 4.0).abs() < 1e-9,
            "target must never overshoot stop beat 4.0, got {}",
            target_beat(&ph)
        );
        assert!(
            (ph.glide_duration_secs - 0.05).abs() < 1e-6,
            "duration must match exact remaining 50ms so playhead arrives at 1x speed, got {}",
            ph.glide_duration_secs
        );
    }

    #[test]
    fn playhead_target_clamps_very_short_selection_initial_glide() {
        let sr = 48_000.0;
        let bpm = 120.0;
        // 40ms selection (< 125ms tick)
        let start_sample = 48_000u64;
        let stop_sample = start_sample + (sr * 0.04) as u64;
        let ph = compute_playhead_target(
            start_sample as f64,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(ph.clamped_to_stop);
        assert!((target_beat(&ph) - samples_to_beats(stop_sample, sr, bpm)).abs() < 1e-9);
        assert!((ph.glide_duration_secs - 0.04).abs() < 1e-6);
    }

    #[test]
    fn playhead_target_snaps_when_within_two_ms_or_extrapolated_past_stop() {
        let sr = 48_000.0;
        let bpm = 120.0;
        let stop_sample = 96_000u64;

        // 1ms before stop -> snap immediately (duration 0.0)
        let near = compute_playhead_target(
            stop_sample as f64 - sr * 0.001,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(near.clamped_to_stop);
        assert_eq!(near.glide_duration_secs, 0.0);
        assert!((target_beat(&near) - 4.0).abs() < 1e-9);

        // Extrapolated 30ms past stop while audio thread is about to publish stop
        let past = compute_playhead_target(
            stop_sample as f64 + sr * 0.03,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(past.clamped_to_stop);
        assert_eq!(past.glide_duration_secs, 0.0);
        assert!((past.current_beat - 4.0).abs() < 1e-9);
        assert!((past.current_secs - 2.0).abs() < 1e-9);
        assert!((target_beat(&past) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn playhead_target_has_no_lookahead_when_stopped() {
        let sr = 48_000.0;
        let bpm = 120.0;
        let ph = compute_playhead_target(sr * 1.37, sr, bpm, OVERLAY_TICK_SECS, false, None, None);
        assert!(!ph.clamped_to_stop);
        assert_eq!(ph.glide_duration_secs, 0.0);
        assert!((target_beat(&ph) - ph.current_beat).abs() < 1e-9);
    }

    fn step(secs: f64, from: f64, to: f64) -> GlideStep {
        GlideStep { secs, from, to }
    }

    #[track_caller]
    fn assert_steps(steps: &[GlideStep], expected: &[GlideStep]) {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let same = steps.len() == expected.len()
            && steps.iter().zip(expected).all(|(a, b)| {
                close(a.secs, b.secs) && close(a.from, b.from) && close(a.to, b.to)
            });
        assert!(same, "{steps:?} != {expected:?}");
    }

    /// Steps from `beat` in a loop between two beats, at 2 beats a second.
    fn steps_in_loop(beat: f64, (start, end): (f64, f64)) -> Vec<GlideStep> {
        let sample = |beat: f64| beat * 24_000.0;
        let region = Some((sample(start).round() as u64, sample(end).round() as u64));
        let at = sample(beat);
        compute_playhead_target(at, 48_000.0, 120.0, OVERLAY_TICK_SECS, true, None, region).steps
    }

    #[test]
    fn playhead_jumps_at_the_exact_end_of_the_loop() {
        let region = (4.0, 8.0);
        assert_steps(&steps_in_loop(7.5, region), &[step(0.125, 7.5, 7.75)]);
        assert_steps(&steps_in_loop(7.75, region), &[step(0.125, 7.75, 8.0)]);
        assert_steps(
            &steps_in_loop(7.9, region),
            &[step(0.05, 7.9, 8.0), step(0.075, 4.0, 4.15)],
        );
        assert_steps(&steps_in_loop(8.0, region), &[step(0.125, 4.0, 4.25)]);
        // It plays into the loop from before it, but never gets into it from after it.
        assert_steps(&steps_in_loop(3.9, region), &[step(0.125, 3.9, 4.15)]);
        assert_steps(&steps_in_loop(8.1, region), &[step(0.125, 8.1, 8.35)]);
        // A loop shorter than a tick.
        assert_steps(
            &steps_in_loop(4.05, (4.0, 4.1)),
            &[step(0.025, 4.05, 4.1), step(0.05, 4.0, 4.1), step(0.05, 4.0, 4.1)],
        );
    }

    #[test]
    fn clock_prediction_goes_round_the_loop() {
        let snap = |sample_position| TransportSnapshot {
            sample_position,
            loop_samples: Some((1_000, 2_000)),
            ..Default::default()
        };
        assert_eq!(samples_ahead(1_510.0, &snap(1_500)), 10.0);
        // Three rounds later, and on either side of the jump.
        assert_eq!(samples_ahead(4_510.0, &snap(1_500)), 10.0);
        assert_eq!(samples_ahead(2_005.0, &snap(1_990)), 15.0);
        assert_eq!(samples_ahead(1_995.0, &snap(1_005)), -10.0);
        assert_eq!(samples_ahead(2_510.0, &snap(2_500)), 10.0);
    }

    #[test]
    fn detail_playhead_goes_round_the_clip_loop_and_leaves_at_its_ends() {
        let layout = OverlayLayout {
            detail_clip_start_beat: 4.0,
            detail_clip_length_beats: 3.0,
            detail_clip_loop_beats: 2.0,
            detail_wrap_loop: true,
            detail_px_per_beat: 100.0,
            detail_scroll_x: 10.0,
            ..OverlayLayout::default()
        };
        let outside = |secs| step(secs, OUTSIDE_X, OUTSIDE_X);
        let path = |secs, from, to| layout.detail_path(&[step(secs, from, to)]);
        assert_steps(&path(0.1, 4.5, 4.7), &[step(0.1, 40.0, 60.0)]);
        assert_steps(
            &path(0.1, 5.9, 6.1),
            &[step(0.05, 180.0, 190.0), step(0.05, -10.0, 0.0)],
        );
        assert_steps(&path(0.1, 3.9, 4.1), &[outside(0.05), step(0.05, -10.0, 0.0)]);
        assert_steps(&path(0.1, 6.9, 7.1), &[step(0.05, 80.0, 90.0), outside(0.05)]);
        // Standing still.
        assert_steps(&path(0.0, 7.0, 7.0), &[step(0.0, 90.0, 90.0)]);
        assert_steps(&path(0.0, 7.1, 7.1), &[outside(0.0)]);
    }

    #[test]
    fn preview_playhead_follows_the_clock_to_the_end() {
        let started = Instant::now();
        let at = |secs: f64| started + Duration::from_secs_f64(secs);
        let playhead = PreviewPlayhead {
            started,
            from_secs: 1.0,
            duration_secs: 4.0,
        };
        assert_eq!(playhead.position(started), 0.25);
        assert_eq!(playhead.position(at(1.0)), 0.5);
        assert_eq!(playhead.remaining(at(1.0)), Duration::from_secs(2));
        assert_eq!(playhead.position(at(9.0)), 1.0);
        assert_eq!(playhead.remaining(at(9.0)), Duration::ZERO);
    }

    #[test]
    fn overlay_layout_copy_from_reuses_capacity() {
        let mut dst = OverlayLayout {
            meter_slots: Vec::with_capacity(16),
            ..OverlayLayout::default()
        };
        let ptr = dst.meter_slots.as_ptr();

        let src = OverlayLayout {
            meter_slots: vec![MeterSlot {
                id: TrackId(1),
                kind: MeterSlotKind::Track,
                bounds: OverlayRect {
                    x: 10.0,
                    y: 20.0,
                    w: 12.0,
                    h: 80.0,
                },
                clipped_to_scroll: true,
            }],
            occluded: true,
            cutout: OverlayRect {
                x: 5.0,
                y: 6.0,
                w: 7.0,
                h: 8.0,
            },
            preview: Some(PreviewPlayhead {
                started: Instant::now(),
                from_secs: 0.0,
                duration_secs: 1.0,
            }),
            ..OverlayLayout::default()
        };
        dst.copy_from(&src);

        assert_eq!(dst.meter_slots.as_ptr(), ptr);
        assert_eq!(dst.meter_slots.len(), 1);
        assert!(dst.occluded);
        assert_eq!(dst.cutout, src.cutout);
        assert_eq!(dst.preview, src.preview);
    }
}
