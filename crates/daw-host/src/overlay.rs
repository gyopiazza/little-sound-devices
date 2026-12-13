//! Hardware-composited live playback overlay (macOS Core Animation `CALayer`s).
//!
//! Renders dynamic 8 Hz playback indicators (arrangement & clip-detail playheads,
//! digital time/bars-beats readouts, and mixer peak meters) on independent Core Animation
//! sublayers so GPUI does not re-render or present full Retina Metal frames during
//! steady playback (`present_hz == 0`).

use daw_core::TrackId;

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

    /// True when modal dialogs/popups/settings occlude the main DAW workspace.
    pub occluded: bool,
    /// True when GPUI needs an 8 Hz UI tick (recording live preview, follow-scroll, or expanded automation).
    pub needs_ui_tick: bool,
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::rc::{Rc, Weak};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Instant;

    use block2::RcBlock;
    use daw_core::{MeterLevel, MeterSnapshot, TrackId, samples_to_beats};
    use daw_engine::SharedTransport;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSView, NSWindow};
    use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext,
        CGImage, CGImageAlphaInfo, CGLineCap, CGLineJoin,
    };
    use objc2_foundation::{MainThreadMarker, NSRunLoop, NSRunLoopCommonModes, NSTimer};
    use objc2_quartz_core::{CALayer, CATransaction};
    use parking_lot::Mutex;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::{MeterSlot, MeterSlotKind, OverlayLayout, OverlayRect};

    const OVERLAY_TICK_SECS: f64 = 1.0 / 8.0;
    const TIME_SLOTS: usize = 9; // MM:SS.mmm
    const BARS_SLOTS: usize = 10; // BBBB.BB.SS (right-aligned or left-aligned up to 10 chars)

    #[derive(Debug, Default, Clone)]
    struct CachedLayerState {
        frame: Option<CGRect>,
        hidden: Option<bool>,
        color_tag: u8,
        glyph: u8,
    }

    struct DigitAtlas {
        scale: f64,
        slot_w: f64,
        slot_h: f64,
        /// Glyphs 0..=9 (digits), 10 (':'), 11 ('.')
        glyphs: [Option<CFRetained<CGImage>>; 12],
    }

    impl DigitAtlas {
        fn new(scale: f64, slot_w: f64, slot_h: f64) -> Self {
            let mut glyphs: [Option<CFRetained<CGImage>>; 12] = Default::default();
            for idx in 0..12u8 {
                glyphs[idx as usize] = render_glyph_image(idx, scale, slot_w, slot_h);
            }
            Self {
                scale,
                slot_w,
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

        fn current_beat(&mut self, transport: &SharedTransport, now: Instant) -> (bool, bool, f64, f64) {
            let snap = transport.snapshot();
            let sr = snap.sample_rate.max(1) as f64;
            let bpm = snap.bpm.max(1.0);

            let effective_sample = if !snap.is_playing {
                self.last_playing = false;
                self.last_sample = snap.sample_position;
                self.anchor_sample = snap.sample_position;
                self.anchor_time = now;
                snap.sample_position as f64
            } else {
                let elapsed = now.duration_since(self.anchor_time).as_secs_f64();
                let predicted = self.anchor_sample as f64 + elapsed * sr;
                let snap_f = snap.sample_position as f64;
                let drift = (predicted - snap_f).abs();
                if !self.last_playing || (snap.sample_position != self.last_sample && drift > sr * 0.05) {
                    self.anchor_sample = snap.sample_position;
                    self.anchor_time = now;
                }
                self.last_playing = true;
                self.last_sample = snap.sample_position;
                let adv = self.anchor_sample as f64
                    + now.duration_since(self.anchor_time).as_secs_f64() * sr;
                adv.clamp(snap_f, snap_f + sr * 0.04)
            };

            let beat = samples_to_beats(effective_sample.max(0.0).round() as u64, sr, bpm);
            let secs = effective_sample / sr;
            (snap.is_playing, snap.is_recording, beat, secs)
        }
    }

    struct PaletteColors {
        accent: CFRetained<CGColor>,
        green: CFRetained<CGColor>,
        amber: CFRetained<CGColor>,
        red: CFRetained<CGColor>,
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

        atlas: DigitAtlas,
        colors: PaletteColors,
        tracker: PlayheadTracker,
        meter_cache: MeterSnapshot,
        meters_active: bool,
        monitoring_active: bool,
        wake_grace_until: Option<Instant>,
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
            let atlas = DigitAtlas::new(scale, 7.5, 15.0);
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
                atlas,
                colors,
                tracker: PlayheadTracker::new(),
                meter_cache: MeterSnapshot::default(),
                meters_active: false,
                monitoring_active: false,
                wake_grace_until: None,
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

        pub fn sync_layout(&self, layout: OverlayLayout) {
            let Some(ref inner) = self.inner else {
                return;
            };
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = inner.try_borrow_mut() {
                let p_bounds = guard.parent_layer.bounds();
                let root_resized = guard.root_frame != Some(p_bounds);
                if root_resized || guard.layout != layout {
                    guard.layout = layout;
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

        fn tick_with_bounds(&mut self, from_layout: bool, new_root_bounds: Option<CGRect>) {
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            let now = Instant::now();
            let (is_playing, is_recording, beat, secs) = self.tracker.current_beat(&self.transport, now);
            let in_grace = self.wake_grace_until.is_some_and(|until| now < until);
            if is_playing || is_recording || !in_grace {
                self.wake_grace_until = None;
            }

            // Only advance stats/meters when active, monitoring, in wake grace, or a layout update arrived.
            let active_now = is_playing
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

            let scale = self.atlas.scale;
            let mut tx_open = false;

            if let Some(bounds) = new_root_bounds {
                if self.root_frame != Some(bounds) {
                    begin_tx(&mut tx_open);
                    self.root.setFrame(bounds);
                    self.root_frame = Some(bounds);
                }
            }

            if self.layout.occluded {
                if self.root_hidden != Some(true) {
                    begin_tx(&mut tx_open);
                    self.root.setHidden(true);
                    self.root_hidden = Some(true);
                }
                if tx_open {
                    CATransaction::commit();
                    self.commits.fetch_add(1, Ordering::Relaxed);
                }
                self.layout_dirty = false;
                return;
            }

            if self.root_hidden != Some(false) {
                begin_tx(&mut tx_open);
                self.root.setHidden(false);
                self.root_hidden = Some(false);
            }

            // 1. Arrangement Playhead
            let arr = self.layout.arr_clip;
            if arr.is_empty() || self.layout.arr_px_per_beat <= 0.0 {
                set_hidden_cached(&self.arr_clip, &mut self.arr_clip_cache, true, &mut tx_open);
            } else {
                set_hidden_cached(&self.arr_clip, &mut self.arr_clip_cache, false, &mut tx_open);
                let clip_rect = snap_rect(arr.x, arr.y, arr.w, arr.h, scale);
                set_frame_cached(&self.arr_clip, &mut self.arr_clip_cache, clip_rect, &mut tx_open);

                let local_x =
                    (beat as f32 * self.layout.arr_px_per_beat) - self.layout.arr_scroll_x;
                if local_x < -4.0 || local_x > arr.w + 4.0 {
                    set_hidden_cached(&self.arr_line, &mut self.arr_line_cache, true, &mut tx_open);
                    set_hidden_cached(&self.arr_cap, &mut self.arr_cap_cache, true, &mut tx_open);
                } else {
                    set_hidden_cached(&self.arr_line, &mut self.arr_line_cache, false, &mut tx_open);
                    set_hidden_cached(&self.arr_cap, &mut self.arr_cap_cache, false, &mut tx_open);
                    let line_rect = snap_rect(local_x - 0.75, 0.0, 1.5, arr.h, scale);
                    set_frame_cached(&self.arr_line, &mut self.arr_line_cache, line_rect, &mut tx_open);
                    let cap_rect = snap_rect(local_x - 4.0, 0.0, 8.0, 6.0, scale);
                    set_frame_cached(&self.arr_cap, &mut self.arr_cap_cache, cap_rect, &mut tx_open);
                }
            }

            // 2. Clip Detail Playhead (piano roll or audio clip detail)
            let det = self.layout.detail_clip;
            if !self.layout.detail_open || det.is_empty() || self.layout.detail_px_per_beat <= 0.0 {
                set_hidden_cached(&self.detail_clip, &mut self.detail_clip_cache, true, &mut tx_open);
            } else {
                let clip_s = self.layout.detail_clip_start_beat;
                let clip_e = clip_s + self.layout.detail_clip_length_beats;
                if beat >= clip_s && beat <= clip_e {
                    let mut rel_beat = (beat - clip_s).max(0.0);
                    let loop_len = self.layout.detail_clip_loop_beats.max(0.25);
                    if self.layout.detail_wrap_loop && rel_beat > 0.0 {
                        rel_beat = rel_beat % loop_len;
                    }
                    let local_x =
                        (rel_beat as f32 * self.layout.detail_px_per_beat) - self.layout.detail_scroll_x;
                    if local_x >= -4.0 && local_x <= det.w + 4.0 {
                        set_hidden_cached(&self.detail_clip, &mut self.detail_clip_cache, false, &mut tx_open);
                        let det_rect = snap_rect(det.x, det.y, det.w, det.h, scale);
                        set_frame_cached(&self.detail_clip, &mut self.detail_clip_cache, det_rect, &mut tx_open);
                        set_hidden_cached(&self.detail_line, &mut self.detail_line_cache, false, &mut tx_open);
                        let line_rect = snap_rect(local_x - 0.75, 0.0, 1.5, det.h, scale);
                        set_frame_cached(&self.detail_line, &mut self.detail_line_cache, line_rect, &mut tx_open);
                    } else {
                        set_hidden_cached(&self.detail_clip, &mut self.detail_clip_cache, true, &mut tx_open);
                    }
                } else {
                    set_hidden_cached(&self.detail_clip, &mut self.detail_clip_cache, true, &mut tx_open);
                }
            }

            // 3. Transport Digital Readouts (MM:SS.mmm and Bar.Beat.16th via CGImage atlas)
            if self.layout.time_rect.is_empty() {
                set_hidden_cached(
                    &self.time_container,
                    &mut self.time_container_cache,
                    true,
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
                    &self.atlas,
                    scale,
                    &mut tx_open,
                );
            }

            if self.layout.bars_rect.is_empty() {
                set_hidden_cached(
                    &self.bars_container,
                    &mut self.bars_container_cache,
                    true,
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
                    &self.atlas,
                    scale,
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
                    &mut tx_open,
                );
            } else {
                set_hidden_cached(
                    &self.mixer_scroll_clip,
                    &mut self.mixer_scroll_clip_cache,
                    false,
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
                    &mut tx_open,
                );
            }

            if self.layout.mixer_pinned_clip.is_empty() || pinned_count == 0 {
                set_hidden_cached(
                    &self.mixer_pinned_clip,
                    &mut self.mixer_pinned_clip_cache,
                    true,
                    &mut tx_open,
                );
            } else {
                set_hidden_cached(
                    &self.mixer_pinned_clip,
                    &mut self.mixer_pinned_clip_cache,
                    false,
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
                    &mut tx_open,
                );
            }

            if tx_open {
                CATransaction::commit();
                self.commits.fetch_add(1, Ordering::Relaxed);
            }
            self.layout_dirty = false;

            if !from_layout && self.layout.needs_ui_tick && (is_playing || is_recording) {
                if let Some(ref tx) = self.ui_tick_tx {
                    let _ = tx.try_send(());
                }
            }
        }
    }

    #[inline]
    fn begin_tx(tx_open: &mut bool) {
        if !*tx_open {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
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
        tx_open: &mut bool,
    ) {
        if cache.hidden != Some(hidden) {
            begin_tx(tx_open);
            layer.setHidden(hidden);
            cache.hidden = Some(hidden);
        }
    }

    #[inline]
    fn set_frame_cached(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        frame: CGRect,
        tx_open: &mut bool,
    ) {
        if cache.frame != Some(frame) {
            begin_tx(tx_open);
            layer.setFrame(frame);
            cache.frame = Some(frame);
        }
    }

    fn set_color_cached(
        layer: &CALayer,
        cache: &mut CachedLayerState,
        tag: u8,
        colors: &PaletteColors,
        tx_open: &mut bool,
    ) {
        if cache.color_tag != tag {
            if let Some(col) = colors.color_for_tag(tag) {
                begin_tx(tx_open);
                layer.setBackgroundColor(Some(col));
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

    fn update_digit_readout(
        container: &CALayer,
        container_cache: &mut CachedLayerState,
        slots: &mut [DigitSlotLayer],
        rect: OverlayRect,
        codes: &[u8],
        atlas: &DigitAtlas,
        scale: f64,
        tx_open: &mut bool,
    ) {
        set_hidden_cached(container, container_cache, false, tx_open);
        let c_rect = snap_rect(rect.x, rect.y, rect.w, rect.h, scale);
        set_frame_cached(container, container_cache, c_rect, tx_open);

        let slot_w = atlas.slot_w as f32;
        let slot_h = (atlas.slot_h as f32).min(rect.h);
        let top_y = ((rect.h - slot_h) * 0.5).max(0.0);
        let total_w = (codes.len() as f32) * slot_w;
        let start_x = ((rect.w - total_w) * 0.5).max(0.0);

        for (i, slot) in slots.iter_mut().enumerate() {
            let Some(&code) = codes.get(i) else {
                set_hidden_cached(&slot.layer, &mut slot.cache, true, tx_open);
                continue;
            };
            if code >= 12 {
                set_hidden_cached(&slot.layer, &mut slot.cache, true, tx_open);
                continue;
            }
            set_hidden_cached(&slot.layer, &mut slot.cache, false, tx_open);
            let f = snap_rect(start_x + (i as f32) * slot_w, top_y, slot_w, slot_h, scale);
            set_frame_cached(&slot.layer, &mut slot.cache, f, tx_open);
            if slot.cache.glyph != code {
                begin_tx(tx_open);
                if let Some(img) = atlas.get(code) {
                    let obj: &objc2::runtime::AnyObject = unsafe { &*(img as *const CGImage as *const _) };
                    unsafe { slot.layer.setContents(Some(obj)) };
                } else {
                    unsafe { slot.layer.setContents(None) };
                }
                slot.cache.glyph = code;
            }
        }
    }

    fn sync_meter_pool<'a>(
        clip_layer: &CALayer,
        pool: &mut Vec<MeterPairLayers>,
        slots: impl Iterator<Item = &'a MeterSlot>,
        clip_rect: OverlayRect,
        meter_snapshot: &MeterSnapshot,
        colors: &PaletteColors,
        scale: f64,
        tx_open: &mut bool,
    ) {
        let mut idx = 0usize;
        for slot in slots {
            if idx >= pool.len() {
                let left = make_solid_layer(Some(&colors.green), true);
                let right = make_solid_layer(Some(&colors.green), true);
                clip_layer.addSublayer(&left);
                clip_layer.addSublayer(&right);
                pool.push(MeterPairLayers {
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

            let level = lookup_meter(meter_snapshot, slot.kind, slot.id);
            let lx = slot.bounds.x - clip_rect.x;
            let ly = slot.bounds.y - clip_rect.y;
            let sw = slot.bounds.w;
            let sh = slot.bounds.h;
            let gap = 1.0f32;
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
                tx_open,
            );
        }

        for unused in &mut pool[idx..] {
            set_hidden_cached(&unused.left, &mut unused.left_cache, true, tx_open);
            set_hidden_cached(&unused.right, &mut unused.right_cache, true, tx_open);
        }
    }

    #[inline]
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
        tx_open: &mut bool,
    ) {
        let clamped = level.clamp(0.0, 1.0);
        let fill_h = (clamped * total_h) as f32;
        if fill_h < (1.0 / scale as f32) || total_h <= 0.0 {
            set_hidden_cached(layer, cache, true, tx_open);
            return;
        }
        set_hidden_cached(layer, cache, false, tx_open);
        let tag = if clamped > 0.95 {
            3u8
        } else if clamped > 0.72 {
            2u8
        } else {
            1u8
        };
        set_color_cached(layer, cache, tag, colors, tx_open);
        let r = snap_rect(x, y + (total_h - fill_h), w, fill_h, scale);
        set_frame_cached(layer, cache, r, tx_open);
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

    /// Render a single crisp tabular geometric glyph into a `CGImage` at display `scale`.
    fn render_glyph_image(
        code: u8,
        scale: f64,
        slot_w: f64,
        slot_h: f64,
    ) -> Option<CFRetained<CGImage>> {
        let px_w = ((slot_w * scale).ceil() as usize).max(1);
        let px_h = ((slot_h * scale).ceil() as usize).max(1);
        let cs = CGColorSpace::new_device_rgb()?;
        let ctx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                px_w,
                px_h,
                8,
                px_w * 4,
                Some(&cs),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }?;

        CGContext::clear_rect(Some(&ctx), CGRect::new(CGPoint::ZERO, CGSize::new(px_w as f64, px_h as f64)));
        CGContext::set_allows_antialiasing(Some(&ctx), true);
        CGContext::set_should_antialias(Some(&ctx), true);
        CGContext::scale_ctm(Some(&ctx), scale, scale);

        // #E6EDF3
        let r = 0xE6 as f64 / 255.0;
        let g = 0xED as f64 / 255.0;
        let b = 0xF3 as f64 / 255.0;
        CGContext::set_rgb_stroke_color(Some(&ctx), r, g, b, 1.0);
        CGContext::set_rgb_fill_color(Some(&ctx), r, g, b, 1.0);
        CGContext::set_line_width(Some(&ctx), 1.35);
        CGContext::set_line_cap(Some(&ctx), CGLineCap::Round);
        CGContext::set_line_join(Some(&ctx), CGLineJoin::Round);

        // Note: in `CGBitmapContext`, y=0 is bottom of image, y=slot_h is top of image.
        let x0 = 1.4;
        let x1 = slot_w - 1.4;
        let xm = (x0 + x1) * 0.5;
        let yb = 2.6;
        let yt = slot_h - 2.6;
        let ym = (yb + yt) * 0.5;

        match code {
            0..=9 => {
                // Crisp 7-segment geometric vector numerals
                let segs: u8 = match code {
                    0 => 0b111_0111, // top, tl, tr, bl, br, bot
                    1 => 0b010_0100, // tr, br
                    2 => 0b110_1011, // top, tr, mid, bl, bot
                    3 => 0b110_1101, // top, tr, mid, br, bot
                    4 => 0b011_1100, // tl, tr, mid, br
                    5 => 0b101_1101, // top, tl, mid, br, bot
                    6 => 0b101_1111, // top, tl, mid, bl, br, bot
                    7 => 0b110_0100, // top, tr, br
                    8 => 0b111_1111,
                    9 => 0b111_1101, // top, tl, tr, mid, br, bot
                    _ => 0,
                };
                if segs & 0b100_0000 != 0 {
                    CGContext::move_to_point(Some(&ctx), x0 + 0.3, yt);
                    CGContext::add_line_to_point(Some(&ctx), x1 - 0.3, yt);
                }
                if segs & 0b010_0000 != 0 {
                    CGContext::move_to_point(Some(&ctx), x1, yt - 0.3);
                    CGContext::add_line_to_point(Some(&ctx), x1, ym + 0.3);
                }
                if segs & 0b001_0000 != 0 {
                    CGContext::move_to_point(Some(&ctx), x0, yt - 0.3);
                    CGContext::add_line_to_point(Some(&ctx), x0, ym + 0.3);
                }
                if segs & 0b000_1000 != 0 {
                    CGContext::move_to_point(Some(&ctx), x0 + 0.3, ym);
                    CGContext::add_line_to_point(Some(&ctx), x1 - 0.3, ym);
                }
                if segs & 0b000_0100 != 0 {
                    CGContext::move_to_point(Some(&ctx), x1, ym - 0.3);
                    CGContext::add_line_to_point(Some(&ctx), x1, yb + 0.3);
                }
                if segs & 0b000_0010 != 0 {
                    CGContext::move_to_point(Some(&ctx), x0, ym - 0.3);
                    CGContext::add_line_to_point(Some(&ctx), x0, yb + 0.3);
                }
                if segs & 0b000_0001 != 0 {
                    CGContext::move_to_point(Some(&ctx), x0 + 0.3, yb);
                    CGContext::add_line_to_point(Some(&ctx), x1 - 0.3, yb);
                }
                CGContext::stroke_path(Some(&ctx));
            }
            10 => {
                // ':'
                let rad = 1.05;
                let rect_hi = CGRect::new(
                    CGPoint::new(xm - rad, ym + 2.3 - rad),
                    CGSize::new(rad * 2.0, rad * 2.0),
                );
                let rect_lo = CGRect::new(
                    CGPoint::new(xm - rad, ym - 2.3 - rad),
                    CGSize::new(rad * 2.0, rad * 2.0),
                );
                CGContext::fill_ellipse_in_rect(Some(&ctx), rect_hi);
                CGContext::fill_ellipse_in_rect(Some(&ctx), rect_lo);
            }
            11 => {
                // '.'
                let rad = 1.05;
                let rect = CGRect::new(
                    CGPoint::new(xm - rad, yb + 0.2),
                    CGSize::new(rad * 2.0, rad * 2.0),
                );
                CGContext::fill_ellipse_in_rect(Some(&ctx), rect);
            }
            _ => {}
        }

        CGBitmapContextCreateImage(Some(&ctx))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn overlay_digit_formatting_and_atlas_render_cleanly() {
            let mut time_codes = [0u8; TIME_SLOTS];
            format_time_codes(65.123, &mut time_codes);
            assert_eq!(time_codes, [0, 1, 10, 0, 5, 11, 1, 2, 3]);

            let mut bars_codes = [0u8; BARS_SLOTS];
            let used = format_bars_codes(9.5, 4, &mut bars_codes);
            assert_eq!(&bars_codes[..used], &[3, 11, 2, 11, 3]); // 3.2.3

            let atlas = DigitAtlas::new(2.0, 7.5, 15.0);
            for code in 0..12u8 {
                assert!(atlas.get(code).is_some(), "missing CGImage for code {code}");
            }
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

        pub fn set_monitoring_active(&self, _active: bool) {}

        pub fn sync_layout(&self, _layout: OverlayLayout) {}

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
