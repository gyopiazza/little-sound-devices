//! Playhead and meter, composited by Core Animation.
//!
//! A present of the iced picture is a full wgpu frame. Moving the playhead
//! that way holds a core at tens of percent. These layers move on their own,
//! so steady playback does not present.
//!
//! The layers are siblings of the Metal layer, above it. A separate window
//! was measured and cost more, steadily, than the walk it avoided.

use nice_plug_iced::iced::window::Window;
use nice_plug_iced::iced::{PollSubNotifier, Rectangle};

use crate::session::Shared;

pub(super) fn prepare(shared: Shared, repaint: PollSubNotifier) {
    #[cfg(target_os = "macos")]
    mac::prepare(shared, repaint);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (shared, repaint);
    }
}

pub(super) fn attach(window: &dyn Window) {
    #[cfg(target_os = "macos")]
    mac::attach(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

pub(super) fn ready() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::ready()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub(super) fn begin_frame() {
    #[cfg(target_os = "macos")]
    mac::begin_frame();
}

pub(super) fn note_wave(bounds: Rectangle) {
    #[cfg(target_os = "macos")]
    mac::note_wave(bounds);
    #[cfg(not(target_os = "macos"))]
    let _ = bounds;
}

pub(super) fn note_lane(bounds: Rectangle, steps: u16) {
    #[cfg(target_os = "macos")]
    mac::note_lane(bounds, steps);
    #[cfg(not(target_os = "macos"))]
    let _ = (bounds, steps);
}

pub(super) fn note_meter(bounds: Rectangle) {
    #[cfg(target_os = "macos")]
    mac::note_meter(bounds);
    #[cfg(not(target_os = "macos"))]
    let _ = bounds;
}

pub(super) fn sync() {
    #[cfg(target_os = "macos")]
    mac::sync();
}

pub(super) fn shutdown() {
    #[cfg(target_os = "macos")]
    mac::shutdown();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::ptr::{NonNull, null_mut};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSView, NSWindow};
    use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext,
        CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    };
    use objc2_foundation::{
        NSDictionary, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, NSValue,
    };
    use objc2_quartz_core::{
        CAAction, CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CATextLayer,
        CATransaction, kCAAlignmentCenter, kCAGravityCenter, kCAMediaTimingFunctionLinear,
    };
    use raw_window_handle::RawWindowHandle;

    use std::cell::RefCell;

    use super::{PollSubNotifier, Rectangle, Shared};
    use crate::editor::{
        LANE_CELL_RADIUS, LANE_PAD, LANE_PLAYHEAD, lane_cell_span, lane_color,
    };
    use crate::score::{LANES, Lane};
    use crate::session::{LanePlayhead, METER_ACTIVE};
    use crate::ui::{ACCENT, Color};

    /// Matches the compact meter readout size.
    const READOUT: f64 = 11.0;
    /// Above the Metal sublayer wgpu inserts at z 0.
    const ABOVE_METAL: f64 = 8.0;
    /// Playhead commits per second. Eight is enough to follow a step and was
    /// the rate that stayed under the playback CPU budget.
    const TICK: f64 = 1.0 / 8.0;
    /// The decibel bitmap is typeset from scratch. Cap it so a noisy meter
    /// cannot do that on every tick.
    const LABEL_INTERVAL: Duration = Duration::from_millis(200);

    #[derive(Clone, Copy)]
    struct Bounds {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    }

    impl From<Rectangle> for Bounds {
        fn from(bounds: Rectangle) -> Self {
            Self {
                x: bounds.x,
                y: bounds.y,
                w: bounds.width,
                h: bounds.height,
            }
        }
    }

    #[derive(Clone, Copy)]
    struct LaneMark {
        bounds: Bounds,
        steps: u16,
    }

    #[derive(Clone)]
    struct Geom {
        waves: Vec<Bounds>,
        lanes: Vec<LaneMark>,
        meter: Option<Bounds>,
    }

    impl Geom {
        fn new() -> Self {
            Self {
                waves: Vec::new(),
                lanes: Vec::new(),
                meter: None,
            }
        }

        fn clear(&mut self) {
            self.waves.clear();
            self.lanes.clear();
            self.meter = None;
        }
    }

    struct Engine {
        shared: Shared,
        repaint: PollSubNotifier,
        /// Cached so a tick never calls `-[NSView window]`, which registers a
        /// KVO dependency on every call.
        host: Retained<NSWindow>,
        /// Local monitor that consumes standalone Spacebar `keyDown:` events
        /// before AppKit reaches `NSWindow` and triggers `NSBeep()`.
        key_monitor: Option<Retained<AnyObject>>,
        root: Retained<CALayer>,
        cursors: [Retained<CALayer>; LANES],
        lane_fill: Vec<Retained<CALayer>>,
        meter_bar: Retained<CALayer>,
        meter_text: Retained<CALayer>,
        timer: Option<Retained<NSTimer>>,
        hot: bool,
        tenth: i16,
        label_at: Option<Instant>,
        /// Decibel bitmaps keyed by tenth. A value that comes back does not
        /// typeset again.
        labels: HashMap<i16, CFRetained<CGImage>>,
        geom: Geom,
        /// Points per physical pixel. Frames are snapped to this grid so a
        /// playhead that crawls by a fraction of a point does not commit.
        scale: f64,
        /// A transaction is open. Commit it at the end of the tick, and only
        /// if a layer property actually changed.
        batch: bool,
        root_at: Option<CGRect>,
        cursor_at: [Option<CGRect>; LANES],
        cursor_hit: [u32; LANES],
        lane_fill_at: Vec<Option<CGRect>>,
        meter_bar_at: Option<CGRect>,
        meter_text_at: Option<CGRect>,
    }

    impl Drop for Engine {
        fn drop(&mut self) {
            if let Some(monitor) = self.key_monitor.take() {
                unsafe { NSEvent::removeMonitor(&monitor) };
            }
            self.stop_timer();
            self.root.removeFromSuperlayer();
        }
    }

    thread_local! {
        static FRAME: RefCell<Geom> = RefCell::new(Geom::new());
        static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    }

    pub(super) fn prepare(shared: Shared, repaint: PollSubNotifier) {
        // Stashed until `attach`. The boot task runs before the view exists.
        PENDING.with(|slot| {
            *slot.borrow_mut() = Some(Pending { shared, repaint });
        });
    }

    struct Pending {
        shared: Shared,
        repaint: PollSubNotifier,
    }

    thread_local! {
        static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    }

    pub(super) fn attach(window: &dyn super::Window) {
        if ready() {
            return;
        }
        let pending = PENDING.with(|slot| slot.borrow_mut().take());
        let Some(pending) = pending else {
            return;
        };
        let Some(view) = ns_view(window) else {
            eprintln!("sonomori: playhead overlay found no view");
            return;
        };
        view.setWantsLayer(true);
        let Some(parent) = view.layer() else {
            eprintln!("sonomori: playhead overlay found no layer");
            return;
        };
        let Some(engine) = Engine::new(pending.shared, pending.repaint, view, &parent) else {
            eprintln!("sonomori: playhead overlay found no window");
            return;
        };
        ENGINE.with(|slot| *slot.borrow_mut() = Some(engine));
        // The picture already painted may have a bar baked in. One more present
        // drops it, now that `ready` is true.
        wake();
    }

    fn ns_view(window: &dyn super::Window) -> Option<Retained<NSView>> {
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

    pub(super) fn note_wave(bounds: Rectangle) {
        FRAME.with(|slot| slot.borrow_mut().waves.push(bounds.into()));
    }

    pub(super) fn note_lane(bounds: Rectangle, steps: u16) {
        FRAME.with(|slot| {
            slot.borrow_mut().lanes.push(LaneMark {
                bounds: bounds.into(),
                steps,
            });
        });
    }

    pub(super) fn note_meter(bounds: Rectangle) {
        FRAME.with(|slot| slot.borrow_mut().meter = Some(bounds.into()));
    }

    pub(super) fn sync() {
        let crossed = ENGINE.with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            let Some(engine) = slot.as_mut() else {
                return false;
            };
            FRAME.with(|frame| engine.geom = frame.borrow().clone());
            engine.reconcile()
        });
        if crossed {
            wake();
        }
    }

    pub(super) fn shutdown() {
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
                engine.repaint.notify();
            }
        });
    }

    fn on_tick() {
        let crossed = ENGINE.with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            let Some(engine) = slot.as_mut() else {
                return false;
            };
            engine.reconcile()
        });
        if crossed {
            wake();
        }
        super::super::note_overlay();
    }

    impl Engine {
        fn new(
            shared: Shared,
            repaint: PollSubNotifier,
            view: Retained<NSView>,
            parent: &CALayer,
        ) -> Option<Self> {
            let host = view.window()?;
            let root = CALayer::new();
            // AppKit flips the view's own layer to match `isFlipped`, so this
            // root's frame is already y-down. Flipping the root as well mirrors
            // its children: the meter draws at the top and the wave cursors
            // draw on the knobs. Leave it unflipped when the parent is flipped.
            root.setGeometryFlipped(!parent.isGeometryFlipped());
            root.setOpaque(false);
            root.setZPosition(ABOVE_METAL);
            parent.addSublayer(&root);

            let cursors = Lane::ALL.map(|lane| {
                let layer = CALayer::new();
                paint(&layer, lane_color(lane));
                install_glide(&layer);
                layer.setHidden(true);
                root.addSublayer(&layer);
                layer
            });

            let meter_bar = CALayer::new();
            paint(&meter_bar, ACCENT);
            meter_bar.setCornerRadius(3.0);
            meter_bar.setMasksToBounds(true);
            // Width and center glide together, same tick as the playhead lines.
            install_meter_glide(&meter_bar);
            meter_bar.setHidden(true);
            root.addSublayer(&meter_bar);

            // A plain layer holding a bitmap. CATextLayer redraws its
            // typesetter on commits even when the string is unchanged.
            let meter_text = CALayer::new();
            unsafe { meter_text.setContentsGravity(kCAGravityCenter) };
            meter_text.setContentsScale(host.backingScaleFactor());
            meter_text.setHidden(true);
            root.addSublayer(&meter_text);

            root.setFrame(parent.bounds());
            let scale = host.backingScaleFactor();

            let host_ptr = Retained::as_ptr(&host) as usize;
            let key_shared = shared.clone();
            let key_repaint = repaint.clone();
            let key_block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| -> *mut NSEvent {
                const VK_SPACE: u16 = 49;
                let event = unsafe { event_ptr.as_ref() };
                let disallowed = NSEventModifierFlags::Command
                    | NSEventModifierFlags::Control
                    | NSEventModifierFlags::Option
                    | NSEventModifierFlags::Shift;
                if key_shared.standalone.load(Ordering::Relaxed)
                    && event.keyCode() == VK_SPACE
                    && !event.modifierFlags().intersects(disallowed)
                    && MainThreadMarker::new()
                        .and_then(|mtm| event.window(mtm))
                        .is_some_and(|win| Retained::as_ptr(&win) as usize == host_ptr)
                {
                    if !event.isARepeat() {
                        key_shared.request_space_toggle();
                        key_repaint.notify();
                    }
                    return null_mut();
                }
                event_ptr.as_ptr()
            });
            let key_monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::KeyDown,
                    &key_block,
                )
            };

            Some(Self {
                shared,
                repaint,
                host,
                key_monitor,
                root,
                cursors,
                lane_fill: Vec::new(),
                meter_bar,
                meter_text,
                timer: None,
                hot: false,
                tenth: i16::MAX,
                label_at: None,
                labels: HashMap::new(),
                geom: Geom::new(),
                scale,
                batch: false,
                root_at: None,
                cursor_at: [None; LANES],
                cursor_hit: [0; LANES],
                lane_fill_at: Vec::new(),
                meter_bar_at: None,
                meter_text_at: None,
            })
        }

        fn reconcile(&mut self) -> bool {
            let hot = self.shared.playing.load(Ordering::Relaxed)
                || self.shared.meter.load(Ordering::Relaxed) >= METER_ACTIVE;
            let crossed = hot != self.hot;
            self.hot = hot;
            if hot {
                self.ensure_timer();
                self.layout();
            } else {
                self.hide();
                self.stop_timer();
            }
            if self.batch {
                CATransaction::commit();
                self.batch = false;
            }
            crossed
        }

        fn ensure_timer(&mut self) {
            if self.timer.is_some() {
                return;
            }
            // The block is 'static and Send. It only touches main-thread state,
            // and the timer is scheduled on this thread's run loop.
            let block = RcBlock::new(|_timer: NonNull<NSTimer>| on_tick());
            let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(TICK, true, &block) };
            let mode = unsafe { NSRunLoopCommonModes };
            unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&timer, mode) };
            self.timer = Some(timer);
        }

        fn stop_timer(&mut self) {
            if let Some(timer) = self.timer.take() {
                timer.invalidate();
            }
        }

        fn hide(&mut self) {
            for index in 0..LANES {
                conceal(
                    &mut self.batch,
                    &self.cursors[index],
                    &mut self.cursor_at[index],
                );
                self.cursor_hit[index] = 0;
            }
            for index in 0..self.lane_fill.len() {
                conceal(
                    &mut self.batch,
                    &self.lane_fill[index],
                    &mut self.lane_fill_at[index],
                );
            }
            conceal(&mut self.batch, &self.meter_bar, &mut self.meter_bar_at);
            conceal(&mut self.batch, &self.meter_text, &mut self.meter_text_at);
        }

        fn layout(&mut self) {
            self.fit_root();
            let playing = self.shared.playing.load(Ordering::Relaxed);
            self.layout_waves(playing);
            self.layout_lanes(playing);
            self.layout_meter();
        }

        fn fit_root(&mut self) {
            let Some(parent) = self.root.superlayer() else {
                return;
            };
            let bounds = parent.bounds();
            if self.root_at == Some(bounds) {
                return;
            }
            begin_batch(&mut self.batch);
            CATransaction::setDisableActions(true);
            self.root.setFrame(bounds);
            CATransaction::setDisableActions(false);
            self.root_at = Some(bounds);
            let scale = self.host.backingScaleFactor();
            if (scale - self.scale).abs() > 0.01 {
                self.scale = scale;
                // The bitmaps were drawn at the old scale.
                self.labels.clear();
                self.tenth = i16::MAX;
            }
        }

        fn layout_waves(&mut self, playing: bool) {
            let bounds = self.geom.waves.first().copied();
            let scale = self.scale;
            for index in 0..LANES {
                let playhead =
                    LanePlayhead::unpack(self.shared.lanes[index].load(Ordering::Relaxed));
                let frames = playhead.and_then(|head| {
                    let frame = wave_frame(bounds, playing, head.pos, scale)?;
                    let start = wave_frame(bounds, playing, head.start, scale)?;
                    Some((head.hit_id, start, frame))
                });
                if let Some((hit_id, start_frame, frame)) = frames {
                    let prev_hit = self.cursor_hit[index];
                    let same_hit = prev_hit == hit_id;
                    let is_new_hit = !same_hit
                        && (prev_hit == 0 || hit_id.wrapping_sub(prev_hit) < u32::MAX / 2);
                    if same_hit {
                        place_glide(
                            &mut self.batch,
                            &self.cursors[index],
                            &mut self.cursor_at[index],
                            frame,
                        );
                    } else if is_new_hit {
                        place_from(
                            &mut self.batch,
                            &self.cursors[index],
                            &mut self.cursor_at[index],
                            start_frame,
                            frame,
                        );
                    } else {
                        place_snap(
                            &mut self.batch,
                            &self.cursors[index],
                            &mut self.cursor_at[index],
                            frame,
                        );
                    }
                    self.cursor_hit[index] = hit_id;
                } else {
                    conceal(
                        &mut self.batch,
                        &self.cursors[index],
                        &mut self.cursor_at[index],
                    );
                    self.cursor_hit[index] = 0;
                }
            }
        }

        fn layout_lanes(&mut self, playing: bool) {
            let count = self.geom.lanes.len();
            self.ensure_lane_layers(count);
            let cursor = f32::from_bits(self.shared.cursor.load(Ordering::Relaxed));
            let scale = self.scale;
            for index in 0..self.lane_fill.len() {
                let frame = self
                    .geom
                    .lanes
                    .get(index)
                    .copied()
                    .and_then(|mark| lane_frame(mark, playing, cursor, scale));
                if let Some(frame) = frame {
                    place(
                        &mut self.batch,
                        &self.lane_fill[index],
                        &mut self.lane_fill_at[index],
                        frame,
                    );
                } else {
                    conceal(
                        &mut self.batch,
                        &self.lane_fill[index],
                        &mut self.lane_fill_at[index],
                    );
                }
            }
        }

        fn ensure_lane_layers(&mut self, count: usize) {
            if self.lane_fill.len() >= count {
                return;
            }
            while self.lane_fill.len() < count {
                let fill = CALayer::new();
                paint(&fill, LANE_PLAYHEAD);
                fill.setCornerRadius(LANE_CELL_RADIUS as f64);
                fill.setHidden(true);
                self.root.addSublayer(&fill);
                self.lane_fill.push(fill);
                self.lane_fill_at.push(None);
            }
            // Lane rows are added after the meter. Put the readout back on top.
            self.root.addSublayer(&self.meter_bar);
            self.root.addSublayer(&self.meter_text);
        }

        fn layout_meter(&mut self) {
            let Some(bounds) = self.geom.meter else {
                conceal(&mut self.batch, &self.meter_bar, &mut self.meter_bar_at);
                conceal(&mut self.batch, &self.meter_text, &mut self.meter_text_at);
                return;
            };
            let meter = self.shared.meter.load(Ordering::Relaxed);
            let db = if meter > 1.0e-8 {
                20.0 * meter.log10()
            } else {
                -80.0
            };
            let tenth = (db * 10.0).round() as i16;
            let scale = self.scale;
            let label_due = self
                .label_at
                .map(|at| at.elapsed() >= LABEL_INTERVAL)
                .unwrap_or(true);
            if self.tenth != tenth && label_due {
                self.tenth = tenth;
                self.label_at = Some(Instant::now());
                begin_batch(&mut self.batch);
                CATransaction::setDisableActions(true);
                let label = format!("{:.1} dB", tenth as f32 / 10.0);
                show_readout(&mut self.labels, &self.meter_text, tenth, &label, scale);
                CATransaction::setDisableActions(false);
            }
            let fraction = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            let bar_w = fraction * bounds.w;
            if bar_w < 0.5 {
                conceal(&mut self.batch, &self.meter_bar, &mut self.meter_bar_at);
            } else {
                place_meter(
                    &mut self.batch,
                    &self.meter_bar,
                    &mut self.meter_bar_at,
                    rect(scale, bounds.x, bounds.y, bar_w, bounds.h),
                );
            }
            let text_h = READOUT as f32;
            let text_y = bounds.y + (bounds.h - text_h) * 0.5;
            place(
                &mut self.batch,
                &self.meter_text,
                &mut self.meter_text_at,
                rect(scale, bounds.x, text_y, bounds.w, text_h),
            );
        }
    }

    /// Open the tick's transaction on the first real change. An empty commit
    /// still walks the layer tree, which is what made a still frame expensive.
    /// Playheads and the meter opt into a linear glide. Everything else sets
    /// the flag below.
    fn begin_batch(batch: &mut bool) {
        if *batch {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(false);
        CATransaction::setAnimationDuration(TICK);
        let linear =
            CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionLinear });
        CATransaction::setAnimationTimingFunction(Some(&linear));
        *batch = true;
    }

    /// `slot` is the frame last sent to the layer. Comparing against
    /// `layer.frame()` does not work: the getter does not return that value.
    fn place(batch: &mut bool, layer: &CALayer, slot: &mut Option<CGRect>, frame: CGRect) {
        if *slot == Some(frame) {
            return;
        }
        begin_batch(batch);
        // Lane cells and the readout step. The meter and the playheads glide.
        CATransaction::setDisableActions(true);
        if slot.is_none() {
            layer.setHidden(false);
        }
        layer.setFrame(frame);
        CATransaction::setDisableActions(false);
        *slot = Some(frame);
    }

    /// Snap a playhead line immediately, cancelling any in-flight glide.
    fn place_snap(batch: &mut bool, layer: &CALayer, slot: &mut Option<CGRect>, frame: CGRect) {
        if *slot == Some(frame) {
            return;
        }
        begin_batch(batch);
        CATransaction::setDisableActions(true);
        layer.removeAnimationForKey(&NSString::from_str("position"));
        if slot.is_none() {
            layer.setHidden(false);
        }
        layer.setFrame(frame);
        CATransaction::setDisableActions(false);
        *slot = Some(frame);
    }

    /// Start a new hit at the slice's beginning (`start`) and glide to its
    /// current position (`frame`), without ever animating from a previous slice.
    fn place_from(
        batch: &mut bool,
        layer: &CALayer,
        slot: &mut Option<CGRect>,
        start: CGRect,
        frame: CGRect,
    ) {
        if frame.origin.x <= start.origin.x + 0.5 {
            place_snap(batch, layer, slot, frame);
            return;
        }
        begin_batch(batch);
        CATransaction::setDisableActions(true);
        let key = NSString::from_str("position");
        layer.removeAnimationForKey(&key);
        if slot.is_none() {
            layer.setHidden(false);
        }
        layer.setFrame(frame);
        let animation = CABasicAnimation::animationWithKeyPath(Some(&key));
        let from_val = unsafe { NSValue::valueWithPoint(rect_center(start)) };
        let to_val = unsafe { NSValue::valueWithPoint(rect_center(frame)) };
        unsafe {
            animation.setFromValue(Some(from_val.as_ref()));
            animation.setToValue(Some(to_val.as_ref()));
        }
        animation.setDuration(TICK);
        let linear =
            CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionLinear });
        animation.setTimingFunction(Some(&linear));
        layer.addAnimation_forKey(&animation, Some(&key));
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
    fn place_glide(batch: &mut bool, layer: &CALayer, slot: &mut Option<CGRect>, frame: CGRect) {
        let forward = slot
            .map(|previous| frame.origin.x + 0.5 >= previous.origin.x)
            .unwrap_or(false);
        if !forward {
            place_snap(batch, layer, slot, frame);
            return;
        }
        if *slot == Some(frame) {
            return;
        }
        begin_batch(batch);
        CATransaction::setDisableActions(false);
        layer.setFrame(frame);
        *slot = Some(frame);
    }

    /// Ease the output bar across the tick. The first frame snaps, so the bar
    /// does not travel in from the origin when playback starts.
    fn place_meter(batch: &mut bool, layer: &CALayer, slot: &mut Option<CGRect>, frame: CGRect) {
        if slot.is_none() {
            place(batch, layer, slot, frame);
            return;
        }
        if *slot == Some(frame) {
            return;
        }
        begin_batch(batch);
        CATransaction::setDisableActions(false);
        layer.setFrame(frame);
        *slot = Some(frame);
    }

    fn conceal(batch: &mut bool, layer: &CALayer, slot: &mut Option<CGRect>) {
        if slot.is_none() {
            return;
        }
        begin_batch(batch);
        CATransaction::setDisableActions(true);
        layer.setHidden(true);
        CATransaction::setDisableActions(false);
        *slot = None;
    }

    fn wave_frame(bounds: Option<Bounds>, playing: bool, norm: f32, scale: f64) -> Option<CGRect> {
        let bounds = bounds?;
        if !playing || bounds.w < 1.0 || norm < 0.0 {
            return None;
        }
        let x = bounds.x + norm.clamp(0.0, 0.999) * bounds.w;
        Some(rect(scale, x - 1.0, bounds.y, 2.0, bounds.h))
    }

    fn lane_frame(mark: LaneMark, playing: bool, cursor: f32, scale: f64) -> Option<CGRect> {
        let bounds = mark.bounds;
        if !playing || bounds.w < 1.0 || cursor < 0.0 {
            return None;
        }
        let steps = mark.steps.max(1);
        let steps_f = steps as f32;
        let cursor = cursor.clamp(0.0, steps_f - 0.001);
        let step = (cursor.floor() as usize).min(steps as usize - 1);
        let (cell_x, cell_w) = lane_cell_span(bounds.w, steps as usize, step);
        Some(rect(
            scale,
            bounds.x + cell_x,
            bounds.y + LANE_PAD,
            cell_w,
            (bounds.h - LANE_PAD * 2.0).max(1.0),
        ))
    }

    /// Show the decibel bitmap. Each tenth is typeset once and reused, so a
    /// playhead commit does not run Core Text.
    fn show_readout(
        cache: &mut HashMap<i16, CFRetained<CGImage>>,
        layer: &CALayer,
        tenth: i16,
        label: &str,
        scale: f64,
    ) {
        if !cache.contains_key(&tenth) {
            let Some(image) = readout_image(label, scale) else {
                return;
            };
            cache.insert(tenth, image);
        }
        let Some(image) = cache.get(&tenth) else {
            return;
        };
        // `contents` retains the image. CGImage is not an NSObject; Core
        // Animation accepts it as the layer contents anyway.
        let ptr = CFRetained::as_ptr(image);
        let object = unsafe { &*ptr.as_ptr().cast::<AnyObject>() };
        unsafe { layer.setContents(Some(object)) };
        layer.setContentsScale(scale);
    }

    fn readout_image(label: &str, scale: f64) -> Option<CFRetained<CGImage>> {
        let points_w = 120.0;
        let points_h = 14.0;
        let text = CATextLayer::layer();
        text.setFontSize(READOUT);
        text.setAlignmentMode(unsafe { kCAAlignmentCenter });
        let ink = CGColor::new_generic_rgb(
            super::super::TEXT.r as f64 / 255.0,
            super::super::TEXT.g as f64 / 255.0,
            super::super::TEXT.b as f64 / 255.0,
            1.0,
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
        // bytes-per-row 0 lets Core Graphics pick a row stride.
        let ctx =
            unsafe { CGBitmapContextCreate(null_mut(), px_w, px_h, 8, 0, Some(&space), info) }?;
        // CATextLayer draws right-side up in a y-up context. A negative scale
        // turned the readout upside down on screen.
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

    /// Position changes glide. The animation is installed once so `setFrame`
    /// does not build a new implicit animation from the presentation layer
    /// on every tick. Bounds stay put: the line's size does not change.
    fn install_glide(layer: &CALayer) {
        install_glides(layer, &["position"]);
    }

    /// The bar grows from the left, so a width change also moves its center.
    /// Both properties glide, or the left edge would step.
    fn install_meter_glide(layer: &CALayer) {
        install_glides(layer, &["position", "bounds"]);
    }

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
