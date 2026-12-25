//! Core Animation overlay host for live plugin motion (macOS).
//!
//! A full retina `wgpu` present costs ~1 ms of CPU (8–10% at 60 Hz), so steady
//! playback must never trigger a `wgpu` present. Live playheads, stepped cells,
//! level meters, and throttled readouts run on sibling `CALayer`s above the
//! Metal layer (`zPosition` 8) driven by an 8 Hz `NSTimer` with preinstalled
//! linear `CABasicAnimation` actions so the compositor glides smoothly between
//! updates.
//!
//! Where a playhead goes is known in advance; how loud the sound will be is not.
//! What shows the sound as it is now, such as a meter, is drawn in
//! [`OverlaySource::tick_live`] at 60 Hz instead. Nearly all of that costs the same
//! however much is drawn, so everything live shares that one clock.
//!
//! Performance invariants preserved here:
//! - Sibling `CALayer` on the editor `NSView` at `zPosition = 8.0` (never a child window).
//! - `geometryFlipped = !parent.isGeometryFlipped()` (never derived from `view.isFlipped()`).
//! - Host `NSWindow` cached at attach (calling `view.window()` on ticks triggers KVO).
//! - `TICK = 1.0 / 8.0` (8 Hz `NSTimer` on `NSRunLoopCommonModes`); `LIVE_TICK` only while a source asks for it.
//! - Lazy `CATransaction` opened only on the first real property change in a tick.
//! - Preinstalled linear `CABasicAnimation` on `position` (lines). Bars step.
//! - Frames compared against stored `Option<CGRect>` slots (never `layer.frame()`).
//! - Frames snapped in points (`rect(scale, ...)`); never multiplied by backing scale.
//! - Text readouts rendered into cached `CGImage` bitmaps refreshed at most every 200 ms
//!   (never a live `CATextLayer`).

use nice_plug_iced::iced::window::Window;
use nice_plug_iced::iced::{PollSubNotifier, Rectangle};

use super::color::Color;

/// Style descriptor for a gliding playhead line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayLineStyle {
    pub width: f32,
    pub color: Color,
}

/// Style descriptor for a meter bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayBarStyle {
    pub color: Color,
    pub radius: f32,
    pub pad_y: f32,
}

/// Style descriptor for a stepped cell highlight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayCellStyle {
    pub color: Color,
    pub radius: f32,
    pub pad_y: f32,
}

/// Style descriptor for a cached bitmap text readout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayReadoutStyle {
    pub color: Color,
    pub font_size: f32,
}

/// Plugin-provided state machine that drives overlay layers at 8 Hz with zero
/// per-tick heap allocations.
pub trait OverlaySource: Send + 'static {
    fn tick(&mut self, ctx: &mut OverlayTick<'_>);

    /// Draw what shows the sound as it is now, such as a meter. Runs at 60 Hz while
    /// [`Self::tick`] asks for it with [`OverlayTick::set_live`], and after each `tick`.
    /// What it reads has to include anything that happened since the last time, such as
    /// a peak that falls slowly enough.
    fn tick_live(&mut self, ctx: &mut OverlayTick<'_>) {
        let _ = ctx;
    }
}

/// Zero-allocation command context passed to [`OverlaySource::tick`].
pub struct OverlayTick<'a> {
    #[cfg(target_os = "macos")]
    inner: &'a mut mac::EngineState,
    #[cfg(not(target_os = "macos"))]
    _marker: std::marker::PhantomData<&'a mut ()>,
    explicit_active: Option<bool>,
    live: bool,
    any_drawn: bool,
    repaint_requested: bool,
}

impl<'a> OverlayTick<'a> {
    #[cfg(target_os = "macos")]
    fn new(inner: &'a mut mac::EngineState) -> Self {
        Self {
            inner,
            explicit_active: None,
            live: false,
            any_drawn: false,
            repaint_requested: false,
        }
    }

    /// Look up the most recently recorded layout bounds for `slot_id`.
    #[inline]
    pub fn bounds(&self, slot_id: u32) -> Option<Rectangle> {
        #[cfg(target_os = "macos")]
        {
            self.inner.bounds_for(slot_id)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = slot_id;
            None
        }
    }

    /// Explicitly control whether the 8 Hz Core Animation timer should stay
    /// running. When unset, the timer stays active if any layer was drawn in
    /// this tick and stops automatically when idle.
    #[inline]
    pub fn set_active(&mut self, active: bool) {
        self.explicit_active = Some(active);
    }

