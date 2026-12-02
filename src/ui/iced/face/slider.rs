//! Host side of a parameter drag. A knob calls [`begin`], [`end`],
//! [`set_snapped`], [`reset`], and [`restore`]. [`apply_slider`] is the same
//! open and close for a horizontal drag, which the tests still drive.

use nice_plug::context::gui::GuiContext;
use nice_plug::prelude::ParamPtr;

use super::Chrome;

const GRANULAR_DRAG: f32 = 0.0015;

#[derive(Clone, Copy)]
pub(super) struct DragMem {
    ptr: ParamPtr,
    origin_norm: f32,
    origin_x: f32,
    shift: bool,
    start_norm: f32,
}

/// Tests drive these through [`apply_slider`]. A knob calls [`begin`], [`end`],
/// [`set_snapped`], [`reset`], and [`restore`] on its own, so a non-test build
/// never constructs a variant.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub(in crate::ui::iced) enum SliderEvent {
    Down {
        ptr: ParamPtr,
        x: f32,
    },
    Move {
        ptr: ParamPtr,
        x: f32,
        width: f32,
    },
    Up {
        ptr: ParamPtr,
        x: f32,
        width: f32,
    },
    /// Double-click on the old track. Nothing constructs it now. The match
    /// stays so a reset still closes the host gesture if one arrives.
    #[allow(dead_code)]
    Reset {
        ptr: ParamPtr,
    },
    Cancel {
        ptr: ParamPtr,
    },
}

fn drag_norm(origin_norm: f32, origin_x: f32, x: f32, width: f32, shift: bool) -> f32 {
    if shift {
        (origin_norm + (x - origin_x) * GRANULAR_DRAG).clamp(0.0, 1.0)
    } else if width > 0.0 {
        (x / width).clamp(0.0, 1.0)
    } else {
        origin_norm
    }
}

pub(super) fn apply_slider(gui: &GuiContext, chrome: &Chrome, event: SliderEvent) {
    match event {
        SliderEvent::Down { ptr, x } => {
            if chrome.command.get() {
                begin(gui, ptr);
                reset(gui, ptr);
                end(gui, ptr);
                chrome.drag.set(None);
                return;
            }
            let start = normalized(ptr);
            chrome.drag.set(Some(DragMem {
                ptr,
                origin_norm: start,
                origin_x: x,
                shift: chrome.shift.get(),
                start_norm: start,
            }));
            begin(gui, ptr);
        }
        SliderEvent::Move { ptr, x, width } => drag_to(gui, chrome, ptr, x, width, false),
        SliderEvent::Up { ptr, x, width } => drag_to(gui, chrome, ptr, x, width, true),
        SliderEvent::Reset { ptr } => {
            let open = chrome.drag.get().is_some_and(|memory| memory.ptr == ptr);
            if !open {
                begin(gui, ptr);
            }
            reset(gui, ptr);
            if !open {
                end(gui, ptr);
            }
        }
        SliderEvent::Cancel { ptr } => {
            let Some(memory) = chrome.drag.get() else {
                return;
            };
            if memory.ptr != ptr {
                return;
            }
            restore(gui, ptr, memory.start_norm);
            end(gui, ptr);
            chrome.drag.set(None);
        }
    }
}

fn drag_to(gui: &GuiContext, chrome: &Chrome, ptr: ParamPtr, x: f32, width: f32, finish: bool) {
    let Some(mut memory) = chrome.drag.get() else {
        return;
    };
    if memory.ptr != ptr {
        return;
    }
    let shift = chrome.shift.get();
    if shift != memory.shift {
        if shift {
            memory.origin_norm = normalized(ptr);
            memory.origin_x = x;
        }
        memory.shift = shift;
    }
    let norm = drag_norm(memory.origin_norm, memory.origin_x, x, width, memory.shift);
    set_snapped(gui, ptr, norm);
    if finish {
        end(gui, ptr);
        chrome.drag.set(None);
    } else {
        chrome.drag.set(Some(memory));
    }
}

/// `ptr` addresses a field of the editor's `SonomoriParams`. The gesture runs
/// on the GUI thread while that object is alive.
pub(super) fn begin(gui: &GuiContext, ptr: ParamPtr) {
    unsafe { gui.raw_begin_set_parameter(ptr) }
}

pub(super) fn end(gui: &GuiContext, ptr: ParamPtr) {
    unsafe { gui.raw_end_set_parameter(ptr) }
}

pub(super) fn normalized(ptr: ParamPtr) -> f32 {
    unsafe { ptr.modulated_normalized_value() }
}

pub(super) fn set_snapped(gui: &GuiContext, ptr: ParamPtr, norm: f32) {
    unsafe {
        let plain = ptr.preview_plain(norm);
        if plain != ptr.modulated_plain_value() {
            let snapped = ptr.preview_normalized(plain);
            gui.raw_set_parameter_normalized(ptr, snapped);
        }
    }
}

pub(super) fn reset(gui: &GuiContext, ptr: ParamPtr) {
    unsafe {
        let plain = ptr.default_plain_value();
        gui.raw_set_parameter_normalized(ptr, ptr.preview_normalized(plain));
    }
}

pub(super) fn restore(gui: &GuiContext, ptr: ParamPtr, norm: f32) {
    unsafe { gui.raw_set_parameter_normalized(ptr, norm) }
}
