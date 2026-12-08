//! Platform hooks for DAW hosting:
//! - Terminal `Ctrl+C` (`SIGINT`) / `SIGTERM` termination guard (re-asserted after plugin
//!   scans so third-party plugin `dlopen` constructors cannot swallow `SIGINT`).
//! - macOS process-local Spacebar monitor so pressing Spacebar while a third-party plugin's
//!   native `NSWindow` is focused triggers DAW Play/Pause unless a native text field has focus.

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

/// RAII handle for the process-local Spacebar transport monitor used when third-party
/// plugin editor windows are focused.
pub struct SpacebarMonitor {
    #[cfg(target_os = "macos")]
    monitor: Option<objc2::rc::Retained<objc2::runtime::AnyObject>>,
}

impl SpacebarMonitor {
    /// Attach a local Spacebar monitor for hosted plugin editor windows.
    ///
    /// On macOS, intercepts unmodified Spacebar `KeyDown` events ONLY when the key window
    /// is one of our hosted plugin `NSWindow`s AND its `firstResponder` is not a text input
    /// (`NSText` / `NSTextView`). Non-plugin windows (including the main GPUI DAW window)
    /// are left untouched so GPUI handles its own text inputs and keybindings normally.
    pub fn attach<F: Fn() + 'static>(on_space: F) -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                monitor: mac::attach(on_space),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = on_space;
            Self {}
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for SpacebarMonitor {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            unsafe {
                objc2_app_kit::NSEvent::removeMonitor(&monitor);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ptr::{NonNull, null_mut};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, msg_send};
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSWindow};

    use crate::editor::is_hosted_plugin_window;

    pub(super) fn attach<F: Fn() + 'static>(on_space: F) -> Option<Retained<AnyObject>> {
        const VK_SPACE: u16 = 49;

        let block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let event = unsafe { event_ptr.as_ref() };
            let disallowed = NSEventModifierFlags::Command
                | NSEventModifierFlags::Control
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Shift;

            if event.keyCode() != VK_SPACE || event.modifierFlags().intersects(disallowed) {
                return event_ptr.as_ptr();
            }

            let Some(mtm) = MainThreadMarker::new() else {
                return event_ptr.as_ptr();
            };
            let Some(win) = event.window(mtm) else {
                return event_ptr.as_ptr();
            };

            // Only intercept when a hosted plugin editor window is focused.
            let win_ptr = Retained::as_ptr(&win) as usize;
            if !is_hosted_plugin_window(win_ptr) {
                return event_ptr.as_ptr();
            }

            // Never steal Spacebar if the user is typing in a native text field/editor
            // inside the plugin window.
            if first_responder_is_text_input(&win) {
                return event_ptr.as_ptr();
            }

            if !event.isARepeat() {
                on_space();
            }
            null_mut()
        });

        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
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