    /// Run [`OverlaySource::tick_live`] until the next tick, as long as the overlay is
    /// active. Off unless each tick turns it on.
    #[inline]
    pub fn set_live(&mut self, live: bool) {
        self.live = live;
    }

    /// Ask iced for a repaint after this tick finishes.
    #[inline]
    pub fn request_repaint(&mut self) {
        self.repaint_requested = true;
    }

    /// Place or glide a playhead line. Forward motion glides across the tick;
    /// `snap = true` or a backwards jump (loop wrap) snaps immediately.
    #[inline]
    pub fn glide_line(&mut self, id: u32, rect: Rectangle, color: Color, snap: bool) {
        self.any_drawn = true;
        #[cfg(target_os = "macos")]
        self.inner.glide_line(id, rect, color, snap);
        #[cfg(not(target_os = "macos"))]
        let _ = (id, rect, color, snap);
    }

    /// Start a new hit at `from` and glide linearly to `to` without animating
    /// from any previous position.
    #[inline]
    pub fn glide_line_from(&mut self, id: u32, from: Rectangle, to: Rectangle, color: Color) {
        self.any_drawn = true;
        #[cfg(target_os = "macos")]
        self.inner.glide_line_from(id, from, to, color);
        #[cfg(not(target_os = "macos"))]
        let _ = (id, from, to, color);
    }

    /// Place a stepped highlight cell (no glide animation).
    #[inline]
    pub fn step_cell(&mut self, id: u32, rect: Rectangle, radius: f32, color: Color) {
        self.any_drawn = true;
        #[cfg(target_os = "macos")]
        self.inner.step_cell(id, rect, radius, color);
        #[cfg(not(target_os = "macos"))]
        let _ = (id, rect, radius, color);
    }

    /// Place a bar at once. For a level, call this from [`OverlaySource::tick_live`].
    #[inline]
    pub fn bar(&mut self, id: u32, rect: Rectangle, radius: f32, color: Color) {
        self.any_drawn = true;
        #[cfg(target_os = "macos")]
        self.inner.bar(id, rect, radius, color);
        #[cfg(not(target_os = "macos"))]
        let _ = (id, rect, radius, color);
    }

    /// Place a cached `CGImage` text readout, re-typesetting at most every
    /// 200 ms and caching bitmaps by `text_key`.
    #[inline]
    pub fn label(
        &mut self,
        id: u32,
        rect: Rectangle,
        text_key: i32,
        text: &str,
        color: Color,
        font_size: f32,
    ) {
        self.any_drawn = true;
        #[cfg(target_os = "macos")]
        self.inner.label(id, rect, text_key, text, color, font_size);
        #[cfg(not(target_os = "macos"))]
        let _ = (id, rect, text_key, text, color, font_size);
    }

    /// Hide the overlay layer `id` if it is currently visible.
    #[inline]
    pub fn hide(&mut self, id: u32) {
        #[cfg(target_os = "macos")]
        self.inner.hide(id);
        #[cfg(not(target_os = "macos"))]
        let _ = id;
    }
}

/// Stash the overlay source and repaint notifier until [`attach`] runs once the
/// native window handle exists.
pub fn prepare(source: Box<dyn OverlaySource>, repaint: PollSubNotifier, on_tick: Option<fn()>) {
    #[cfg(target_os = "macos")]
    mac::prepare(source, repaint, on_tick);
    #[cfg(not(target_os = "macos"))]
    let _ = (source, repaint, on_tick);
}

