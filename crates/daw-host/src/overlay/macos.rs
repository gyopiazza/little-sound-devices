//! The overlay as Core Animation layers above the window.

mod automated;
mod digits;
mod layers;
mod live;
mod meters;
mod playhead;
mod plugin_windows;
mod scopes;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use block2::RcBlock;
use daw_core::{AutomationLane, DeviceId, MeterLevel, MeterSnapshot, SCOPE_FRAMES, Scopes, SharedTransport, TransportSnapshot};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSFont, NSFontWeight, NSFontWeightBold, NSFontWeightLight, NSFontWeightMedium, NSFontWeightRegular,
    NSFontWeightSemibold, NSView, NSWindow,
};
use objc2_core_foundation::{CFRetained, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext,
    CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGMutablePath,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSNumber, NSObjectNSKeyValueCoding, NSRunLoop, NSRunLoopCommonModes,
    NSString, NSTimer, NSValue, ns_string,
};
use objc2_quartz_core::{
    CABasicAnimation, CAKeyframeAnimation, CALayer, CAMediaTiming,
    CAMediaTimingFunction, CAShapeLayer, CATextLayer, CATransaction, kCAAlignmentCenter,
    kCAFillModeBackwards, kCAMediaTimingFunctionLinear,
};
use parking_lot::Mutex;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::playhead::{GlideStep, PlayheadTarget, compute_playhead_target, samples_ahead};
use super::{
    AutomatedLook, DigitStyle, FaderStyle, KnobStyle, LaneGeometry, LanePath, LIVE_TICK_SECS,
    MeterSlot, MeterSource, OVERLAY_TICK_SECS, OverlayLayout, OverlayRect, OverlayStyle, OverlayTick,
    PreviewPlayhead,
};
use automated::*;
use digits::*;
use layers::*;
use live::*;
use meters::*;
use playhead::*;
use plugin_windows::*;
use scopes::*;

struct OverlayInner {
    self_weak: Weak<RefCell<OverlayInner>>,
    timer: Option<Retained<NSTimer>>,
    /// The clock of `live`. Runs while any of it shows.
    live_timer: Option<Retained<NSTimer>>,
    parent_layer: Retained<CALayer>,
    _window: Retained<NSWindow>,
    root: Retained<CALayer>,
    root_hidden: bool,
    root_frame: Option<CGRect>,
    /// Cutout and root size the present mask was made for.
    masked: (OverlayRect, CGSize),

    arrangement: PlayheadLane,
    detail: PlayheadLane,
    automated: AutomatedControls,
    time: Readout,
    bars: Readout,
    live: LiveViews,
    preview: PreviewLane,

    linear: Retained<CAMediaTimingFunction>,
    /// Pixels per point.
    scale: f64,
    /// For the mask, of which only the shape counts.
    opaque: CFRetained<CGColor>,
    tracker: PlayheadTracker,
    was_playing: bool,
    live_active: bool,
    monitoring_active: bool,
    wake_grace_until: Option<Instant>,
    pending_start_sample: Option<u64>,
    /// Playback starts at `pending_start_sample` only after the count-in.
    pending_count_in: bool,
    pending_stop_sample: Option<u64>,
    stop_at_sample: Option<u64>,
    initial_glide_active: bool,
    layout_dirty: bool,
    layout: OverlayLayout,

    transport: Arc<SharedTransport>,
    ticks: Arc<AtomicU64>,
    commits: Arc<AtomicU64>,
    ui_tick_tx: Option<async_channel::Sender<OverlayTick>>,
    shutdown: Arc<AtomicBool>,
}

