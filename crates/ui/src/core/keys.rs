//! Opt-in macOS standalone Spacebar key monitor.
//!
//! `baseview`'s macOS view forwards keystrokes to `iced` without marking them
//! handled in AppKit's responder chain, so pressing Spacebar in a standalone
//! window triggers `NSBeep()`. Installing a local `NSEvent` monitor for this
//! window swallows unmodified Spacebar presses before AppKit beeps and invokes
//! the plugin's callback.
//!
//! Plugins that do not call [`attach_space`] pay zero runtime cost.

use nice_plug_iced::iced::PollSubNotifier;
use nice_plug_iced::iced::window::Window;

/// Attaches a local macOS `KeyDown` monitor for unmodified Spacebar presses on
/// `window`. Returns a handle to pass to [`shutdown`] when the editor closes.
///
/// `enabled` is checked on each keypress (e.g., to restrict handling to
/// standalone mode so a DAW host keeps Spacebar transport).
pub fn attach_space<E, F>(
    window: &dyn Window,
    enabled: E,
    on_space: F,
    repaint: PollSubNotifier,
) -> usize
where
    E: Fn() -> bool + 'static,
    F: Fn() + 'static,
{
    #[cfg(target_os = "macos")]
    {
        mac::attach_space(window, enabled, on_space, repaint)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, enabled, on_space, repaint);
        0
    }
}

/// Removes a previously attached Spacebar monitor. Passing `0` is a no-op.
pub fn shutdown(key: usize) {
    #[cfg(target_os = "macos")]
    mac::shutdown(key);
    #[cfg(not(target_os = "macos"))]
    let _ = key;
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::ptr::{NonNull, null_mut};

    use block2::RcBlock;
    use nice_plug_iced::iced::PollSubNotifier;
    use nice_plug_iced::iced::window::Window;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSView};
    use raw_window_handle::RawWindowHandle;

    thread_local! {
        static NEXT_KEY: Cell<usize> = const { Cell::new(1) };
        static MONITORS: RefCell<HashMap<usize, Retained<AnyObject>>> = RefCell::new(HashMap::new());
    }

    pub(super) fn attach_space<E, F>(
        window: &dyn Window,
        enabled: E,
        on_space: F,
        repaint: PollSubNotifier,
    ) -> usize
    where
        E: Fn() -> bool + 'static,
        F: Fn() + 'static,
    {
        let Ok(handle) = window.window_handle() else {
            return 0;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return 0;
        };
        let view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
        let Some(host) = view.window() else {
            return 0;
        };
        let host_ptr = Retained::as_ptr(&host) as usize;

        let key_block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            const VK_SPACE: u16 = 49;
            let event = unsafe { event_ptr.as_ref() };
            let disallowed = NSEventModifierFlags::Command
                | NSEventModifierFlags::Control
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Shift;
            if enabled()
                && event.keyCode() == VK_SPACE
                && !event.modifierFlags().intersects(disallowed)
                && MainThreadMarker::new()
                    .and_then(|mtm| event.window(mtm))
                    .is_some_and(|win| Retained::as_ptr(&win) as usize == host_ptr)
            {
                if !event.isARepeat() {
                    on_space();
                    super::super::shell::request_repaint(&repaint);
                }
                return null_mut();
            }
            event_ptr.as_ptr()
        });

        let Some(monitor) = (unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &key_block)
        }) else {
            return 0;
        };

        let key = NEXT_KEY.with(|next| {
            let id = next.get();
            next.set(id.wrapping_add(1).max(1));
            id
        });
        MONITORS.with(|map| {
            map.borrow_mut().insert(key, monitor);
        });
        key
    }

    pub(super) fn shutdown(key: usize) {
        if key == 0 {
            return;
        }
        let removed = MONITORS.with(|map| map.borrow_mut().remove(&key));
        if let Some(monitor) = removed {
            unsafe {
                NSEvent::removeMonitor(&monitor);
            }
        }
    }
}
