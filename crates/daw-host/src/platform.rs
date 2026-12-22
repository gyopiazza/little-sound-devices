//! Platform hooks for DAW hosting:
//! - Terminal `Ctrl+C` (`SIGINT`) / `SIGTERM` termination guard (re-asserted after plugin
//!   scans so third-party plugin `dlopen` constructors cannot swallow `SIGINT`).
//! - macOS process-local event monitor for hosted plugin windows: Spacebar transport, undo/redo
//!   shortcuts, and notice that the user may have changed something in the plugin.

use daw_core::EditorWindowId;

#[cfg(unix)]
pub fn install_ctrl_c_handler() {
    extern "C" fn handle_signal(sig: libc::c_int) {
        let code = if sig == libc::SIGINT { 130 } else { 143 };
        // SAFETY: `_exit` is async-signal-safe and immediately terminates the process
        // so `cargo run` regains control of the terminal without hanging in AppKit/CoreAudio.
        unsafe {
            libc::_exit(code);
        }
    }

    unsafe {
        // Ensure SIGINT and SIGTERM are unblocked on the calling thread.
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());

        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_signal as *const () as usize;
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
}

#[cfg(not(unix))]
pub fn install_ctrl_c_handler() {}

/// Something the user did while a hosted plugin window was focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginWindowEvent {
    /// Unmodified Spacebar: play/stop belongs to the DAW in every window.
    TogglePlay,
    Undo(EditorWindowId),
    Redo(EditorWindowId),
    /// A click, key press, or scroll finished and may have changed the plugin.
    Interaction(EditorWindowId),
}

/// RAII handle for the process-local event monitor on hosted plugin windows.
pub struct PluginWindowMonitor {
    #[cfg(target_os = "macos")]
    monitor: Option<objc2::rc::Retained<objc2::runtime::AnyObject>>,
}

impl PluginWindowMonitor {
    /// Report [`PluginWindowEvent`]s to `on_event` (no-op off macOS).
    ///
    /// Shortcuts are taken from the plugin only while its window is focused and no text field
    /// in it is being edited. Events of other windows, including the DAW's, are left untouched.
    pub fn attach<F: Fn(PluginWindowEvent) + 'static>(on_event: F) -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                monitor: mac::attach(on_event),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = on_event;
            Self {}
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for PluginWindowMonitor {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            unsafe {
                objc2_app_kit::NSEvent::removeMonitor(&monitor);
            }
        }
    }
}

