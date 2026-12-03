//! Host side of a knob gesture. The widget reports a normalized value. This
//! opens and closes the parameter the way a slider drag does.

use nice_plug::context::gui::GuiContext;
use nice_plug::prelude::ParamPtr;

use super::super::kit::Gesture;
use super::Chrome;
use super::slider::{begin, end, normalized, reset, restore, set_snapped};

#[derive(Clone, Copy, Debug)]
pub(in crate::ui::iced) struct Msg {
    pub(super) ptr: ParamPtr,
    pub(super) gesture: Gesture,
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    ptr: ParamPtr,
    start: f32,
}

pub(super) fn apply(gui: &GuiContext, chrome: &Chrome, event: Msg) {
    match event.gesture {
        Gesture::Started => {
            // A missed mouse-up leaves the previous gesture open. Beginning
            // again on the same parameter is ignored by the host, and a
            // different parameter would be nested inside it.
            let same = chrome
                .knob_drag
                .get()
                .is_some_and(|drag| drag.ptr == event.ptr);
            if let Some(drag) = chrome.knob_drag.get()
                && !same
            {
                end(gui, drag.ptr);
            }
            chrome.knob_drag.set(Some(Drag {
                ptr: event.ptr,
                start: normalized(event.ptr),
            }));
            if !same {
                begin(gui, event.ptr);
            }
        }
        Gesture::Changed(value) => {
            let Some(drag) = chrome.knob_drag.get() else {
                return;
            };
            if drag.ptr != event.ptr {
                return;
            }
            set_snapped(gui, event.ptr, value);
        }
        Gesture::Ended => close(gui, chrome, event.ptr),
        Gesture::Reset => {
            let open = chrome
                .knob_drag
                .get()
                .is_some_and(|drag| drag.ptr == event.ptr);
            if !open {
                begin(gui, event.ptr);
            }
            reset(gui, event.ptr);
            end(gui, event.ptr);
            chrome.knob_drag.set(None);
        }
        Gesture::Cancelled => {
            let Some(drag) = chrome.knob_drag.get() else {
                return;
            };
            if drag.ptr != event.ptr {
                return;
            }
            restore(gui, event.ptr, drag.start);
            end(gui, event.ptr);
            chrome.knob_drag.set(None);
        }
    }
}

fn close(gui: &GuiContext, chrome: &Chrome, ptr: ParamPtr) {
    let Some(drag) = chrome.knob_drag.get() else {
        return;
    };
    if drag.ptr != ptr {
        return;
    }
    end(gui, ptr);
    chrome.knob_drag.set(None);
}
