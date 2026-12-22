//! Native OS window helper for hosting third-party plugin GUIs (VST3, CLAP, AU).
//!
//! Tracks all open hosted `NSWindow` pointers on macOS so `PluginWindowMonitor` can tell
//! plugin windows apart from the DAW's own.

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::ffi::c_void;

    use daw_core::EditorWindowId;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSBackingStoreType, NSFloatingWindowLevel, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    const DEFAULT_WIDTH: u32 = 800;
    const DEFAULT_HEIGHT: u32 = 500;

    thread_local! {
        static HOSTED_WINDOWS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
    }

    pub(crate) fn is_hosted_plugin_window(window_ptr: usize) -> bool {
        HOSTED_WINDOWS.with(|set| set.borrow().contains(&window_ptr))
    }

    /// Native macOS `NSWindow` hosting an embedded plugin `NSView`.
    ///
    /// # Threading
    /// `NSWindow` is main-thread-only in AppKit. `NativeEditorWindow` implements
    /// `Send` solely so hosted `PluginInstance`s can satisfy `daw_core::PluginInstance: Send`;
    /// all methods MUST be called on the main/UI thread.
    pub(crate) struct NativeEditorWindow {
        window: Retained<NSWindow>,
    }

    unsafe impl Send for NativeEditorWindow {}

    impl NativeEditorWindow {
        /// Create a native `NSWindow`, pass its raw `NSView` pointer and backing scale
        /// to `attach`, optionally resize to the returned `(w, h)`, and show it.
        pub(crate) fn open_with_view<F>(
            title: &str,
            initial_size: Option<(u32, u32)>,
            resizable: bool,
            attach: F,
        ) -> Result<Self, String>
        where
            F: FnOnce(*mut c_void, f64) -> Result<Option<(u32, u32)>, String>,
        {
            let mtm = MainThreadMarker::new()
                .ok_or_else(|| "open_editor must be called on the main thread".to_string())?;

            let (init_w, init_h) = initial_size.unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT));
            let init_w = init_w.max(200) as f64;
            let init_h = init_h.max(120) as f64;

            let mut style = NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable;
            if resizable {
                style |= NSWindowStyleMask::Resizable;
            }

            let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(init_w, init_h));

            let window = unsafe {
                let alloc = NSWindow::alloc(mtm);
                let win = NSWindow::initWithContentRect_styleMask_backing_defer(
                    alloc,
                    rect,
                    style,
                    NSBackingStoreType::Buffered,
                    false,
                );
                win.setReleasedWhenClosed(false);
                // Float above the main DAW window, but hide while the app is
                // inactive so editors never cover other applications.
                win.setLevel(NSFloatingWindowLevel);
                win.setHidesOnDeactivate(true);
                win
            };

            let ns_title = NSString::from_str(title);
            window.setTitle(&ns_title);

            let content_view = window
                .contentView()
                .ok_or_else(|| "NSWindow has no contentView".to_string())?;

            let raw_view = Retained::as_ptr(&content_view) as *mut c_void;
            let scale = {
                let s = window.backingScaleFactor();
                if s > 0.0 { s } else { 1.0 }
            };

            let final_size = attach(raw_view, scale)?;
            if let Some((fw, fh)) = final_size {
                window.setContentSize(NSSize::new(fw.max(200) as f64, fh.max(120) as f64));
            }

            window.center();
            window.makeKeyAndOrderFront(None);

            let win_ptr = Retained::as_ptr(&window) as usize;
            HOSTED_WINDOWS.with(|set| {
                set.borrow_mut().insert(win_ptr);
            });

            Ok(Self { window })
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

        pub(crate) fn close(&self) {
            let win_ptr = Retained::as_ptr(&self.window) as usize;
            HOSTED_WINDOWS.with(|set| {
                set.borrow_mut().remove(&win_ptr);
            });
            if MainThreadMarker::new().is_some() {
                self.window.close();
            }
        }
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

    pub(crate) struct NativeEditorWindow;

    impl NativeEditorWindow {
        pub(crate) fn open_with_view<F>(
            _title: &str,
            _initial_size: Option<(u32, u32)>,
            _resizable: bool,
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

        pub(crate) fn close(&self) {}
    }
}

pub(crate) use imp::NativeEditorWindow;
#[cfg(target_os = "macos")]
pub(crate) use imp::is_hosted_plugin_window;
