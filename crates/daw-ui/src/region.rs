//! A region of a timeline, like a loop, that is dragged by its ends or as a whole.

use std::rc::Rc;

use gpui_kit::{*, prelude::FluentBuilder};

use crate::grid::{min_length, snap_to_grid};

/// How far the handle of an end reaches outside and inside the region.
const HANDLE_OUTSIDE: f32 = 4.0;
const HANDLE_INSIDE: f32 = 12.0;
/// Narrower regions are only dragged by their ends.
const MIN_BODY_W: f32 = 6.0;

/// What a region is dragged by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionHandle {
    Start,
    End,
    /// Move the region without changing its length.
    Whole,
}

/// A region being dragged, in beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionDrag {
    pub handle: RegionHandle,
    start: f64,
    end: f64,
    /// Where the drag started.
    pub pointer_x: Pixels,
}

impl RegionDrag {
    pub fn new(handle: RegionHandle, start: f64, end: f64, pointer_x: Pixels) -> Self {
        Self {
            handle,
            start,
            end,
            pointer_x,
        }
    }

    /// Start and end of the region with the pointer at `x`, on a grid of `snap` beats if positive.
    /// It keeps the shortest length and never starts before zero.
    pub fn region_at(&self, x: Pixels, px_per_beat: f32, snap: f64) -> (f64, f64) {
        self.moved_by(f64::from(f32::from(x - self.pointer_x) / px_per_beat.max(1.0)), snap)
    }

    /// Start and end of the region after its handle moved by `moved` beats, like [`Self::region_at`].
    pub fn moved_by(&self, moved: f64, snap: f64) -> (f64, f64) {
        let min_length = min_length(snap);
        match self.handle {
            RegionHandle::Start => {
                let latest = (self.end - min_length).max(0.0);
                let start = snap_to_grid(self.start + moved, snap).clamp(0.0, latest);
                (start, self.end)
            }
            RegionHandle::End => {
                let end = snap_to_grid(self.end + moved, snap).max(self.start + min_length);
                (self.start, end)
            }
            RegionHandle::Whole => {
                let start = snap_to_grid(self.start + moved, snap).max(0.0);
                (start, start + self.end - self.start)
            }
        }
    }
}

/// A press on a region.
pub struct RegionPress {
    pub handle: RegionHandle,
    pub event: MouseDownEvent,
}

type PressHandler = Rc<dyn Fn(RegionPress, &mut Window, &mut App)>;

/// The parts of a region that can be pressed, laid over the lane that draws it.
#[derive(IntoElement)]
pub struct RegionHandles {
    id: ElementId,
    x0: f32,
    x1: f32,
    lane_w: f32,
    has_body: bool,
    on_press: PressHandler,
}

impl RegionHandles {
    /// Handles for a region from `x0` to `x1` in a lane `lane_w` wide.
    pub fn new(
        id: impl Into<ElementId>,
        (x0, x1): (f32, f32),
        lane_w: f32,
        on_press: impl Fn(RegionPress, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            x0,
            x1,
            lane_w,
            has_body: true,
            on_press: Rc::new(on_press),
        }
    }

    /// Leave what is between the ends to what is below.
    pub fn ends_only(mut self) -> Self {
        self.has_body = false;
        self
    }
}

impl RenderOnce for RegionHandles {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let handle = |handle: RegionHandle, left: f32, width: f32| {
            let on_press = Rc::clone(&self.on_press);
            div()
                .id(match handle {
                    RegionHandle::Start => "start",
                    RegionHandle::End => "end",
                    RegionHandle::Whole => "whole",
                })
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(left))
                .w(px(width))
                .map(|el| match handle {
                    RegionHandle::Whole => el.cursor_grab(),
                    _ => el.cursor_ew_resize(),
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    cx.stop_propagation();
                    let event = ev.clone();
                    on_press(RegionPress { handle, event }, window, cx);
                })
        };
        let end_w = HANDLE_OUTSIDE + HANDLE_INSIDE;
        let visible = |x: f32| x >= -end_w && x <= self.lane_w + end_w;
        let left = self.x0.max(0.0);
        let body_w = self.x1.min(self.lane_w) - left;
        div()
            .id(self.id.clone())
            .absolute()
            .inset_0()
            .when(self.has_body && body_w > MIN_BODY_W, |el| {
                el.child(handle(RegionHandle::Whole, left, body_w))
            })
            .when(visible(self.x0), |el| {
                el.child(handle(RegionHandle::Start, self.x0 - HANDLE_OUTSIDE, end_w))
            })
            .when(visible(self.x1), |el| {
                el.child(handle(RegionHandle::End, self.x1 - HANDLE_INSIDE, end_w))
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

    use super::{RegionDrag, RegionHandle};
    use crate::grid::MIN_GRID_BEATS;

    const PX_PER_BEAT: f32 = 10.0;

    fn drag(handle: RegionHandle, by_beats: f32, snap: f64) -> (f64, f64) {
        RegionDrag::new(handle, 4.0, 8.0, px(100.0)).region_at(
            px(100.0 + by_beats * PX_PER_BEAT),
            PX_PER_BEAT,
            snap,
        )
    }

    #[test]
    fn one_end_moves_and_the_other_stays() {
        assert_eq!(drag(RegionHandle::Start, 1.0, 0.0), (5.0, 8.0));
        assert_eq!(drag(RegionHandle::End, 1.4, 1.0), (4.0, 9.0));
    }

    #[test]
    fn ends_never_cross() {
        assert_eq!(drag(RegionHandle::Start, 99.0, 1.0), (7.0, 8.0));
        assert_eq!(drag(RegionHandle::End, -99.0, 0.0), (4.0, 4.0 + MIN_GRID_BEATS));
    }

    #[test]
    fn the_whole_region_keeps_its_length_and_stops_at_zero() {
        assert_eq!(drag(RegionHandle::Whole, 2.2, 1.0), (6.0, 10.0));
        assert_eq!(drag(RegionHandle::Whole, -99.0, 0.0), (0.0, 4.0));
    }
}
