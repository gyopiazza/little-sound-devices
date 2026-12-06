//! Host side of a parameter gesture or drag.
//!
//! Knobs call [`begin`], [`end`], [`set_snapped`], [`reset`], and [`restore`].
//! [`apply_slider`] performs the same open/close lifecycle for horizontal drags.

use std::cell::Cell;

use nice_plug::context::gui::GuiContext;
use nice_plug::prelude::ParamPtr;

const GRANULAR_DRAG: f32 = 0.0015;

/// Pointer gesture emitted by a rotary or linear control.
///
/// The control itself does not know what a parameter is; the host maps this
/// onto [`begin`], [`set_snapped`], [`end`], [`reset`], and [`restore`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    Started,
    /// Normalized, clamped to `0.0..=1.0`.
    Changed(f32),
    Ended,
    Reset,
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
pub struct DragMem {
    ptr: ParamPtr,
    origin_norm: f32,
    origin_x: f32,
    shift: bool,
    start_norm: f32,
}

#[derive(Clone, Copy, Debug)]
pub enum SliderEvent {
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

pub fn apply_slider(
    gui: &GuiContext,
    drag: &Cell<Option<DragMem>>,
    shift: bool,
    command: bool,
    event: SliderEvent,
) {
    match event {
        SliderEvent::Down { ptr, x } => {
            if command {
                begin(gui, ptr);
                reset(gui, ptr);
                end(gui, ptr);
                drag.set(None);
                return;
            }
            let start = normalized(ptr);
            drag.set(Some(DragMem {
                ptr,
                origin_norm: start,
                origin_x: x,
                shift,
                start_norm: start,
            }));
            begin(gui, ptr);
        }
        SliderEvent::Move { ptr, x, width } => drag_to(gui, drag, shift, ptr, x, width, false),
        SliderEvent::Up { ptr, x, width } => drag_to(gui, drag, shift, ptr, x, width, true),
        SliderEvent::Reset { ptr } => {
            let open = drag.get().is_some_and(|memory| memory.ptr == ptr);
            if !open {
                begin(gui, ptr);
            }
            reset(gui, ptr);
            if !open {
                end(gui, ptr);
            }
        }
        SliderEvent::Cancel { ptr } => {
            let Some(memory) = drag.get() else {
                return;
            };
            if memory.ptr != ptr {
                return;
            }
            restore(gui, ptr, memory.start_norm);
            end(gui, ptr);
            drag.set(None);
        }
    }
}

fn drag_to(
    gui: &GuiContext,
    drag: &Cell<Option<DragMem>>,
    shift: bool,
    ptr: ParamPtr,
    x: f32,
    width: f32,
    finish: bool,
) {
    let Some(mut memory) = drag.get() else {
        return;
    };
    if memory.ptr != ptr {
        return;
    }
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
        drag.set(None);
    } else {
        drag.set(Some(memory));
    }
}

/// Begin a host automation gesture for `ptr`.
///
/// # Safety contract
/// `ptr` must address a live parameter owned by the plugin's `Params` object.
pub fn begin(gui: &GuiContext, ptr: ParamPtr) {
    unsafe { gui.raw_begin_set_parameter(ptr) }
}

/// End a host automation gesture for `ptr`.
pub fn end(gui: &GuiContext, ptr: ParamPtr) {
    unsafe { gui.raw_end_set_parameter(ptr) }
}

/// Read the current modulated normalized value for `ptr`.
pub fn normalized(ptr: ParamPtr) -> f32 {
    unsafe { ptr.modulated_normalized_value() }
}

/// Snap `norm` to the parameter's plain domain and send it only if changed.
pub fn set_snapped(gui: &GuiContext, ptr: ParamPtr, norm: f32) {
    unsafe {
        let plain = ptr.preview_plain(norm);
        if plain != ptr.modulated_plain_value() {
            let snapped = ptr.preview_normalized(plain);
            gui.raw_set_parameter_normalized(ptr, snapped);
        }
    }
}

/// Reset `ptr` to its default plain value.
pub fn reset(gui: &GuiContext, ptr: ParamPtr) {
    unsafe {
        let plain = ptr.default_plain_value();
        gui.raw_set_parameter_normalized(ptr, ptr.preview_normalized(plain));
    }
}

/// Restore `ptr` to a previously captured normalized value.
pub fn restore(gui: &GuiContext, ptr: ParamPtr, norm: f32) {
    unsafe { gui.raw_set_parameter_normalized(ptr, norm) }
}
