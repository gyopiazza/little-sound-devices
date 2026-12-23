//! Native OS window helper for hosting third-party plugin GUIs (VST3, CLAP, AU).
//!
//! The plugin decides how large its interface is, and may change its mind at any time: some
//! only know their size after a moment. The window therefore follows the plugin's view.
//!
//! Tracks all open hosted `NSWindow` pointers on macOS so `PluginWindowMonitor` can tell
//! plugin windows apart from the DAW's own.

/// Asks a plugin to take on a content size the user drags its window to. Returns the size it
/// settled for, or `None` if it stays as it is.
pub(crate) type ResizeHandler = Box<dyn Fn(u32, u32) -> Option<(u32, u32)>>;

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use block2::RcBlock;
    use daw_core::EditorWindowId;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSBackingStoreType, NSFloatingWindowLevel, NSScrollView, NSView,
        NSViewFrameDidChangeNotification, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    };
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSObject, NSPoint, NSRect, NSSize, NSString,
    };

    use super::ResizeHandler;

    /// Shown until a plugin that does not know its size yet reports one.
    const DEFAULT_SIZE: NSSize = NSSize::new(480.0, 320.0);
    /// How much of the screen height a list of parameters may cover.
    const MAX_SCREEN_SHARE: f64 = 0.8;

    thread_local! {
        static HOSTED_WINDOWS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
    }

    pub(crate) fn is_hosted_plugin_window(window_ptr: usize) -> bool {
        HOSTED_WINDOWS.with(|set| set.borrow().contains(&window_ptr))
    }

    /// Keeps a window exactly as large as the plugin's view.
    struct Fit {
        window: Retained<NSWindow>,
        view: Retained<NSView>,
        max_height: f64,
        /// The plugin has not reported a size yet.
        waiting: Cell<bool>,
        /// The user is resizing the window: the plugin follows it, not the other way round.
        paused: Cell<bool>,
    }

    impl Fit {
        fn apply(&self) {
            if self.paused.get() {
                return;
            }
            let Some(size) = known_size(&self.view) else {
                return;
            };
            let size = NSSize::new(size.width, size.height.min(self.max_height));
            let old = self.window.frame();
            let now = self.window.contentRectForFrameRect(old).size;
            if (now.width - size.width).abs() >= 0.5 || (now.height - size.height).abs() >= 0.5 {
                let mut new = self
                    .window
                    .frameRectForContentRect(NSRect::new(old.origin, size));
                // The title bar stays where it is.
                new.origin.y = old.origin.y + old.size.height - new.size.height;
                self.window.setFrame_display(new, true);
            }
            if self.waiting.replace(false) {
                self.window.center();
            }
            self.align();
        }

        /// Plugins built with JUCE 6.0 or older place their view by the height the window has
        /// before it follows them, which leaves part of it outside.
        fn align(&self) {
            if self.view.frame().origin != NSPoint::ZERO {
                self.view.setFrameOrigin(NSPoint::ZERO);
            }
        }
    }

    /// The size of a view, unless it is a placeholder for one that is still being created.
    fn known_size(view: &NSView) -> Option<NSSize> {
        let size = view.frame().size;
        (size.width > 1.0 && size.height > 1.0).then_some(size)
    }

    struct UserResize {
        fit: Rc<Fit>,
        ask_plugin: ResizeHandler,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "LSDPluginWindowDelegate"]
        #[ivars = UserResize]
        struct WindowDelegate;

        unsafe impl NSObjectProtocol for WindowDelegate {}

        unsafe impl NSWindowDelegate for WindowDelegate {
            #[unsafe(method(windowWillResize:toSize:))]
            fn window_will_resize(&self, window: &NSWindow, frame: NSSize) -> NSSize {
                let UserResize { fit, ask_plugin } = self.ivars();
                let wanted = window
                    .contentRectForFrameRect(NSRect::new(NSPoint::ZERO, frame))
                    .size;
                fit.paused.set(true);
                let accepted = ask_plugin(
                    wanted.width.round().max(1.0) as u32,
                    wanted.height.round().max(1.0) as u32,
                );
                fit.align();
                fit.paused.set(false);
                let Some((width, height)) = accepted else {
                    return window.frame().size;
                };
                let content = NSSize::new(f64::from(width), f64::from(height));
                window
                    .frameRectForContentRect(NSRect::new(NSPoint::ZERO, content))
                    .size
            }
        }
    );

    impl WindowDelegate {
        fn new(mtm: MainThreadMarker, ivars: UserResize) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ivars);
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Native macOS `NSWindow` hosting an embedded plugin `NSView`.
    ///
    /// # Threading
    /// `NSWindow` is main-thread-only in AppKit. `NativeEditorWindow` implements
    /// `Send` solely so hosted `PluginInstance`s can satisfy `daw_core::PluginInstance: Send`;
    /// all methods MUST be called on the main/UI thread.
    pub(crate) struct NativeEditorWindow {
        window: Retained<NSWindow>,
        frame_observer: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
        /// Windows do not keep their delegate alive.
        delegate: RefCell<Option<Retained<WindowDelegate>>>,
    }

    unsafe impl Send for NativeEditorWindow {}

    impl NativeEditorWindow {
        /// Create a native `NSWindow` and pass its raw `NSView` pointer and backing scale to
        /// `attach`, which adds the plugin's view. The window takes on the size `attach`
        /// reports, or else that of the view. The user can resize it if there is an `on_resize`.
        pub(crate) fn open_with_view<F>(
            title: &str,
            on_resize: Option<ResizeHandler>,
            attach: F,
        ) -> Result<Self, String>
        where
            F: FnOnce(*mut c_void, f64) -> Result<Option<(u32, u32)>, String>,
        {
            let (mtm, window) = new_window(title, on_resize.is_some())?;
            let content = content_view(&window)?;
            let scale = match window.backingScaleFactor() {
                s if s > 0.0 => s,
                _ => 1.0,
            };
            let reported = attach(Retained::as_ptr(&content) as *mut c_void, scale)?;
            let reported = reported
                .filter(|&(w, h)| w > 1 && h > 1)
                .map(|(w, h)| NSSize::new(f64::from(w), f64::from(h)));
            let view = content.subviews().lastObject();
            Ok(Self::show(mtm, window, view, reported, f64::INFINITY, on_resize))
        }

        /// Show a view of the host's own that may be taller than the screen.
        pub(crate) fn open_scrolling(title: &str, view: Retained<NSView>) -> Result<Self, String> {
            let (mtm, window) = new_window(title, false)?;
            let content = content_view(&window)?;
            let max_height = window
                .screen()
                .map_or(800.0, |s| s.visibleFrame().size.height * MAX_SCREEN_SHARE);
            let size = known_size(&view).unwrap_or(DEFAULT_SIZE);
            let size = NSSize::new(size.width, size.height.min(max_height));
            window.setContentSize(size);

            let scroll = NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                NSRect::new(NSPoint::ZERO, size),
            );
            scroll.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            scroll.setDrawsBackground(false);
            scroll.setDocumentView(Some(&view));
            content.setAutoresizesSubviews(true);
            content.addSubview(&scroll);
            Ok(Self::show(mtm, window, Some(view), Some(size), max_height, None))
        }

        fn show(
            mtm: MainThreadMarker,
            window: Retained<NSWindow>,
            view: Option<Retained<NSView>>,
            reported: Option<NSSize>,
            max_height: f64,
            on_resize: Option<ResizeHandler>,
        ) -> Self {
            let size = reported.or_else(|| view.as_deref().and_then(known_size));
            window.setContentSize(size.unwrap_or(DEFAULT_SIZE));
            window.center();

            let mut frame_observer = None;
            let mut delegate = None;
            if let Some(view) = view {
                view.setPostsFrameChangedNotifications(true);
                let fit = Rc::new(Fit {
                    window: window.clone(),
                    view: view.clone(),
                    max_height,
                    waiting: Cell::new(size.is_none()),
                    paused: Cell::new(false),
                });
                fit.align();
                let block = {
                    let fit = Rc::clone(&fit);
                    RcBlock::new(move |_: NonNull<NSNotification>| fit.apply())
                };
                // SAFETY: without a queue the block runs on the thread that changed the view,
                // which AppKit only allows to be the main thread.
                frame_observer = Some(unsafe {
                    NSNotificationCenter::defaultCenter()
                        .addObserverForName_object_queue_usingBlock(
                            Some(NSViewFrameDidChangeNotification),
                            Some(&view),
                            None,
                            &block,
                        )
                });
                if reported.is_none() {
                    // Sizing the window laid out the view, which may have changed it already.
                    fit.apply();
                }
                delegate = on_resize.map(|ask_plugin| {
                    let delegate = WindowDelegate::new(mtm, UserResize { fit, ask_plugin });
                    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
                    delegate
                });
            }

            window.makeKeyAndOrderFront(None);
            HOSTED_WINDOWS.with(|set| {
                set.borrow_mut()
                    .insert(Retained::as_ptr(&window) as usize)
            });
            Self {
                window,
                frame_observer: RefCell::new(frame_observer),
                delegate: RefCell::new(delegate),
            }
        }

        pub(crate) fn id(&self) -> EditorWindowId {
            EditorWindowId(Retained::as_ptr(&self.window) as usize)
        }

        pub(crate) fn focus(&self) {
            if MainThreadMarker::new().is_some() {
                self.window.makeKeyAndOrderFront(None);
            }
        }

        pub(crate) fn is_visible(&self) -> bool {
            MainThreadMarker::new().is_some() && self.window.isVisible()
        }

        /// Let go of the plugin's view. Call before the plugin takes it down.
        pub(crate) fn release_view(&self) {
            if MainThreadMarker::new().is_none() {
                return;
            }
            // At once, not whenever AppKit gets to it: the delegate may hold the plugin.
            autoreleasepool(|_| {
                if let Some(observer) = self.frame_observer.take() {
                    let observer: &ProtocolObject<dyn NSObjectProtocol> = &observer;
                    // SAFETY: this is the observer `addObserverForName` returned.
                    unsafe {
                        NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref())
                    };
                }
                self.window.setDelegate(None);
                self.delegate.take();
            });
        }

        pub(crate) fn close(&self) {
            let win_ptr = Retained::as_ptr(&self.window) as usize;
            HOSTED_WINDOWS.with(|set| {
                set.borrow_mut().remove(&win_ptr);
            });
            if MainThreadMarker::new().is_none() {
                return;
            }
            // Views must be gone before the plugin they belong to is.
            autoreleasepool(|_| {
                self.release_view();
                if let Some(content) = self.window.contentView() {
                    for view in content.subviews().iter() {
                        view.removeFromSuperview();
                    }
                }
                self.window.close();
            });
        }
    }

    fn new_window(
        title: &str,
        resizable: bool,
    ) -> Result<(MainThreadMarker, Retained<NSWindow>), String> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "open_editor must be called on the main thread".to_string())?;
        let mut style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable;
        if resizable {
            style |= NSWindowStyleMask::Resizable;
        }
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, DEFAULT_SIZE),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        // Float above the main DAW window, but hide while the app is
        // inactive so editors never cover other applications.
        window.setLevel(NSFloatingWindowLevel);
        window.setHidesOnDeactivate(true);
        window.setTitle(&NSString::from_str(title));
        Ok((mtm, window))
    }

    /// The view plugins are put into. It leaves their size alone: many Audio Units have views
    /// that stretch with the window, and are ruined for good if it is briefly too small.
    fn content_view(window: &NSWindow) -> Result<Retained<NSView>, String> {
        let content = window
            .contentView()
            .ok_or_else(|| "NSWindow has no contentView".to_string())?;
        content.setAutoresizesSubviews(false);
        Ok(content)
    }

    impl Drop for NativeEditorWindow {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::ffi::c_void;

    use super::ResizeHandler;

    pub(crate) struct NativeEditorWindow;

    impl NativeEditorWindow {
        pub(crate) fn open_with_view<F>(
            _title: &str,
            _on_resize: Option<ResizeHandler>,
            _attach: F,
        ) -> Result<Self, String>
        where
            F: FnOnce(*mut c_void, f64) -> Result<Option<(u32, u32)>, String>,
        {
            Err("Native editor window hosting not yet implemented on this OS".into())
        }

        pub(crate) fn id(&self) -> daw_core::EditorWindowId {
            daw_core::EditorWindowId(0)
        }

        pub(crate) fn focus(&self) {}

        pub(crate) fn is_visible(&self) -> bool {
            false
        }

        pub(crate) fn release_view(&self) {}

        pub(crate) fn close(&self) {}
    }
}

pub(crate) use imp::NativeEditorWindow;
#[cfg(target_os = "macos")]
pub(crate) use imp::is_hosted_plugin_window;