/// macOS Core Animation overlay hosting independent 8 Hz playheads and digital counters,
/// and live views such as meters at [`LIVE_TICK_SECS`], above `GPUIView`.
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
        scopes: Arc<Scopes>,
        style: &OverlayStyle,
        ticks: Arc<AtomicU64>,
        commits: Arc<AtomicU64>,
        ui_tick_tx: Option<async_channel::Sender<OverlayTick>>,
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
        let time_atlas = DigitAtlas::new(scale, &style.time);
        let bars_atlas = DigitAtlas::new(scale, &style.bars);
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
        let playhead = cg_color(style.playhead);
        let arrangement = PlayheadLane::new(&root, &playhead, style.playhead_w, Some(style.playhead_cap));
        let detail = PlayheadLane::new(&root, &playhead, style.playhead_w, None);
        let time = Readout::new(&root, TIME_SLOTS, time_atlas);
        let bars = Readout::new(&root, BARS_SLOTS, bars_atlas);
        let automated = AutomatedControls::new(&root, style);
        let mut live = LiveViews(vec![
            Box::new(Meters::new(&root, style, meters)),
            Box::new(DeviceScopes::new(&root, style, scopes)),
        ]);
        if let Some(tx) = &ui_tick_tx {
            live.0.push(Box::new(PluginWindows::new(tx.clone())));
        }
        let preview = PreviewLane::new(&root, &cg_color(style.preview_playhead), style.playhead_w);

        let shutdown = Arc::new(AtomicBool::new(false));
        let inner = Rc::new_cyclic(|weak| {
            RefCell::new(OverlayInner {
                self_weak: weak.clone(),
                timer: None,
                live_timer: None,
                parent_layer,
                _window: ns_window,
                root,
                root_hidden: true,
                root_frame: Some(p_bounds),
                masked: (OverlayRect::default(), p_bounds.size),
                arrangement,
                detail,
                automated,
                time,
                bars,
                live,
                preview,
                linear,
                scale,
                opaque: playhead,
                tracker: PlayheadTracker::new(),
                was_playing: false,
                live_active: false,
                monitoring_active: false,
                wake_grace_until: None,
                pending_start_sample: None,
                pending_count_in: false,
                pending_stop_sample: None,
                stop_at_sample: None,
                initial_glide_active: false,
                layout_dirty: true,
                layout: OverlayLayout::default(),
                transport,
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
            guard.pending_count_in = counting_in;
            guard.pending_stop_sample = None;
            guard.stop_at_sample = stop_at_sample;
            guard.initial_glide_active = false;
            guard.stop_timers();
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
                guard.stop_timers();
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
    fn ensure_timers(&mut self) {
        if self.shutdown.load(Ordering::Acquire) {
            return;
        }
        if self.timer.is_none() {
            self.timer = Some(self.start_timer(OVERLAY_TICK_SECS, |inner| inner.tick(false)));
        }
        if !self.live.is_in_view(&self.layout) {
            self.stop_live_timer();
        } else if self.live_timer.is_none() {
            self.live_timer = Some(self.start_timer(LIVE_TICK_SECS, Self::tick_live));
        }
    }

    fn start_timer(&self, secs: f64, tick: fn(&mut Self)) -> Retained<NSTimer> {
        let weak = self.self_weak.clone();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            if let Some(inner) = weak.upgrade() {
                if let Ok(mut guard) = inner.try_borrow_mut() {
                    tick(&mut guard);
                }
            }
        });
        let timer = unsafe {
            NSTimer::timerWithTimeInterval_repeats_block(secs, true, &block)
        };
        unsafe {
            let run_loop = NSRunLoop::mainRunLoop();
            run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        timer
    }

    fn stop_timers(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.invalidate();
        }
        self.stop_live_timer();
    }

    fn stop_live_timer(&mut self) {
        if let Some(timer) = self.live_timer.take() {
            timer.invalidate();
        }
    }

    fn tick_live(&mut self) {
        if self.shutdown.load(Ordering::Acquire) || self.layout.occluded {
            return;
        }
        self.live.read();
        let mut commit = Commit::new(&self.linear, self.scale);
        self.live.show(&self.layout, false, &mut commit);
        if commit.finish() {
            self.commits.fetch_add(1, Ordering::Relaxed);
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
        let playhead = PlayheadMove { target: &ph, keep_glide: false, cancel_glide: false };
        self.automated.update(&self.layout, Some(&playhead), &mut commit);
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

        // Only advance stats/live views when active, monitoring, in wake grace, or a layout update arrived.
        let active_now = is_playing
            || counting_in
            || is_recording
            || self.live_active
            || self.monitoring_active
            || in_grace;
        if !from_layout && !self.layout_dirty && !active_now {
            self.stop_timers();
            return;
        }

        if from_layout || active_now {
            self.live_active = self.live.read();
        }

        let keep_timer = !self.layout.occluded
            && (is_playing
                || counting_in
                || is_recording
                || self.live_active
                || self.monitoring_active
                || in_grace);
        if keep_timer {
            self.ensure_timers();
        } else {
            self.stop_timers();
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
        let is_about_to_play = self.pending_start_sample.is_some() && !self.pending_count_in;
        let is_automated = is_playing || auto_stop_reached || (use_pending && is_about_to_play);
        self.automated.update(layout, is_automated.then_some(&playhead), &mut commit);

        let mut codes = [0u8; TIME_SLOTS];
        format_time_codes(ph.current_secs, &mut codes);
        self.time.update(layout.time_rect, &codes, &mut commit);
        let mut codes = [0u8; BARS_SLOTS];
        let used = format_bars_codes(ph.current_beat, layout.beats_per_bar.max(1), &mut codes);
        self.bars.update(layout.bars_rect, &codes[..used], &mut commit);

        self.preview.update(layout.preview_clip, layout.preview, now, &mut commit);
        self.live.show(layout, from_layout, &mut commit);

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
                let _ = tx.try_send(OverlayTick::Playhead);
            }
        }
    }
}
