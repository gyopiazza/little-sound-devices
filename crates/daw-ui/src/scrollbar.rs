//! A scrollbar laid over content that scrolls by moving, without a GPUI scroll container.

use gpui_kit::{*, prelude::FluentBuilder};

use crate::theme::theme;

/// A scrollbar being dragged. The thumb stays under the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarDrag {
    axis: Axis,
    start: Point<Pixels>,
    start_scroll: f32,
    scroll_per_px: f32,
}

impl ScrollbarDrag {
    /// Where the content is scrolled to with the pointer there. May lie outside of its limits.
    pub fn scroll_at(&self, pointer: Point<Pixels>) -> f32 {
        let moved = pointer.along(self.axis) - self.start.along(self.axis);
        self.start_scroll + f32::from(moved) * self.scroll_per_px
    }
}

type DragStartHandler = Box<dyn Fn(ScrollbarDrag, &mut Window, &mut App)>;

/// Shown only if the content is larger than its viewport.
#[derive(IntoElement)]
pub struct OverlayScrollbar {
    id: ElementId,
    axis: Axis,
    viewport: f32,
    content: f32,
    scroll: f32,
    inset: Pixels,
    on_drag_start: Option<DragStartHandler>,
}

impl OverlayScrollbar {
    pub fn new(id: impl Into<ElementId>, axis: Axis, viewport: f32, content: f32, scroll: f32) -> Self {
        Self {
            id: id.into(),
            axis,
            viewport,
            content,
            scroll,
            inset: px(0.0),
            on_drag_start: None,
        }
    }

    /// Distance from the right or bottom edge.
    pub fn inset(mut self, inset: Pixels) -> Self {
        self.inset = inset;
        self
    }

    pub fn on_drag_start(
        mut self,
        handler: impl Fn(ScrollbarDrag, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_drag_start = Some(Box::new(handler));
        self
    }

    /// Length of the thumb, its place on the rail, and the scroll distance per pixel dragged.
    fn thumb(&self) -> Option<(f32, f32, f32)> {
        if self.viewport <= 1.0 || self.content <= self.viewport + 0.5 {
            return None;
        }
        let max_scroll = self.content - self.viewport;
        let length = (self.viewport * self.viewport / self.content)
            .max(theme().scrollbar.min_thumb)
            .min(self.viewport);
        let travel = self.viewport - length;
        let offset = (self.scroll / max_scroll).clamp(0.0, 1.0) * travel;
        // A thumb that fills the rail has nowhere to go.
        let scroll_per_px = if travel > 1.0 { max_scroll / travel } else { 0.0 };
        Some((length, offset, scroll_per_px))
    }
}

impl RenderOnce for OverlayScrollbar {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let t = theme();
        let Some((length, offset, scroll_per_px)) = self.thumb() else {
            return Empty.into_any_element();
        };
        let (axis, start_scroll) = (self.axis, self.scroll);
        let thumb = div()
            .absolute()
            .rounded(px(t.radius.medium))
            .bg(rgba(t.colors.scroll_thumb))
            .map(|el| match axis {
                Axis::Vertical => el.left(px(t.stroke.thin)).right(px(t.stroke.thin)).top(px(offset)).h(px(length)),
                Axis::Horizontal => el.top(px(t.stroke.thin)).bottom(px(t.stroke.thin)).left(px(offset)).w(px(length)),
            });
        div()
            .id(self.id)
            .absolute()
            .bg(rgba(t.colors.scroll_rail))
            .map(|el| match axis {
                Axis::Vertical => el.top_0().bottom_0().right(self.inset).w(px(t.scrollbar.thickness)),
                Axis::Horizontal => el.left_0().right_0().bottom(self.inset).h(px(t.scrollbar.thickness)),
            })
            .when_some(self.on_drag_start, |el, start| {
                el.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    cx.stop_propagation();
                    let drag = ScrollbarDrag {
                        axis,
                        start: ev.position,
                        start_scroll,
                        scroll_per_px,
                    };
                    start(drag, window, cx);
                })
            })
            .child(thumb)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Axis, point, px};

    use super::{OverlayScrollbar, ScrollbarDrag};
    use crate::theme::theme;

    fn bar(content: f32, scroll: f32) -> OverlayScrollbar {
        OverlayScrollbar::new("bar", Axis::Vertical, 100.0, content, scroll)
    }

    #[test]
    fn hidden_while_everything_fits() {
        assert!(bar(100.0, 0.0).thumb().is_none());
        assert!(bar(101.0, 0.0).thumb().is_some());
    }

    #[test]
    fn dragging_the_thumb_to_the_end_reaches_the_end() {
        for content in [150.0, 400.0, 10_000.0] {
            let (length, offset, scroll_per_px) = bar(content, 0.0).thumb().unwrap();
            assert!(length >= theme().scrollbar.min_thumb && offset == 0.0);
            let drag = ScrollbarDrag {
                axis: Axis::Vertical,
                start: point(px(0.0), px(5.0)),
                start_scroll: 0.0,
                scroll_per_px,
            };
            let end = drag.scroll_at(point(px(50.0), px(5.0 + 100.0 - length)));
            assert!((end - (content - 100.0)).abs() < 0.1, "{end}");
            let (_, last, _) = bar(content, end).thumb().unwrap();
            assert!((last + length - 100.0).abs() < 0.01);
        }
    }
}
