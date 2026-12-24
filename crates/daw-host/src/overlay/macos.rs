//! The overlay as Core Animation layers above the window.

mod digits;
mod layers;
mod meters;
mod playhead;
#[cfg(test)]
mod tests;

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
    LaneGeometry, LanePath, MeterSlot, MeterSlotKind, OVERLAY_TICK_SECS, OverlayColors, OverlayLayout, OverlayRect,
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
    root_hidden: bool,
    root_frame: Option<CGRect>,
    /// Cutout and root size the present mask was made for.
    masked: (OverlayRect, CGSize),

    arrangement: PlayheadLane,
    detail: PlayheadLane,
    time: Readout,
    bars: Readout,
    scrolling_meters: MeterStrip,
    pinned_meters: MeterStrip,
    preview: PreviewLane,

    linear: Retained<CAMediaTimingFunction>,
    /// Pixels per point.
    scale: f64,
    /// For the mask, of which only the shape counts.
    opaque: CFRetained<CGColor>,
    meter_colors: MeterColors,
    tracker: PlayheadTracker,
    was_playing: bool,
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
        let geom_flipped = !parent_layer.isGeometryFlipped();

        let root = CALayer::new();
        root.setGeometryFlipped(geom_flipped);
        root.setZPosition(8.0);
        root.setMasksToBounds(false);
        root.setHidden(true);
        let p_bounds = parent_layer.bounds();
        root.setFrame(p_bounds);
        parent_layer.addSublayer(&root);

        // What is added to `root` inherits its coordinates, so that y stays top-down without
        // being flipped twice. What comes later is drawn above.
        let playhead = cg_color(colors.playhead);
        let arrangement = PlayheadLane::new(&root, &playhead, true);
        let detail = PlayheadLane::new(&root, &playhead, false);
        let time = Readout::new(&root, TIME_SLOTS, time_atlas);
        let bars = Readout::new(&root, BARS_SLOTS, bars_atlas);
        let scrolling_meters = MeterStrip::new(&root);
        let pinned_meters = MeterStrip::new(&root);
        let preview = PreviewLane::new(&root, &cg_color(colors.preview_playhead));

        let shutdown = Arc::new(AtomicBool::new(false));
        let inner = Rc::new_cyclic(|weak| {
            RefCell::new(OverlayInner {
                self_weak: weak.clone(),
                timer: None,
                parent_layer,
                _window: ns_window,
                root,
                root_hidden: true,
                root_frame: Some(p_bounds),
                masked: (OverlayRect::default(), p_bounds.size),
                arrangement,
                detail,
                time,
                bars,
                scrolling_meters,
                pinned_meters,
                preview,
                linear,
                scale,
                opaque: playhead,
                meter_colors: MeterColors::new(colors),
                tracker: PlayheadTracker::new(),
                was_playing: false,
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
        let mut commit = Commit::new(&self.linear, self.scale);
        let (arrangement, detail) =
            (self.layout.arrangement_lane(&ph.steps), self.layout.detail_lane(&ph.steps));
        self.arrangement.start_glide(arrangement, &ph, &mut commit);
        self.detail.start_glide(detail, &ph, &mut commit);
        if commit.finish() {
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
            let levels = &self.meter_cache;
            let (tracks, returns) = (&levels.track_meters, &levels.return_meters);
            self.meters_active = std::iter::once(&levels.master_meter)
                .chain(tracks.iter().chain(returns).map(|(_, level)| level))
                .any(|level| level.left > 1e-4 || level.right > 1e-4);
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

        let mut commit = Commit::new(&self.linear, self.scale);
        if let Some(bounds) = new_root_bounds.filter(|bounds| self.root_frame != Some(*bounds)) {
            commit.at_once(|| self.root.setFrame(bounds));
            self.root_frame = Some(bounds);
        }
        let occluded = self.layout.occluded;
        if self.root_hidden != occluded {
            commit.at_once(|| self.root.setHidden(occluded));
            self.root_hidden = occluded;
        }
        if occluded {
            if commit.finish() {
                self.commits.fetch_add(1, Ordering::Relaxed);
            }
            self.was_playing = is_playing;
            self.layout_dirty = false;
            return;
        }

        let masked = (self.layout.cutout, self.root.bounds().size);
        if self.masked != masked {
            let (cutout, size) = masked;
            let mask =
                (!cutout.is_empty()).then(|| make_cutout_mask(cutout, size, &self.opaque));
            commit.at_once(|| unsafe { self.root.setMask(mask.as_deref()) });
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
        let layout = &self.layout;
        let playhead = PlayheadMove {
            target: &ph,
            // An unrelated change of the layout should leave the glide under way alone.
            keep_glide: from_layout && (self.initial_glide_active || is_playing) && !use_pending,
            cancel_glide: stop_just_happened || ph.clamped_to_stop,
        };
        self.arrangement.update(layout.arrangement_lane(&ph.steps), &playhead, &mut commit);
        self.detail.update(layout.detail_lane(&ph.steps), &playhead, &mut commit);

        let mut codes = [0u8; TIME_SLOTS];
        format_time_codes(ph.current_secs, &mut codes);
        self.time.update(layout.time_rect, &codes, &mut commit);
        let mut codes = [0u8; BARS_SLOTS];
        let used = format_bars_codes(ph.current_beat, layout.beats_per_bar.max(1), &mut codes);
        self.bars.update(layout.bars_rect, &codes[..used], &mut commit);

        for (strip, rect, scrolls) in [
            (&mut self.scrolling_meters, layout.mixer_scroll_clip, true),
            (&mut self.pinned_meters, layout.mixer_pinned_clip, false),
        ] {
            let slots = layout.meter_slots.iter().filter(|s| s.clipped_to_scroll == scrolls);
            let colors = &self.meter_colors;
            strip.update(rect, slots, &self.meter_cache, colors, from_layout, &mut commit);
        }
        self.preview.update(layout.preview_clip, layout.preview, now, &mut commit);

        if commit.finish() {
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
