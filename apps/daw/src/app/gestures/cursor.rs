//! What the mouse does to everything else during a drag: nothing.

use daw_core::DawHost;
use daw_ui::RegionHandle;
use gpui_kit::{prelude::FluentBuilder as _, *};

use super::super::{DawApp, EnvelopePart, EnvelopeTarget};
use super::DragState;
use crate::ui::arrangement::ArrHoverZone;

/// Lies over the whole window during a drag: it keeps the mouse cursor of the drag, and what the
/// pointer passes over does not react, except to scrolling. A view of its own, so that starting and
/// ending a drag does not redraw any panel.
#[derive(Default)]
pub struct DragCursor {
    style: Option<CursorStyle>,
}

impl Render for DragCursor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().when_some(self.style, |el, style| {
            el.block_mouse_except_scroll().child(canvas(
                |_, _, _| {},
                move |_, _, window, _| window.set_window_cursor_style(style),
            ))
        })
    }
}

impl<H: DawHost> DawApp<H> {
    fn cursor_of_drag(&self, drag: DragState) -> CursorStyle {
        match drag {
            DragState::Volume { drag, .. }
            | DragState::Pan { drag, .. }
            | DragState::Send { drag, .. }
            | DragState::MetronomeVolume(drag)
            | DragState::PreviewVolume(drag) => drag.cursor(),
            DragState::Bpm { .. }
            | DragState::EditMidiLaneMarker { .. }
            | DragState::AdjustMidiLaneRandomAmount { .. }
            | DragState::AutomationCurve { .. }
            | DragState::ResizeTrackHeight { .. }
            | DragState::DragClipParam { .. }
            | DragState::Envelope {
                target: EnvelopeTarget { part: EnvelopePart::Segment(_), .. }, ..
            } => CursorStyle::ResizeUpDown,
            DragState::ResizeClipRight { .. }
            | DragState::ResizeClipLeft { .. }
            | DragState::ResizeMidiNote { .. }
            | DragState::ScrubPlayhead { .. } => CursorStyle::ResizeLeftRight,
            DragState::MoveClip { .. } | DragState::MoveMidiNote { .. }
                if self.drag.is_copying() =>
            {
                CursorStyle::DragCopy
            }
            DragState::MoveClip { .. }
            | DragState::MoveMidiNote { .. }
            | DragState::PanViewport { .. }
            | DragState::Envelope { .. }
            | DragState::AutomationPoint { .. } => CursorStyle::ClosedHand,
            DragState::ClipRegion { region, .. } | DragState::LoopRegion(region) => {
                match region.handle {
                    RegionHandle::Start | RegionHandle::End => CursorStyle::ResizeLeftRight,
                    RegionHandle::Whole => CursorStyle::ClosedHand,
                }
            }
            DragState::DrawMidiNote { .. }
            | DragState::DrawMidiLane { .. }
            | DragState::DrawEnvelopes { .. } => CursorStyle::Crosshair,
            DragState::AuditionPianoKey { .. } | DragState::DragWarpMarker { .. } => {
                CursorStyle::PointingHand
            }
            DragState::SelectTimeRange { .. } => CursorStyle::IBeam,
            // The one it started with: in the body of a clip or beside the clips.
            DragState::MarqueeSelectClips { anchor_track_id, .. } => match self.hover.clip {
                Some((track_id, _, ArrHoverZone::Body)) if anchor_track_id == Some(track_id) => {
                    CursorStyle::IBeam
                }
                _ => CursorStyle::Arrow,
            },
            DragState::MarqueeSelectNotes { .. } | DragState::Scroll { .. } => CursorStyle::Arrow,
        }
    }

    /// Hold the cursor of the drag in progress, or let go of it after the drag.
    pub(in crate::app) fn sync_drag_cursor(&self, cx: &mut Context<Self>) {
        let style = self.drag.state.map(|drag| self.cursor_of_drag(drag));
        if self.drag_cursor.read(cx).style != style {
            self.profile_mark_frame_demand();
            self.drag_cursor.update(cx, |cursor, cx| {
                cursor.style = style;
                cx.notify();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AppContext as _, Context, CursorStyle, Entity, InteractiveElement as _, IntoElement,
        Modifiers, ParentElement as _, Render, StatefulInteractiveElement as _, StyleRefinement,
        Styled as _, TestAppContext, Window, div, point, px,
    };

    use super::DragCursor;

    struct Control {
        hovered: bool,
        drag: Entity<DragCursor>,
    }

    impl Render for Control {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let on_hover = cx.listener(|this, hovered: &bool, _, _| this.hovered = *hovered);
            let drag = self.drag.clone();
            div()
                .size_full()
                .child(div().id("control").size_full().on_hover(on_hover))
                .child(drag.cached(StyleRefinement::default().absolute().inset_0()))
        }
    }

    #[gpui_kit::test]
    fn controls_are_not_hovered_during_a_drag(cx: &mut TestAppContext) {
        let (control, cx) = cx.add_window_view(|_, cx| Control {
            hovered: false,
            drag: cx.new(|_| DragCursor::default()),
        });
        let drag = control.read_with(cx, |c, _| c.drag.clone());
        let mut hovered_with = |style: Option<CursorStyle>, x: f32| {
            drag.update(cx, |drag, cx| {
                drag.style = style;
                cx.notify();
            });
            cx.run_until_parked();
            cx.simulate_mouse_move(point(px(x), px(20.0)), None, Modifiers::default());
            cx.run_until_parked();
            control.read_with(cx, |c, _| c.hovered)
        };
        assert!(hovered_with(None, 20.0));
        assert!(!hovered_with(Some(CursorStyle::ResizeUpDown), 30.0));
        assert!(hovered_with(None, 40.0));
    }
}
