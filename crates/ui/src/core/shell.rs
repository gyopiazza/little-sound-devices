//! Iced editor shell configured for low-CPU plugin operation.
//!
//! wgpu only: `always_redraw` stays off so idle ticks skip the GPU present.
//! On macOS, [`attach_wake`] drives repaints from `NSView::setNeedsDisplay`
//! on user input and lock-free `CFRunLoopSource` signals from [`request_repaint`],
//! eliminating the 64 Hz idle poll timer wakeups.

use std::sync::Arc;
use std::time::Duration;

use nice_plug::editor::dpi::LogicalSize;
use nice_plug::prelude::ResizeHint;
use nice_plug_iced::iced::window::Window;
use nice_plug_iced::iced::{self, Element, PollSubNotifier, Renderer, Subscription, Task, Theme};
use nice_plug_iced::{
    IcedEditor, IcedEditorState, IcedNiceContext, IcedNiceSettings, PersistentState, application,
    create_iced_editor,
};

/// Fallback poll timer interval.
///
/// On macOS, [`attach_wake`] wakes `NSView` immediately on user input and
/// [`request_repaint`] signals via `setNeedsDisplay` (which triggers
/// `baseview`'s one-shot display-link draw), so the repeating timer only needs
/// to be a slow safety net instead of waking the main thread 64 times/second.
#[cfg(target_os = "macos")]
pub const POLL: Duration = Duration::from_secs(60);

/// Frame clock on non-macOS targets, matching `iced_baseview`'s default.
#[cfg(not(target_os = "macos"))]
pub const POLL: Duration = Duration::from_nanos(1_000_000_000 / 64);

pub type EditorState = IcedEditorState;
pub type Repaint = PollSubNotifier;
pub type PluginEditor = IcedEditor;

pub fn new_state(size: LogicalSize<f32>) -> Arc<EditorState> {
    EditorState::from_size(size, 1.0)
}

pub fn new_repaint() -> Repaint {
    Repaint::new()
}

#[inline]
pub fn is_open(state: &EditorState) -> bool {
    state.is_open()
}

/// Notify the editor that it needs a repaint.
///
/// Safe to call from any thread, including the real-time audio thread:
/// lock-free and allocation-free.
#[inline]
pub fn request_repaint(repaint: &Repaint) {
    repaint.notify();
    #[cfg(target_os = "macos")]
    mac::wake_views();
}

/// Attach event-driven wake hooks to `window` on macOS so input events and
/// [`request_repaint`] signals trigger `NSView::setNeedsDisplay(true)` without
/// a 64 Hz polling timer. Returns a key to pass to [`shutdown_wake`].
pub fn attach_wake(window: &dyn Window) -> usize {
    #[cfg(target_os = "macos")]
    {
        mac::attach_wake(window)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        0
    }
}

/// Detach wake hooks registered by [`attach_wake`]. Passing `0` is a no-op.
pub fn shutdown_wake(key: usize) {
    #[cfg(target_os = "macos")]
    mac::shutdown_wake(key);
    #[cfg(not(target_os = "macos"))]
    let _ = key;
}

