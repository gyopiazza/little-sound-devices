//! Arrangement track row sizing: `Alt`+scroll and header-border drag resizing,
//! optimize-to-fit (`H`), and collapse / uncollapse all tracks (`Alt`+`U`).

use daw_core::{PluginHost, TrackId};
use gpui_kit::*;

use crate::ui::arrangement::{
    apply_track_row_height, optimized_track_row_height, track_main_height,
};

use super::{DawApp, DragState};

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    fn user_track_index(&self, track_id: TrackId) -> Option<usize> {
        self.project.tracks.iter().position(|t| t.id == track_id)
    }

    /// Re-clamp vertical scroll after row heights changed and repaint the Arrangement.
    fn track_heights_changed(&mut self, cx: &mut Context<Self>) {
        self.set_arrangement_scroll_y(self.arrangement_scroll_y_managed);
        self.notify_arrangement(cx);
    }

    /// `Alt`+scroll over a track: grow (scroll up) or shrink (scroll down) its row.
    pub fn resize_track_by_scroll(
        &mut self,
        track_id: TrackId,
        ev: &ScrollEvent,
        cx: &mut Context<Self>,
    ) {
        let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
        if dy.abs() < 0.01 {
            return;
        }
        let Some(idx) = self.user_track_index(track_id) else {
            return;
        };
        let track = &mut self.project.tracks[idx];
        let target = track_main_height(track) + dy;
        if apply_track_row_height(track, target, false) {
            self.track_heights_changed(cx);
        }
    }

    /// Start dragging a track header's bottom border.
    pub fn begin_track_height_drag(
        &mut self,
        track_id: TrackId,
        start_y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.user_track_index(track_id) else {
            return;
        };
        self.drag_state = Some(DragState::ResizeTrackHeight {
            track_id,
            start_y,
            start_h: track_main_height(&self.project.tracks[idx]),
        });
        self.notify_arrangement(cx);
    }

    pub(super) fn drag_track_height(
        &mut self,
        track_id: TrackId,
        start_y: Pixels,
        start_h: f32,
        y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.user_track_index(track_id) else {
            return;
        };
        let target = start_h + f32::from(y - start_y);
        if apply_track_row_height(&mut self.project.tracks[idx], target, true) {
            self.track_heights_changed(cx);
        }
    }

    /// `H`: fit all user tracks into the Arrangement viewport; pressing again while they
    /// are already fitted restores the default height.
    pub fn toggle_optimize_track_heights(&mut self, cx: &mut Context<Self>) {
        let view_h = f32::from(self.arrangement_tracks_bounds.get().size.height);
        let Some(fit_h) = optimized_track_row_height(&self.project, view_h) else {
            return;
        };
        let already_fitted = self
            .project
            .tracks
            .iter()
            .all(|t| !t.collapsed && t.height == Some(fit_h));
        let height = (!already_fitted).then_some(fit_h);
        for track in &mut self.project.tracks {
            track.collapsed = false;
            track.height = height;
        }
        self.track_heights_changed(cx);
    }

    /// `Alt`+`U`: collapse every user track, or uncollapse all when all are collapsed.
    pub fn toggle_collapse_all_tracks(&mut self, cx: &mut Context<Self>) {
        let collapse = self.project.tracks.iter().any(|t| !t.collapsed);
        for track in &mut self.project.tracks {
            track.collapsed = collapse;
        }
        self.open_automation_menu = None;
        let selected = self.project.selected_track;
        if self.user_track_index(selected).is_some() {
            self.ensure_arrangement_track_visible(selected, false);
        }
        self.track_heights_changed(cx);
    }
}