/// Attach the Core Animation overlay to `window`.
pub fn attach(window: &dyn Window) {
    #[cfg(target_os = "macos")]
    mac::attach(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// Returns `true` when the native overlay is attached and handling live motion.
/// Always returns `false` on non-macOS targets.
pub fn ready() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::ready()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Clear recorded widget bounds at the start of an iced draw pass.
pub fn begin_frame() {
    #[cfg(target_os = "macos")]
    mac::begin_frame();
}

/// Record layout bounds for `slot_id` during an iced draw pass so the overlay
/// source can query them via [`OverlayTick::bounds`].
pub fn note_bounds(slot_id: u32, bounds: Rectangle) {
    #[cfg(target_os = "macos")]
    mac::note_bounds(slot_id, bounds);
    #[cfg(not(target_os = "macos"))]
    let _ = (slot_id, bounds);
}

/// Push the latest frame's recorded bounds to the overlay engine and reconcile
/// immediately.
pub fn sync() {
    #[cfg(target_os = "macos")]
    mac::sync();
}

/// Tear down the overlay engine, invalidating its timer and removing its root
/// layer.
pub fn shutdown() {
    #[cfg(target_os = "macos")]
    mac::shutdown();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ptr::{NonNull, null_mut};
    use std::time::{Duration, Instant};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2_app_kit::{NSView, NSWindow};
    use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext,
        CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    };
    use objc2_foundation::{
        NSDictionary, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, NSValue, ns_string,
    };
    use objc2_quartz_core::{
        CAAction, CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CATextLayer,
        CATransaction, kCAAlignmentCenter, kCAGravityCenter, kCAMediaTimingFunctionLinear,
    };
    use raw_window_handle::RawWindowHandle;

    use super::{Color, OverlaySource, OverlayTick, PollSubNotifier, Rectangle, Window};

    /// Above the Metal sublayer wgpu inserts at z 0.
    const ABOVE_METAL: f64 = 8.0;
    /// Playhead commits per second. Eight is enough to follow a step and stays
    /// within the playback CPU budget.
    const TICK: f64 = 1.0 / 8.0;
    /// For what shows the sound as it is now. It is as late as this is long.
    const LIVE_TICK: f64 = 1.0 / 60.0;
    /// The text bitmap is typeset from scratch. Cap it so a noisy readout
    /// cannot re-typeset on every tick.
    const LABEL_INTERVAL: Duration = Duration::from_millis(200);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LayerKind {
        GlideLine,
        StepCell,
        Bar,
        Label,
    }

    struct LabelCache {
        last_key: i32,
        last_at: Option<Instant>,
        font_size: f32,
        color: Color,
        images: HashMap<i32, CFRetained<CGImage>>,
    }

    impl LabelCache {
        fn new(font_size: f32, color: Color) -> Self {
            Self {
                last_key: i32::MAX,
                last_at: None,
                font_size,
                color,
                images: HashMap::new(),
            }
        }

        fn invalidate(&mut self) {
            self.images.clear();
            self.last_key = i32::MAX;
        }
    }

    struct SlotLayer {
        kind: LayerKind,
        layer: Retained<CALayer>,
        slot: Option<CGRect>,
        color: Color,
        radius: f32,
        label: Option<LabelCache>,
    }

    pub(super) struct EngineState {
        repaint: PollSubNotifier,
        on_tick: Option<fn()>,
        /// Cached so a tick never calls `-[NSView window]`, which registers a
        /// KVO dependency on every call.
        host: Retained<NSWindow>,
        root: Retained<CALayer>,
        layers: HashMap<u32, SlotLayer>,
        timer: Option<Retained<NSTimer>>,
        live_timer: Option<Retained<NSTimer>>,
        active: bool,
        bounds: Vec<(u32, Rectangle)>,
        /// Points per physical pixel. Frames are snapped to this grid so a
        /// playhead that crawls by a fraction of a point does not commit.
        scale: f64,
        /// Cached linear timing function so ticks never allocate one.
        linear: Retained<CAMediaTimingFunction>,
        /// A transaction is open. Commit it at the end of the tick, and only
        /// if a layer property actually changed.
        batch: bool,
        root_at: Option<CGRect>,
    }

    struct Engine {
        source: Box<dyn OverlaySource>,
        state: EngineState,
    }

    impl Drop for EngineState {
        fn drop(&mut self) {
            self.stop_timers();
            self.root.removeFromSuperlayer();
        }
    }

    struct Pending {
        source: Box<dyn OverlaySource>,
        repaint: PollSubNotifier,
        on_tick: Option<fn()>,
    }

    thread_local! {
        static FRAME: RefCell<Vec<(u32, Rectangle)>> = const { RefCell::new(Vec::new()) };
        static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
        static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    }

    pub(super) fn prepare(
        source: Box<dyn OverlaySource>,
        repaint: PollSubNotifier,
        on_tick: Option<fn()>,
    ) {
        PENDING.with(|slot| {
            *slot.borrow_mut() = Some(Pending {
                source,
                repaint,
                on_tick,
            });
        });
    }

    pub(super) fn attach(window: &dyn Window) {
        if ready() {
            return;
        }
        let pending = PENDING.with(|slot| slot.borrow_mut().take());
        let Some(pending) = pending else {
            return;
        };
        let Some(view) = ns_view(window) else {
            return;
        };
        view.setWantsLayer(true);
        let Some(parent) = view.layer() else {
            return;
        };
        let Some(state) = EngineState::new(pending.repaint, pending.on_tick, view, &parent) else {
            return;
        };
        ENGINE.with(|slot| {
            *slot.borrow_mut() = Some(Engine {
                source: pending.source,
                state,
            });
        });
        // The picture already painted may have fallback marks baked in. One
        // more present drops them now that `ready()` is true.
        wake();
    }

    fn ns_view(window: &dyn Window) -> Option<Retained<NSView>> {
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let ptr = appkit.ns_view.as_ptr().cast::<NSView>();
        // The handle's view stays alive for the window. This retain is the overlay's own.
        unsafe { Retained::retain(ptr) }
    }

    pub(super) fn ready() -> bool {
        ENGINE.with(|slot| slot.borrow().is_some())
    }

    pub(super) fn begin_frame() {
        FRAME.with(|slot| slot.borrow_mut().clear());
    }

    pub(super) fn note_bounds(slot_id: u32, bounds: Rectangle) {
        FRAME.with(|slot| {
            let mut list = slot.borrow_mut();
            if let Some(entry) = list.iter_mut().find(|(id, _)| *id == slot_id) {
                entry.1 = bounds;
            } else {
                list.push((slot_id, bounds));
            }
        });
    }

    pub(super) fn sync() {
        let wake_needed = ENGINE.with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            let Some(engine) = slot.as_mut() else {
                return false;
            };
            FRAME.with(|frame| {
                engine.state.bounds.clone_from(&frame.borrow());
            });
            engine.reconcile()
        });
        if wake_needed {
            wake();
        }
    }

    pub(super) fn shutdown() {
        PENDING.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                slot.take();
            }
        });
        ENGINE.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                slot.take();
            }
        });
    }

    fn wake() {
        ENGINE.with(|slot| {
            let Ok(slot) = slot.try_borrow() else {
                return;
            };
            if let Some(engine) = slot.as_ref() {
                super::super::shell::request_repaint(&engine.state.repaint);
            }
        });
    }

    fn on_tick() {
        let (wake_needed, cb) = ENGINE.with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return (false, None);
            };
            let Some(engine) = slot.as_mut() else {
                return (false, None);
            };
            let wake_needed = engine.reconcile();
            (wake_needed, engine.state.on_tick)
        });
        if wake_needed {
            wake();
        }
        if let Some(cb) = cb {
            cb();
        }
    }

    fn on_live_tick() {
        let wake_needed = ENGINE.with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            slot.as_mut().is_some_and(Engine::tick_live)
        });
        if wake_needed {
            wake();
        }
    }

    impl Engine {
        fn tick_live(&mut self) -> bool {
            let mut ctx = OverlayTick::new(&mut self.state);
            self.source.tick_live(&mut ctx);
            let repaint_requested = ctx.repaint_requested;
            self.state.commit();
            repaint_requested
        }

        fn reconcile(&mut self) -> bool {
            self.state.fit_root();
            let (active, live, repaint_requested) = {
                let mut ctx = OverlayTick::new(&mut self.state);
                self.source.tick(&mut ctx);
                if ctx.live {
                    self.source.tick_live(&mut ctx);
                }
                (
                    ctx.explicit_active.unwrap_or(ctx.any_drawn),
                    ctx.live,
                    ctx.repaint_requested,
                )
            };
            let crossed = active != self.state.active;
            self.state.active = active;
            if active {
                self.state.ensure_timers(live);
            } else {
                self.state.hide_all();
                self.state.stop_timers();
            }
            self.state.commit();
            crossed || repaint_requested
        }
    }

    impl EngineState {
        fn new(
            repaint: PollSubNotifier,
            on_tick: Option<fn()>,
            view: Retained<NSView>,
            parent: &CALayer,
        ) -> Option<Self> {
            let host = view.window()?;
            let root = CALayer::new();
            // AppKit flips the view's own layer to match `isFlipped`, so this
            // root's frame is already y-down. Leave it unflipped when the parent
            // is already flipped.
            root.setGeometryFlipped(!parent.isGeometryFlipped());
            root.setOpaque(false);
            root.setZPosition(ABOVE_METAL);
            parent.addSublayer(&root);
            root.setFrame(parent.bounds());
            let scale = host.backingScaleFactor();
            let linear =
                CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionLinear });

            Some(Self {
                repaint,
                on_tick,
                host,
                root,
                layers: HashMap::new(),
                timer: None,
                live_timer: None,
                active: false,
                bounds: Vec::new(),
                scale,
                linear,
                batch: false,
                root_at: None,
            })
        }

        pub(super) fn bounds_for(&self, slot_id: u32) -> Option<Rectangle> {
            self.bounds
                .iter()
                .find(|(id, _)| *id == slot_id)
                .map(|(_, rect)| *rect)
        }

        fn ensure_timers(&mut self, live: bool) {
            self.timer.get_or_insert_with(|| start_timer(TICK, on_tick));
            if live {
                self.live_timer.get_or_insert_with(|| start_timer(LIVE_TICK, on_live_tick));
            } else {
                stop_timer(&mut self.live_timer);
            }
        }

        fn stop_timers(&mut self) {
            stop_timer(&mut self.timer);
            stop_timer(&mut self.live_timer);
        }

        /// End the transaction of a tick, if anything changed in it.
        fn commit(&mut self) {
            if self.batch {
                CATransaction::commit();
                self.batch = false;
            }
        }

        fn fit_root(&mut self) {
            let Some(parent) = self.root.superlayer() else {
                return;
            };
            let bounds = parent.bounds();
            if self.root_at == Some(bounds) {
                return;
            }
            begin_batch(&mut self.batch, &self.linear);
            CATransaction::setDisableActions(true);
            self.root.setFrame(bounds);
            CATransaction::setDisableActions(false);
            self.root_at = Some(bounds);
            let scale = self.host.backingScaleFactor();
            if (scale - self.scale).abs() > 0.01 {
                self.scale = scale;
                // Bitmaps were drawn at the old scale.
                for slot in self.layers.values_mut() {
                    if let Some(label) = slot.label.as_mut() {
                        label.invalidate();
                    }
                }
            }
        }

        fn hide_all(&mut self) {
            for entry in self.layers.values_mut() {
                conceal(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot);
            }
        }

        pub(super) fn hide(&mut self, id: u32) {
            if let Some(entry) = self.layers.get_mut(&id) {
                conceal(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot);
            }
        }

        fn ensure_slot(
            &mut self,
            id: u32,
            kind: LayerKind,
            color: Color,
            radius: f32,
            font_size: f32,
        ) {
            let needs_create = match self.layers.get(&id) {
                Some(entry) => entry.kind != kind,
                None => true,
            };
            if needs_create {
                if let Some(old) = self.layers.remove(&id) {
                    old.layer.removeFromSuperlayer();
                }
                let layer = CALayer::new();
                layer.setHidden(true);
                match kind {
                    LayerKind::StepCell => {
                        paint(&layer, color);
                        layer.setCornerRadius(radius as f64);
                        layer.setZPosition(0.0);
                    }
                    LayerKind::Bar => {
                        paint(&layer, color);
                        layer.setCornerRadius(radius as f64);
                        layer.setMasksToBounds(true);
                        layer.setZPosition(1.0);
                    }
                    LayerKind::GlideLine => {
                        paint(&layer, color);
                        install_glide(&layer);
                        layer.setZPosition(2.0);
                    }
                    LayerKind::Label => {
                        // Plain layer holding a cached CGImage bitmap. CATextLayer
                        // re-typesets on commits even when the string is unchanged.
                        unsafe { layer.setContentsGravity(kCAGravityCenter) };
                        layer.setContentsScale(self.scale);
                        layer.setZPosition(3.0);
                    }
                }
                self.root.addSublayer(&layer);
                let label = if kind == LayerKind::Label {
                    Some(LabelCache::new(font_size, color))
                } else {
                    None
                };
                self.layers.insert(
                    id,
                    SlotLayer {
                        kind,
                        layer,
                        slot: None,
                        color,
                        radius,
                        label,
                    },
                );
            } else if let Some(entry) = self.layers.get_mut(&id)
                && kind != LayerKind::Label
            {
                if entry.color != color {
                    begin_batch(&mut self.batch, &self.linear);
                    CATransaction::setDisableActions(true);
                    paint(&entry.layer, color);
                    CATransaction::setDisableActions(false);
                    entry.color = color;
                }
                if (entry.radius - radius).abs() > 0.01 {
                    begin_batch(&mut self.batch, &self.linear);
                    CATransaction::setDisableActions(true);
                    entry.layer.setCornerRadius(radius as f64);
                    CATransaction::setDisableActions(false);
                    entry.radius = radius;
                }
            }
        }

        pub(super) fn glide_line(
            &mut self,
            id: u32,
            bounds: Rectangle,
            color: Color,
            snap: bool,
        ) {
            self.ensure_slot(id, LayerKind::GlideLine, color, 0.0, 0.0);
            let frame = rect(self.scale, bounds.x, bounds.y, bounds.width, bounds.height);
            let Some(entry) = self.layers.get_mut(&id) else {
                return;
            };
            if snap {
                place_snap(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot, frame);
            } else {
                place_glide(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot, frame);
            }
        }

        pub(super) fn glide_line_from(
            &mut self,
            id: u32,
            from: Rectangle,
            to: Rectangle,
            color: Color,
        ) {
            self.ensure_slot(id, LayerKind::GlideLine, color, 0.0, 0.0);
            let start = rect(self.scale, from.x, from.y, from.width, from.height);
            let frame = rect(self.scale, to.x, to.y, to.width, to.height);
            let Some(entry) = self.layers.get_mut(&id) else {
                return;
            };
            place_from(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot, start, frame);
        }

        pub(super) fn step_cell(
            &mut self,
            id: u32,
            bounds: Rectangle,
            radius: f32,
            color: Color,
        ) {
            self.ensure_slot(id, LayerKind::StepCell, color, radius, 0.0);
            let frame = rect(self.scale, bounds.x, bounds.y, bounds.width, bounds.height);
            let Some(entry) = self.layers.get_mut(&id) else {
                return;
            };
            place(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot, frame);
        }

        pub(super) fn bar(&mut self, id: u32, bounds: Rectangle, radius: f32, color: Color) {
            if bounds.width < 0.5 || bounds.height < 0.5 {
                self.hide(id);
                return;
            }
            self.ensure_slot(id, LayerKind::Bar, color, radius, 0.0);
            let frame = rect(self.scale, bounds.x, bounds.y, bounds.width, bounds.height);
            let Some(entry) = self.layers.get_mut(&id) else {
                return;
            };
            place(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot, frame);
        }

        pub(super) fn label(
            &mut self,
            id: u32,
            bounds: Rectangle,
            text_key: i32,
            text: &str,
            color: Color,
            font_size: f32,
        ) {
            self.ensure_slot(id, LayerKind::Label, color, 0.0, font_size);
            let scale = self.scale;
            let frame = rect(scale, bounds.x, bounds.y, bounds.width, bounds.height);
            let Some(entry) = self.layers.get_mut(&id) else {
                return;
            };
            if let Some(cache) = entry.label.as_mut() {
                if cache.color != color || (cache.font_size - font_size).abs() > 0.01 {
                    cache.color = color;
                    cache.font_size = font_size;
                    cache.invalidate();
                }
                let due = cache
                    .last_at
                    .map(|at| at.elapsed() >= LABEL_INTERVAL)
                    .unwrap_or(true);
                if cache.last_key != text_key && due {
                    cache.last_key = text_key;
                    cache.last_at = Some(Instant::now());
                    begin_batch(&mut self.batch, &self.linear);
                    CATransaction::setDisableActions(true);
                    let points_w = bounds.width.ceil().max(1.0) as f64;
                    let points_h = (font_size * 1.3).ceil().max(bounds.height.ceil()).max(1.0)
                        as f64;
                    show_readout(
                        &mut cache.images,
                        &entry.layer,
                        text_key,
                        text,
                        color,
                        font_size as f64,
                        points_w,
                        points_h,
                        scale,
                    );
                    CATransaction::setDisableActions(false);
                }
            }
            place(&mut self.batch, &self.linear, &entry.layer, &mut entry.slot, frame);
        }
    }

    fn start_timer(secs: f64, tick: fn()) -> Retained<NSTimer> {
        // The block is 'static and Send. It only touches main-thread state,
        // and the timer is scheduled on this thread's run loop.
        let block = RcBlock::new(move |_timer: NonNull<NSTimer>| tick());
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(secs, true, &block) };
        let mode = unsafe { NSRunLoopCommonModes };
        unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&timer, mode) };
        timer
    }

    fn stop_timer(timer: &mut Option<Retained<NSTimer>>) {
        if let Some(timer) = timer.take() {
            timer.invalidate();
        }
    }

    /// Open the tick's transaction on the first real change. An empty commit
    /// still walks the layer tree, which is what made a still frame expensive.
    fn begin_batch(batch: &mut bool, linear: &CAMediaTimingFunction) {
        if *batch {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(false);
        CATransaction::setAnimationDuration(TICK);
        CATransaction::setAnimationTimingFunction(Some(linear));
        *batch = true;
    }

    /// `slot` is the frame last sent to the layer. Comparing against
    /// `layer.frame()` does not work: the getter does not return that value.
    fn place(
        batch: &mut bool,
        linear: &CAMediaTimingFunction,
        layer: &CALayer,
        slot: &mut Option<CGRect>,
        frame: CGRect,
    ) {
        if *slot == Some(frame) {
            return;
        }
        begin_batch(batch, linear);
        CATransaction::setDisableActions(true);
        if slot.is_none() {
            layer.setHidden(false);
        }
        layer.setFrame(frame);
        CATransaction::setDisableActions(false);
        *slot = Some(frame);
    }

    /// Snap a playhead line immediately, cancelling any in-flight glide.
    fn place_snap(
        batch: &mut bool,
        linear: &CAMediaTimingFunction,
        layer: &CALayer,
        slot: &mut Option<CGRect>,
        frame: CGRect,
    ) {
        if *slot == Some(frame) {
            return;
        }
        begin_batch(batch, linear);
        CATransaction::setDisableActions(true);
        layer.removeAnimationForKey(ns_string!("position"));
        if slot.is_none() {
            layer.setHidden(false);
        }
        layer.setFrame(frame);
        CATransaction::setDisableActions(false);
        *slot = Some(frame);
    }

    /// Start a new hit at `start` and glide linearly to `frame`, without ever
    /// animating from a previous slice.
    fn place_from(
        batch: &mut bool,
        linear: &CAMediaTimingFunction,
        layer: &CALayer,
        slot: &mut Option<CGRect>,
        start: CGRect,
        frame: CGRect,
    ) {
        if frame.origin.x <= start.origin.x + 0.5 {
            place_snap(batch, linear, layer, slot, frame);
            return;
        }
        begin_batch(batch, linear);
        CATransaction::setDisableActions(true);
        let key = ns_string!("position");
        layer.removeAnimationForKey(key);
        if slot.is_none() {
            layer.setHidden(false);
        }
        layer.setFrame(frame);
        let animation = CABasicAnimation::animationWithKeyPath(Some(key));
        let from_val = unsafe { NSValue::valueWithPoint(rect_center(start)) };
        let to_val = unsafe { NSValue::valueWithPoint(rect_center(frame)) };
        unsafe {
            animation.setFromValue(Some(from_val.as_ref()));
            animation.setToValue(Some(to_val.as_ref()));
        }
        animation.setDuration(TICK);
        animation.setTimingFunction(Some(linear));
        layer.addAnimation_forKey(&animation, Some(key));
        CATransaction::setDisableActions(false);
        *slot = Some(frame);
    }

    fn rect_center(frame: CGRect) -> CGPoint {
        CGPoint::new(
            frame.origin.x + frame.size.width * 0.5,
            frame.origin.y + frame.size.height * 0.5,
        )
    }

    /// Move a playhead line. Forward motion glides across the tick. A loop
    /// wrap snaps, so the line does not travel backwards across the wave.
    fn place_glide(
        batch: &mut bool,
        linear: &CAMediaTimingFunction,
        layer: &CALayer,
        slot: &mut Option<CGRect>,
        frame: CGRect,
    ) {
        let forward = slot
            .map(|previous| frame.origin.x + 0.5 >= previous.origin.x)
            .unwrap_or(false);
        if !forward {
            place_snap(batch, linear, layer, slot, frame);
            return;
        }
        if *slot == Some(frame) {
            return;
        }
        begin_batch(batch, linear);
        CATransaction::setDisableActions(false);
        layer.setFrame(frame);
        *slot = Some(frame);
    }

    fn conceal(
        batch: &mut bool,
        linear: &CAMediaTimingFunction,
        layer: &CALayer,
        slot: &mut Option<CGRect>,
    ) {
        if slot.is_none() {
            return;
        }
        begin_batch(batch, linear);
        CATransaction::setDisableActions(true);
        layer.setHidden(true);
        CATransaction::setDisableActions(false);
        *slot = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn show_readout(
        cache: &mut HashMap<i32, CFRetained<CGImage>>,
        layer: &CALayer,
        key: i32,
        label: &str,
        color: Color,
        font_size: f64,
        points_w: f64,
        points_h: f64,
        scale: f64,
    ) {
        if !cache.contains_key(&key) {
            let Some(image) = readout_image(label, color, font_size, points_w, points_h, scale)
            else {
                return;
            };
            cache.insert(key, image);
        }
        let Some(image) = cache.get(&key) else {
            return;
        };
        // `contents` retains the image. CGImage is not an NSObject; Core
        // Animation accepts it as the layer contents anyway.
        let ptr = CFRetained::as_ptr(image);
        let object = unsafe { &*ptr.as_ptr().cast::<AnyObject>() };
        unsafe { layer.setContents(Some(object)) };
        layer.setContentsScale(scale);
    }

    fn readout_image(
        label: &str,
        color: Color,
        font_size: f64,
        points_w: f64,
        points_h: f64,
        scale: f64,
    ) -> Option<CFRetained<CGImage>> {
        let text = CATextLayer::layer();
        text.setFontSize(font_size);
        text.setAlignmentMode(unsafe { kCAAlignmentCenter });
        let ink = CGColor::new_generic_rgb(
            color.r as f64 / 255.0,
            color.g as f64 / 255.0,
            color.b as f64 / 255.0,
            color.a as f64 / 255.0,
        );
        text.setForegroundColor(Some(&ink));
        text.setContentsScale(scale);
        text.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(points_w, points_h)));
        let string = NSString::from_str(label);
        let object: &AnyObject = string.as_ref();
        unsafe { text.setString(Some(object)) };

        let px_w = (points_w * scale).ceil() as usize;
        let px_h = (points_h * scale).ceil() as usize;
        let space = CGColorSpace::new_device_rgb()?;
        let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        let ctx =
            unsafe { CGBitmapContextCreate(null_mut(), px_w, px_h, 8, 0, Some(&space), info) }?;
        // CATextLayer draws right-side up in a y-up context.
        CGContext::scale_ctm(Some(&ctx), scale, scale);
        text.renderInContext(&ctx);
        CGBitmapContextCreateImage(Some(&ctx))
    }

    fn paint(layer: &CALayer, color: Color) {
        let cg = CGColor::new_generic_rgb(
            color.r as f64 / 255.0,
            color.g as f64 / 255.0,
            color.b as f64 / 255.0,
            color.a as f64 / 255.0,
        );
        layer.setBackgroundColor(Some(&cg));
    }

    /// Snap frame coordinates to physical pixels in point units.
    fn rect(scale: f64, x: f32, y: f32, w: f32, h: f32) -> CGRect {
        let snap = |value: f32| {
            let pixels = value as f64 * scale;
            pixels.round() / scale
        };
        let pixel = 1.0 / scale;
        CGRect::new(
            CGPoint::new(snap(x), snap(y)),
            CGSize::new(snap(w).max(pixel), snap(h).max(pixel)),
        )
    }

    /// Position changes glide. Installed once so `setFrame` does not build a
    /// new implicit animation from the presentation layer on every tick.
    fn install_glide(layer: &CALayer) {
        install_glides(layer, &["position"]);
    }

    /// A bar grows from the left, so a width change also moves its center.
    /// Both properties glide together, or the left edge would step.
    fn install_glides(layer: &CALayer, paths: &[&str]) {
        let linear =
            CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionLinear });
        let animations: Vec<Retained<CABasicAnimation>> = paths
            .iter()
            .map(|path| {
                let animation =
                    CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(path)));
                animation.setDuration(TICK);
                animation.setTimingFunction(Some(&linear));
                animation
            })
            .collect();
        let keys: Vec<Retained<NSString>> =
            paths.iter().map(|path| NSString::from_str(path)).collect();
        let key_refs: Vec<&NSString> = keys.iter().map(|key| key.as_ref()).collect();
        let action_refs: Vec<&ProtocolObject<dyn CAAction>> = animations
            .iter()
            .map(|animation| ProtocolObject::from_ref(&**animation))
            .collect();
        let actions = NSDictionary::from_slices::<NSString>(&key_refs, &action_refs);
        layer.setActions(Some(&actions));
    }
}
