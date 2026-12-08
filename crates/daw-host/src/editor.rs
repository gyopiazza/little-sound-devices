//! Native OS window helper for hosting third-party plugin GUIs.

use truce_rack::core::editor::PluginEditor;

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::ffi::c_void;

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use truce_rack::core::editor::{PluginEditor, WindowHandle};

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
    /// `Send` solely so `RackPluginInstance` can satisfy `daw_core::PluginInstance: Send`;
    /// all methods (`open`, `focus`, `close`, `is_visible`, and `Drop`) MUST be called
    /// on the main/UI thread.
    pub(crate) struct NativeEditorWindow {
        window: Retained<NSWindow>,
    }

    // SAFETY: `RackPluginInstance::open_editor`, `close_editor`, `is_editor_open`,
    // and `Drop` are invoked exclusively on the main/UI thread. `close()` and `Drop`
    // also guard AppKit calls with `MainThreadMarker::new()`.
    unsafe impl Send for NativeEditorWindow {}

    impl NativeEditorWindow {
        pub(crate) fn open(
            title: &str,
            editor: &mut dyn PluginEditor,
        ) -> Result<Self, String> {
            let mtm = MainThreadMarker::new()
                .ok_or_else(|| "open_editor must be called on the main thread".to_string())?;

            let (init_w, init_h) = editor.size().unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT));
            let init_w = init_w.max(200) as f64;
            let init_h = init_h.max(120) as f64;

            let mut style = NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable;
            if editor.is_resizable() {
                style |= NSWindowStyleMask::Resizable;
            }

            let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(init_w, init_h));

            // SAFETY: We hold `MainThreadMarker`, so allocating and initializing
            // an `NSWindow` on the main thread is valid. `setReleasedWhenClosed(false)`
            // ensures `Retained<NSWindow>` owns the sole release when dropped.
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

            editor
                .open(WindowHandle::NSView(raw_view), scale)
                .map_err(|err| format!("failed to open plugin editor: {err}"))?;

            let (final_w, final_h) = editor.size().unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT));
            let final_w = final_w.max(200) as f64;
            let final_h = final_h.max(120) as f64;
            window.setContentSize(NSSize::new(final_w, final_h));

            editor.show();
            window.center();
            window.makeKeyAndOrderFront(None);

            let win_ptr = Retained::as_ptr(&window) as usize;
            HOSTED_WINDOWS.with(|set| {
                set.borrow_mut().insert(win_ptr);
            });

            Ok(Self { window })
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
    use truce_rack::core::editor::PluginEditor;

    pub(crate) struct NativeEditorWindow;

    impl NativeEditorWindow {
        pub(crate) fn open(
            _title: &str,
            _editor: &mut dyn PluginEditor,
        ) -> Result<Self, String> {
            Err("Native editor window hosting not yet implemented on this OS".into())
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

/// Helper invoked by `RackPluginInstance::open_editor`.
pub(crate) fn open_native_window(
    title: &str,
    editor: &mut dyn PluginEditor,
) -> Result<NativeEditorWindow, String> {
    NativeEditorWindow::open(title, editor)
}
