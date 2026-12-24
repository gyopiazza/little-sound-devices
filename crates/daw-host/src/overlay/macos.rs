//! The overlay as Core Animation layers above the window.

mod digits;
mod layers;
mod meters;
mod playhead;

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use block2::RcBlock;
use daw_core::{MeterLevel, MeterSnapshot, SharedTransport, TrackId, TransportSnapshot};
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

use super::playhead::{GlideStep, PlayheadTarget, compute_playhead_target, samples_ahead};
use super::{
    MeterSlot, MeterSlotKind, OVERLAY_TICK_SECS, OverlayColors, OverlayLayout, OverlayRect,
    PreviewPlayhead,
};
use digits::*;
use layers::*;
use meters::*;
use playhead::*;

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
    colors: LayerColors,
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
        colors: &OverlayColors,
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

        let linear =
            CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionLinear });
        let time_atlas =
            DigitAtlas::new(scale, 13.0, unsafe { NSFontWeightSemibold }, colors.time);
        let bars_atlas =
            DigitAtlas::new(scale, 12.0, unsafe { NSFontWeightMedium }, colors.bars);
        let colors = LayerColors::new(colors);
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
        let arr_line = make_solid_layer(Some(&colors.playhead), true);
        arr_clip.addSublayer(&arr_line);
        let arr_cap = make_solid_layer(Some(&colors.playhead), true);
        arr_clip.addSublayer(&arr_cap);

        let detail_clip = make_clip_layer(true);
        root.addSublayer(&detail_clip);
        let detail_line = make_solid_layer(Some(&colors.playhead), true);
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
        let preview_line = make_solid_layer(Some(&colors.preview), false);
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
                .then(|| make_cutout_mask(cutout, size, &self.colors.playhead));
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
