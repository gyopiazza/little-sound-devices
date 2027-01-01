//! Dragging tracks to another place among those of their kind, by a header in the Arrangement or by
//! a strip in the Mixer.

use daw_core::{DawHost, Project, Track, TrackId, TrackKind};
use daw_ui::theme;
use gpui_kit::*;

use super::{DRAG_THRESHOLD_PX, DragState};
use super::super::{DawApp, TrackPanel};
use super::super::tracks::same_section;
use crate::ui::arrangement::{arrangement_track_y_range, track_total_height};

/// Where dragged tracks land if they are dropped now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackDrop {
    /// See [`Project::move_tracks`].
    pub gap: usize,
    pub is_return: bool,
    /// Where the line that shows the gap starts in the visible part of the tracks. The Mixer has
    /// another part for the returns.
    pub line: f32,
}

impl<H: DawHost> DawApp<H> {
    /// The mouse was pressed on a track, on something that may be a control.
    pub fn press_track(
        &mut self,
        track_id: TrackId,
        panel: TrackPanel,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.clear_time_selection(cx);
        if self.drag.pressed_control {
            self.select_track_of_control(track_id, panel, cx);
            return;
        }
        let click_selects = self.select_pressed_track(track_id, panel, &ev.modifiers, cx);
        // The Master stays where it is, so a press on it can only be a click.
        let is_master = track_id == Project::MASTER_ID;
        if self.project.is_track_selected(track_id) && (!is_master || click_selects) {
            self.drag.state = Some(DragState::MoveTrack {
                track_id,
                panel,
                start: ev.position,
                position: ev.position,
                has_dragged: false,
                click_selects,
            });
        }
    }

    /// The tracks that move along with the dragged one, with itself. None for the Master.
    pub(super) fn dragged_tracks(&self, track_id: TrackId) -> Vec<TrackId> {
        same_section(&self.project, track_id, self.project.tracks_to_change(track_id))
    }

    pub(super) fn drag_track(
        &mut self,
        drag: DragState,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        let DragState::MoveTrack { track_id, panel, start, has_dragged, click_selects, .. } = drag
        else {
            return;
        };
        if track_id == Project::MASTER_ID {
            return;
        }
        let position = ev.position;
        if !has_dragged && (position - start).magnitude() < f64::from(DRAG_THRESHOLD_PX) {
            return;
        }
        let has_dragged = true;
        self.drag.state = Some(DragState::MoveTrack {
            track_id,
            panel,
            start,
            position,
            has_dragged,
            click_selects,
        });
        self.sync_drag_cursor(cx);
        self.notify_track_panel(panel, cx);
    }

    pub(super) fn drop_track(&mut self, drag: DragState, cx: &mut Context<Self>) {
        if let DragState::MoveTrack { track_id, panel, has_dragged: true, .. } = drag {
            if let Some(TrackDrop { gap, .. }) = self.track_drop(drag) {
                self.move_track(track_id, gap, cx);
            }
            self.notify_track_panel(panel, cx);
        }
    }

    /// Leave the dragged tracks or devices where they are. Returns `false` if none are dragged.
    pub(in crate::app) fn cancel_move(&mut self, cx: &mut Context<Self>) -> bool {
        match self.drag.state {
            Some(DragState::MoveTrack { panel, has_dragged: true, .. }) => {
                self.notify_track_panel(panel, cx);
            }
            Some(DragState::MoveDevice { has_dragged: true, .. }) => self.notify_devices(cx),
            _ => return false,
        }
        self.drag.state = None;
        self.sync_drag_cursor(cx);
        true
    }

    /// Where the track that is dragged in `panel` would land.
    pub fn track_drop_in(&self, panel: TrackPanel) -> Option<TrackDrop> {
        let is_in = |drag: &DragState| matches!(drag, DragState::MoveTrack { panel: p, .. } if *p == panel);
        self.drag.state.filter(is_in).and_then(|drag| self.track_drop(drag))
    }

    /// Where the dragged track would land: before the first track whose middle is after the
    /// pointer. `None` where it cannot go, or is already.
    fn track_drop(&self, drag: DragState) -> Option<TrackDrop> {
        let DragState::MoveTrack { track_id, panel, position, has_dragged: true, .. } = drag else {
            return None;
        };
        let (section, index) = self.project.section_of(track_id)?;
        let is_return = section[index].kind == TrackKind::Return;
        // The panel along its tracks: the pointer in it, its size, how far it is scrolled, and
        // where in its content the section is.
        let (pointer, view, scroll, area) = match panel {
            TrackPanel::Arrangement => {
                let bounds = self.arrangement.bounds.get();
                if !bounds.contains(&position) {
                    return None;
                }
                let view = f32::from(bounds.size.height);
                let top = |id| Some(arrangement_track_y_range(&self.project, id, view)?.0);
                let master = top(Project::MASTER_ID)?;
                let returns = self.project.returns.first().and_then(|r| top(r.id)).unwrap_or(master);
                let area = if is_return { returns..master } else { 0.0..returns };
                (position.y - bounds.origin.y, view, self.arrangement_scroll_y(), area)
            }
            TrackPanel::Mixer => {
                let layout = self.overlay_layout.borrow();
                let (view, scroll, end) = if is_return {
                    let strips = section.len() as f32 * self.mixer_strip_step_w();
                    (layout.mixer_pinned_clip, 0.0, strips)
                } else {
                    (layout.mixer_scroll_clip, self.mixer_scroll_x(), f32::INFINITY)
                };
                let origin = point(px(view.x), px(view.y));
                if !Bounds::new(origin, size(px(view.w), px(view.h))).contains(&position) {
                    return None;
                }
                (position.x - origin.x, view.w, scroll, 0.0..end)
            }
        };
        let pointer = f32::from(pointer) + scroll;
        if !area.contains(&pointer) {
            return None;
        }

        let track_size = |track: &Track| match panel {
            TrackPanel::Arrangement => track_total_height(track),
            TrackPanel::Mixer => self.mixer_strip_step_w(),
        };
        let (mut gap, mut edge) = (0, area.start);
        for size in section.iter().map(track_size) {
            if pointer < edge + size * 0.5 {
                break;
            }
            gap += 1;
            edge += size;
        }
        let line_w = theme().stroke.thick;
        self.project.can_move_tracks(&self.dragged_tracks(track_id), gap).then(|| TrackDrop {
            gap,
            is_return,
            line: (edge - scroll - line_w * 0.5).clamp(0.0, (view - line_w).max(0.0)),
        })
    }
}

#[cfg(test)]
mod tests;