/// Trigger a single AppKit display pass on `window`'s underlying view (no-op off macOS).
pub fn request_window_display(window: &impl raw_window_handle::HasWindowHandle) {
    #[cfg(target_os = "macos")]
    mac::request_window_display(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// Demand-driven display driver for profiling in headless/background macOS
/// sessions where `CAMetalDisplayLink` pauses while the app is not frontmost.
///
/// Only calls `-[NSView setNeedsDisplay:YES]` when `demand` is `true` (e.g. a
/// pending GPUI `on_next_frame` or synthetic interaction benchmark step).
pub struct DisplayDriver {
    #[cfg(target_os = "macos")]
    timer: Option<objc2::rc::Retained<objc2_foundation::NSTimer>>,
}

impl DisplayDriver {
    pub fn start(
        window: &impl raw_window_handle::HasWindowHandle,
        demand: std::sync::Arc<std::sync::atomic::AtomicBool>,
        interval_secs: f64,
    ) -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                timer: mac::start_display_driver(window, demand, interval_secs),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (window, demand, interval_secs);
            Self {}
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for DisplayDriver {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.invalidate();
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ptr::{NonNull, null_mut};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, msg_send};
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView, NSWindow,
    };
    use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::PluginWindowEvent;
    use crate::editor::is_hosted_plugin_window;
    use daw_core::EditorWindowId;

    pub(super) fn request_window_display(window: &impl HasWindowHandle) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return;
        };
        let view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        view.setNeedsDisplay(true);
    }

    pub(super) fn start_display_driver(
        window: &impl HasWindowHandle,
        demand: Arc<AtomicBool>,
        interval_secs: f64,
    ) -> Option<Retained<NSTimer>> {
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let ptr = appkit.ns_view.as_ptr().cast::<NSView>();
        let view = unsafe { Retained::retain(ptr) }?;
        let interval = interval_secs.max(1.0 / 240.0);
        let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            if demand.load(Ordering::Acquire) {
                view.setNeedsDisplay(true);
            }
        });
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(interval, true, &block) };
        let mode = unsafe { NSRunLoopCommonModes };
        unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&timer, mode) };
        Some(timer)
    }

    pub(super) fn attach<F: Fn(PluginWindowEvent) + 'static>(
        on_event: F,
    ) -> Option<Retained<AnyObject>> {
        let block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let event = unsafe { event_ptr.as_ref() };
            let Some(window) = focused_plugin_window(event) else {
                return event_ptr.as_ptr();
            };
            let id = EditorWindowId(Retained::as_ptr(&window) as usize);

            if event.r#type() != NSEventType::KeyDown {
                on_event(PluginWindowEvent::Interaction(id));
                return event_ptr.as_ptr();
            }
            let Some(shortcut) = shortcut(event, id) else {
                return event_ptr.as_ptr();
            };
            if first_responder_is_text_input(&window) {
                if shortcut == PluginWindowEvent::TogglePlay {
                    return event_ptr.as_ptr();
                }
                // Deliver Undo/Redo straight to the plugin: left alone, the event would go on
                // to the app menu and undo a project edit behind the user's back.
                if !window.performKeyEquivalent(event) {
                    window.sendEvent(event);
                }
                return null_mut();
            }
            if !event.isARepeat() || shortcut != PluginWindowEvent::TogglePlay {
                on_event(shortcut);
            }
            null_mut()
        });

        let mask = NSEventMask::KeyDown
            | NSEventMask::KeyUp
            | NSEventMask::LeftMouseUp
            | NSEventMask::RightMouseUp
            | NSEventMask::OtherMouseUp
            | NSEventMask::ScrollWheel;
        unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }
    }

    /// The hosted plugin window an event concerns: its own window, or the focused one when the
    /// event lands in a popup the plugin opened.
    fn focused_plugin_window(event: &NSEvent) -> Option<Retained<NSWindow>> {
        let is_hosted =
            |w: &Retained<NSWindow>| is_hosted_plugin_window(Retained::as_ptr(w) as usize);
        let mtm = MainThreadMarker::new()?;
        event.window(mtm).filter(is_hosted).or_else(|| {
            NSApplication::sharedApplication(mtm)
                .keyWindow()
                .filter(is_hosted)
        })
    }

    fn shortcut(event: &NSEvent, window: EditorWindowId) -> Option<PluginWindowEvent> {
        const VK_SPACE: u16 = 49;
        let (command, shift) = (NSEventModifierFlags::Command, NSEventModifierFlags::Shift);
        let relevant =
            command | shift | NSEventModifierFlags::Control | NSEventModifierFlags::Option;
        let held = event.modifierFlags() & relevant;

        if held.is_empty() {
            return (event.keyCode() == VK_SPACE).then_some(PluginWindowEvent::TogglePlay);
        }
        // Matched by character, not key code, so it follows the user's keyboard layout.
        let is_z = event
            .charactersIgnoringModifiers()
            .is_some_and(|c| c.to_string().eq_ignore_ascii_case("z"));
        if !is_z {
            None
        } else if held == command {
            Some(PluginWindowEvent::Undo(window))
        } else if held == command | shift {
            Some(PluginWindowEvent::Redo(window))
        } else {
            None
        }
    }

    fn first_responder_is_text_input(window: &NSWindow) -> bool {
        let Some(responder) = window.firstResponder() else {
            return false;
        };
        unsafe {
            if let Some(ns_text_cls) = objc2::runtime::AnyClass::get(c"NSText") {
                let is_text: bool = msg_send![&*responder, isKindOfClass: ns_text_cls];
                if is_text {
                    return true;
                }
            }
            if let Some(ns_text_field_cls) = objc2::runtime::AnyClass::get(c"NSTextField") {
                let is_tf: bool = msg_send![&*responder, isKindOfClass: ns_text_field_cls];
                if is_tf {
                    return true;
                }
            }
            // Also check for NSTextInputClient protocol conformance (covers custom WebViews / JUCE text boxes)
            if let Some(proto) = objc2::runtime::AnyProtocol::get(c"NSTextInputClient") {
                // Only treat as text input if it's NOT the root content view itself
                let conforms: bool = msg_send![&*responder, conformsToProtocol: proto];
                if conforms {
                    if let Some(content) = window.contentView() {
                        let resp_ptr = Retained::as_ptr(&responder) as usize;
                        let content_ptr = Retained::as_ptr(&content) as usize;
                        if resp_ptr != content_ptr {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}