/// Open an iced plugin editor with low-CPU defaults:
/// - `always_redraw = false`
/// - `poll_interval = POLL` (event-driven on macOS, `1/64` s elsewhere)
/// - `antialiasing = true`
/// - `theme = Theme::Dark`
#[allow(clippy::too_many_arguments)]
pub fn open_editor<P, State, Message, Boot, Update, View, Sub, StyleFn>(
    state: Arc<EditorState>,
    persistent: P,
    repaint: Repaint,
    title: &str,
    resize: ResizeHint,
    boot: Boot,
    update: Update,
    view: View,
    subscription: Sub,
    style: StyleFn,
) -> Option<PluginEditor>
where
    P: Send + 'static,
    State: Send + 'static,
    Message: Send + 'static,
    Boot: Fn(PersistentState<P>, IcedNiceContext, Repaint) -> (State, Task<Message>)
        + Clone
        + Send
        + Sync
        + 'static,
    Update: Fn(&mut State, Message) -> Task<Message> + Clone + Send + Sync + 'static,
    View: for<'a> Fn(&'a State) -> Element<'a, Message, Theme, Renderer>
        + Clone
        + Send
        + Sync
        + 'static,
    Sub: Fn(&State) -> Subscription<Message> + Clone + Send + Sync + 'static,
    StyleFn: Fn(&State, &Theme) -> iced::theme::Style + Clone + Send + Sync + 'static,
{
    let repaint_for_boot = repaint.clone();
    create_iced_editor(
        state,
        persistent,
        repaint,
        IcedNiceSettings::new()
            .with_tile(title)
            .with_resize_hint(resize)
            .with_always_redraw(false)
            .with_poll_interval(POLL),
        move |persistent, ctx| {
            let repaint = repaint_for_boot.clone();
            let boot = boot.clone();
            let update = update.clone();
            let view = view.clone();
            let subscription = subscription.clone();
            let style = style.clone();
            let program = application(
                persistent,
                ctx,
                move |persistent, ctx| boot(persistent, ctx, repaint.clone()),
                update,
                view,
            )
            .antialiasing(true)
            .theme(Theme::Dark)
            .style(style)
            .subscription(subscription)
            .run();
            Ok(program)
        },
    )
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::ptr::{NonNull, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

    use block2::RcBlock;
    use nice_plug_iced::iced::window::Window;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
    use objc2::{MainThreadMarker, msg_send};
    use objc2_app_kit::{
        NSEvent, NSEventMask, NSView, NSWindowDidEndLiveResizeNotification,
        NSWindowWillStartLiveResizeNotification,
    };
    use objc2_foundation::{
        NSDictionary, NSNotification, NSNotificationCenter, NSNull, NSObjectProtocol, NSRunLoop,
        NSRunLoopCommonModes, NSString, NSTimer,
    };
    use objc2_quartz_core::{CALayer, kCAGravityBottomLeft, kCAGravityTopLeft};
    use raw_window_handle::RawWindowHandle;

    type CFRunLoopRef = *mut c_void;
    type CFRunLoopSourceRef = *mut c_void;
    type CFStringRef = *const c_void;

    #[repr(C)]
    struct CFRunLoopSourceContext {
        version: isize,
        info: *mut c_void,
        retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<extern "C" fn(*const c_void)>,
        copy_description: Option<extern "C" fn(*const c_void) -> *const c_void>,
        equal: Option<extern "C" fn(*const c_void, *const c_void) -> u8>,
        hash: Option<extern "C" fn(*const c_void) -> usize>,
        schedule: Option<extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
        cancel: Option<extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
        perform: Option<extern "C" fn(*mut c_void)>,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: CFStringRef;
        fn CFRunLoopGetMain() -> CFRunLoopRef;
        fn CFRunLoopSourceCreate(
            allocator: *const c_void,
            order: isize,
            context: *mut CFRunLoopSourceContext,
        ) -> CFRunLoopSourceRef;
        fn CFRunLoopAddSource(
            rl: CFRunLoopRef,
            source: CFRunLoopSourceRef,
            mode: CFStringRef,
        );
        fn CFRunLoopSourceSignal(source: CFRunLoopSourceRef);
        fn CFRunLoopWakeUp(rl: CFRunLoopRef);
        fn CFRunLoopSourceInvalidate(source: CFRunLoopSourceRef);
        fn CFRelease(cf: *const c_void);
    }

    static SOURCE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static RUNLOOP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static WAKE_PENDING: AtomicBool = AtomicBool::new(false);

    struct WakeEntry {
        view: Retained<NSView>,
        monitor: Retained<AnyObject>,
        resize_start_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        resize_end_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    thread_local! {
        static NEXT_KEY: Cell<usize> = const { Cell::new(1) };
        static ENTRIES: RefCell<HashMap<usize, WakeEntry>> = RefCell::new(HashMap::new());
        static FOLLOWUP_ARMED: Cell<bool> = const { Cell::new(false) };
    }

    fn mark_all_dirty() {
        ENTRIES.with(|map| {
            let Ok(map) = map.try_borrow() else {
                return;
            };
            for entry in map.values() {
                entry.view.setNeedsDisplay(true);
                entry.view.displayIfNeeded();
            }
        });
    }

    /// Schedule one non-repeating follow-up display pass ~40 ms later so any
    /// `Message::Poll` emitted asynchronously on iced's thread-pool during the
    /// first `poll_runtime()` is drained immediately without waiting for mouse
    /// input or the fallback timer (40 ms exceeds two 60 Hz vsyncs).
    fn arm_followup() {
        let already = FOLLOWUP_ARMED.with(|armed| armed.replace(true));
        if already {
            return;
        }
        let block = RcBlock::new(|_timer: NonNull<NSTimer>| {
            FOLLOWUP_ARMED.with(|armed| armed.set(false));
            mark_all_dirty();
        });
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(0.040, false, &block) };
        let mode = unsafe { NSRunLoopCommonModes };
        unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&timer, mode) };
    }

    extern "C" fn perform_wake(_info: *mut c_void) {
        WAKE_PENDING.store(false, Ordering::Release);
        mark_all_dirty();
        arm_followup();
    }

    #[inline]
    pub(super) fn wake_views() {
        if WAKE_PENDING.swap(true, Ordering::AcqRel) {
            return;
        }
        let source = SOURCE.load(Ordering::Acquire);
        let runloop = RUNLOOP.load(Ordering::Acquire);
        if !source.is_null() && !runloop.is_null() {
            unsafe {
                CFRunLoopSourceSignal(source);
                CFRunLoopWakeUp(runloop);
            }
        } else {
            WAKE_PENDING.store(false, Ordering::Release);
        }
    }

    fn ensure_source() {
        if !SOURCE.load(Ordering::Acquire).is_null() {
            return;
        }
        let mut ctx = CFRunLoopSourceContext {
            version: 0,
            info: null_mut(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(perform_wake),
        };
        unsafe {
            let rl = CFRunLoopGetMain();
            let src = CFRunLoopSourceCreate(null_mut(), 0, &mut ctx);
            if !rl.is_null() && !src.is_null() {
                CFRunLoopAddSource(rl, src, kCFRunLoopCommonModes);
                RUNLOOP.store(rl, Ordering::Release);
                SOURCE.store(src, Ordering::Release);
            }
        }
    }

    fn teardown_source() {
        let src = SOURCE.swap(null_mut(), Ordering::AcqRel);
        RUNLOOP.store(null_mut(), Ordering::Release);
        WAKE_PENDING.store(false, Ordering::Release);
        if !src.is_null() {
            unsafe {
                CFRunLoopSourceInvalidate(src);
                CFRelease(src);
            }
        }
    }

    fn find_metal_layers(view: &NSView) -> Vec<Retained<CALayer>> {
        let Some(metal_cls) = AnyClass::get(c"CAMetalLayer") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(root) = view.layer() {
            let is_metal: bool = unsafe { msg_send![&root, isKindOfClass: metal_cls] };
            if is_metal {
                out.push(root.clone());
            }
            if let Some(subs) = unsafe { root.sublayers() } {
                for sub in subs.iter() {
                    let is_metal: bool = unsafe { msg_send![&sub, isKindOfClass: metal_cls] };
                    if is_metal {
                        out.push(sub.clone());
                    }
                }
            }
        }
        out
    }

    /// Prevent Core Animation from stretching or implicitly animating wgpu's
    /// `CAMetalLayer` during window resize.
    fn configure_metal_layers(view: &NSView) {
        let null = NSNull::null();
        let keys = [
            NSString::from_str("bounds"),
            NSString::from_str("position"),
            NSString::from_str("frame"),
            NSString::from_str("contents"),
            NSString::from_str("contentsScale"),
            NSString::from_str("drawableSize"),
        ];
        let key_refs: Vec<&NSString> = keys.iter().map(|k| k.as_ref()).collect();
        let val_refs: Vec<&AnyObject> = vec![null.as_ref(); key_refs.len()];
        let actions = NSDictionary::from_slices(&key_refs, &val_refs);

        for layer in find_metal_layers(view) {
            // Core Animation vertical gravity constants follow `contentsAreFlipped`
            // (which inherits the flipped coordinate space of AppKit's root layer),
            // not the sublayer's own `isGeometryFlipped` flag.
            let gravity = unsafe {
                if layer.contentsAreFlipped() {
                    kCAGravityBottomLeft
                } else {
                    kCAGravityTopLeft
                }
            };
            layer.setContentsGravity(gravity);
            let _: () = unsafe { msg_send![&layer, setActions: &*actions] };
        }
    }

    fn set_presents_with_transaction(view: &NSView, sync: bool) {
        for layer in find_metal_layers(view) {
            let _: () = unsafe { msg_send![&layer, setPresentsWithTransaction: sync] };
        }
    }

    pub(super) fn attach_wake(window: &dyn Window) -> usize {
        let Ok(handle) = window.window_handle() else {
            return 0;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return 0;
        };
        let ptr = appkit.ns_view.as_ptr().cast::<NSView>();
        let Some(view) = (unsafe { Retained::retain(ptr) }) else {
            return 0;
        };
        let Some(host) = view.window() else {
            return 0;
        };
        let host_ptr = Retained::as_ptr(&host) as usize;

        configure_metal_layers(&view);
        ensure_source();

        let key = NEXT_KEY.with(|next| {
            let id = next.get();
            next.set(id.wrapping_add(1).max(1));
            id
        });

        let center = NSNotificationCenter::defaultCenter();
        let start_block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            ENTRIES.with(|map| {
                if let Ok(map) = map.try_borrow()
                    && let Some(entry) = map.get(&key)
                {
                    configure_metal_layers(&entry.view);
                    set_presents_with_transaction(&entry.view, true);
                }
            });
        });
        let resize_start_observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowWillStartLiveResizeNotification),
                Some(&host),
                None,
                &start_block,
            )
        };

        let end_block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            ENTRIES.with(|map| {
                if let Ok(map) = map.try_borrow()
                    && let Some(entry) = map.get(&key)
                {
                    set_presents_with_transaction(&entry.view, false);
                }
            });
        });
        let resize_end_observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidEndLiveResizeNotification),
                Some(&host),
                None,
                &end_block,
            )
        };

        let mask = NSEventMask::LeftMouseDown
            | NSEventMask::LeftMouseUp
            | NSEventMask::LeftMouseDragged
            | NSEventMask::RightMouseDown
            | NSEventMask::RightMouseUp
            | NSEventMask::RightMouseDragged
            | NSEventMask::OtherMouseDown
            | NSEventMask::OtherMouseUp
            | NSEventMask::OtherMouseDragged
            | NSEventMask::MouseMoved
            | NSEventMask::MouseEntered
            | NSEventMask::MouseExited
            | NSEventMask::ScrollWheel
            | NSEventMask::KeyDown
            | NSEventMask::KeyUp
            | NSEventMask::FlagsChanged;

        let block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let event = unsafe { event_ptr.as_ref() };
            let matches_window = MainThreadMarker::new()
                .and_then(|mtm| event.window(mtm))
                .is_some_and(|win| Retained::as_ptr(&win) as usize == host_ptr);
            if matches_window {
                ENTRIES.with(|map| {
                    if let Ok(map) = map.try_borrow()
                        && let Some(entry) = map.get(&key)
                    {
                        entry.view.setNeedsDisplay(true);
                    }
                });
            }
            event_ptr.as_ptr()
        });

        let Some(monitor) = (unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block)
        }) else {
            unsafe {
                center.removeObserver(&*Retained::as_ptr(&resize_start_observer).cast::<AnyObject>());
                center.removeObserver(&*Retained::as_ptr(&resize_end_observer).cast::<AnyObject>());
            }
            return 0;
        };

        // Drain any pending boot task (e.g. WindowAttached) on the next frame.
        view.setNeedsDisplay(true);

        ENTRIES.with(|map| {
            map.borrow_mut().insert(
                key,
                WakeEntry {
                    view,
                    monitor,
                    resize_start_observer,
                    resize_end_observer,
                },
            );
        });
        arm_followup();
        key
    }

    pub(super) fn shutdown_wake(key: usize) {
        if key == 0 {
            return;
        }
        let (removed, empty) = ENTRIES.with(|map| {
            let mut map = map.borrow_mut();
            let removed = map.remove(&key);
            (removed, map.is_empty())
        });
        if let Some(entry) = removed {
            let center = NSNotificationCenter::defaultCenter();
            unsafe {
                center.removeObserver(
                    &*Retained::as_ptr(&entry.resize_start_observer).cast::<AnyObject>(),
                );
                center.removeObserver(
                    &*Retained::as_ptr(&entry.resize_end_observer).cast::<AnyObject>(),
                );
                NSEvent::removeMonitor(&entry.monitor);
            }
        }
        if empty {
            teardown_source();
        }
    }
}
