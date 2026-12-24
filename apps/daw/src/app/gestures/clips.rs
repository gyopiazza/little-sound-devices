//! Dragging clips, and selecting them and time with a marquee.

use std::time::Instant;

use daw_core::{ClipId, ClipKind, DawHost, TrackId};
use daw_ui::{RegionDrag, RegionHandle, edge_autoscroll_velocity, min_length, snap_to_grid};
use gpui_kit::*;

use super::{DRAG_THRESHOLD_PX, DragState};
use super::super::{ActivePanel, DawApp, TimeSelection};

/// Width of the zones at the edges of the arrangement that scroll it during a drag.
const AUTOSCROLL_EDGE_X: f32 = 32.0;
const AUTOSCROLL_EDGE_Y: f32 = 28.0;

impl<H: DawHost> DawApp<H> {
    /// How fast to scroll the arrangement while something is dragged to or past its edges, in
    /// pixels per second. Zero where there is nothing more to scroll to.
    fn autoscroll_velocity(&self, drag: DragState) -> (f32, f32) {
        let (x, y) = match drag {
            DragState::MoveClip {
                current_x,
                has_dragged: true,
                ..
            } => (current_x, None),
            DragState::MarqueeSelectClips {
                current_window_x,
                current_window_y,
                has_dragged: true,
                ..
            } => (current_window_x, Some(current_window_y)),
            _ => return (0.0, 0.0),
        };
        let view = &self.arrangement.view;
        let mut vx = edge_autoscroll_velocity(view.local_x(x), 0.0, view.width(), AUTOSCROLL_EDGE_X);
        if vx < 0.0 && view.scroll_x <= 0.0 {
            vx = 0.0;
        }

        let bounds = self.arrangement.bounds.get();
        let view_h = f32::from(bounds.size.height);
        let mut vy = 0.0;
        if let Some(y) = y
            && view_h > 1.0
        {
            let y = f32::from(y - bounds.origin.y);
            vy = edge_autoscroll_velocity(y, 0.0, view_h, AUTOSCROLL_EDGE_Y);
            let scroll_y = self.arrangement_scroll_y();
            if (vy < 0.0 && scroll_y <= 0.0)
                || (vy > 0.0 && scroll_y >= self.max_arrangement_scroll_y())
            {
                vy = 0.0;
            }
        }
        (vx, vy)
    }

    /// Scroll the arrangement on the next frame if the drag in progress needs it.
    pub(in crate::app) fn schedule_arrangement_drag_autoscroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.scroll_scheduled {
            return;
        }
        let Some(drag) = self.drag.state else {
            return;
        };
        if self.autoscroll_velocity(drag) == (0.0, 0.0) {
            self.drag.last_scroll = Instant::now();
            return;
        }
        self.drag.scroll_scheduled = true;
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |_window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.drag.scroll_scheduled = false;
                this.tick_arrangement_drag_autoscroll(cx);
            });
        });
    }

    pub(in crate::app) fn tick_arrangement_drag_autoscroll(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.drag.last_scroll)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.05);
        self.drag.last_scroll = now;

        let Some(drag) = self.drag.state else {
            return;
        };
        let (vx, vy) = self.autoscroll_velocity(drag);
        let old = (self.arrangement.view.scroll_x, self.arrangement_scroll_y());
        let new = (
            (old.0 + vx * dt).max(0.0),
            (old.1 + vy * dt).clamp(0.0, self.max_arrangement_scroll_y().max(old.1)),
        );
        let moved_x = (new.0 - old.0).abs() > 1e-3;
        let moved_y = (new.1 - old.1).abs() > 1e-3;
        if !(moved_x || moved_y) {
            return;
        }
        self.arrangement.view.scroll_x = new.0;
        if moved_x {
            self.pause_follow();
        }
        if moved_y {
            self.arrangement.scroll_y = new.1;
        }
        match drag {
            DragState::MoveClip {
                track_id,
                clip_id,
                start_beat,
                start_x,
                start_scroll_x,
                current_x,
                ..
            } => {
                self.apply_move_clip(
                    track_id,
                    clip_id,
                    start_beat,
                    start_x,
                    start_scroll_x,
                    current_x,
                );
            }
            DragState::MarqueeSelectClips {
                start_content_x,
                start_content_y,
                current_window_x,
                current_window_y,
                additive,
                ..
            } => {
                self.apply_marquee_select_clips(
                    start_content_x,
                    start_content_y,
                    current_window_x,
                    current_window_y,
                    additive,
                );
                self.notify_clip_detail(cx);
            }
            _ => {}
        }
        self.notify_arrangement(cx);
    }

    /// Drag the region of the clip shown in the Clip Detail with the pointer at `x`.
    pub(super) fn drag_clip_region(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        region: RegionDrag,
        sync_clip_length: bool,
        x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let snap = self.detail_snap_beats();
        let (mut start, mut end) = region.region_at(x, self.detail.view.px_per_beat, snap);
        let bpm = self.project.bpm.max(1.0);
        let changed = match self.project.clip(track_id, clip_id).map(|c| &c.kind) {
            Some(ClipKind::Audio(audio)) => {
                let secs_per_beat = 60.0 / bpm;
                if region.handle == RegionHandle::Whole {
                    // Stop at the end of the audio instead of getting shorter there.
                    let length = end - start;
                    let audio_end = (audio.timeline_duration_secs(bpm) / secs_per_beat)
                        .max(audio.region_start_secs(bpm) / secs_per_beat + length);
                    start = start.min((audio_end - length).max(0.0));
                    end = start + length;
                }
                self.project.set_audio_clip_region(
                    track_id,
                    clip_id,
                    start * secs_per_beat,
                    end * secs_per_beat,
                    sync_clip_length,
                )
            }
            Some(ClipKind::Midi(_)) => self.project.set_midi_clip_region(
                track_id,
                clip_id,
                start,
                end,
                sync_clip_length,
            ),
            None => false,
        };
        if changed {
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    pub(super) fn drag_clips(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::MoveClip {
            track_id,
            clip_id,
            start_beat,
            start_x,
            start_scroll_x,
            has_dragged,
            ..
        } = drag else {
            return;
        };
        if !has_dragged {
            if f32::from(ev.position.x - start_x).abs() < DRAG_THRESHOLD_PX {
                return;
            }
        }
        self.drag.state = Some(DragState::MoveClip {
            track_id,
            clip_id,
            start_beat,
            start_x,
            start_scroll_x,
            current_x: ev.position.x,
            has_dragged: true,
        });
        let updated = self.apply_move_clip(
            track_id,
            clip_id,
            start_beat,
            start_x,
            start_scroll_x,
            ev.position.x,
        );
        let near_edge = self.drag.state.is_some_and(|d| self.autoscroll_velocity(d).0 != 0.0);
        if updated || near_edge {
            self.notify_arrangement(cx);
        }
    }

    pub(super) fn drag_clip_marquee(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::MarqueeSelectClips {
            start_content_x,
            start_content_y,
            start_window_x,
            start_window_y,
            anchor_track_id,
            additive,
            has_dragged,
            ..
        } = drag else {
            return;
        };
        let dx = f32::from(ev.position.x - start_window_x).abs();
        let dy = f32::from(ev.position.y - start_window_y).abs();
        let dragged = has_dragged || dx >= DRAG_THRESHOLD_PX || dy >= DRAG_THRESHOLD_PX;
        self.drag.state = Some(DragState::MarqueeSelectClips {
            start_content_x,
            start_content_y,
            start_window_x,
            start_window_y,
            current_window_x: ev.position.x,
            current_window_y: ev.position.y,
            anchor_track_id,
            additive,
            has_dragged: dragged,
        });
        if dragged {
            self.apply_marquee_select_clips(
                start_content_x,
                start_content_y,
                ev.position.x,
                ev.position.y,
                additive,
            );
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_clip_end(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::ResizeClipRight {
            track_id,
            clip_id,
            orig_start_beat,
            orig_length_beats,
            start_x,
        } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start_x).into();
        let snap = self.arrangement_snap_beats();
        let delta_beats = (dx / self.arrangement.view.px_per_beat.max(1.0)) as f64;
        let snapped_len =
            snap_to_grid(orig_length_beats + delta_beats, snap).max(min_length(snap));
        if self
            .project
            .resize_clip(track_id, clip_id, orig_start_beat, snapped_len)
        {
            self.sync_time_selection_to_selected_clips_silent();
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    pub(super) fn drag_clip_start(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::ResizeClipLeft {
            track_id,
            clip_id,
            orig_start_beat,
            orig_length_beats,
            orig_offset,
            orig_loop_length_beats,
            start_x,
        } = drag else {
            return;
        };
        let dx: f32 = (ev.position.x - start_x).into();
        let snap = self.arrangement_snap_beats();
        let min_len = min_length(snap);
        let delta_beats = (dx / self.arrangement.view.px_per_beat.max(1.0)) as f64;
        let orig_end = orig_start_beat + orig_length_beats;
        let max_start = (orig_end - min_len).max(0.0);
        let mut new_start =
            snap_to_grid(orig_start_beat + delta_beats, snap).clamp(0.0, max_start);
        let is_unlooped = (orig_length_beats - orig_loop_length_beats).abs() < 1e-2;
        let clip_is_audio = self
            .project
            .clip(track_id, clip_id)
            .map(|c| matches!(c.kind, ClipKind::Audio(_)));
        if is_unlooped && clip_is_audio == Some(true) {
            let bpm = self.project.bpm.max(1.0);
            let secs_per_beat = 60.0 / bpm;
            // Clamp left uncrop so we never move before buffer time 0.0.
            let min_start = (orig_start_beat - orig_offset / secs_per_beat).max(0.0);
            new_start = new_start.clamp(min_start, max_start);
            let applied_delta = new_start - orig_start_beat;
            let new_offset_secs =
                (orig_offset + applied_delta * secs_per_beat).max(0.0);
            let new_len = (orig_end - new_start).max(min_len);
            let new_end_secs = new_offset_secs + new_len * secs_per_beat;
            if let Some(clip) = self.project.clip_mut(track_id, clip_id) {
                clip.start_beat = new_start;
            }
            if self.project.set_audio_clip_region(
                track_id,
                clip_id,
                new_offset_secs,
                new_end_secs,
                true,
            ) {
                self.sync_time_selection_to_selected_clips_silent();
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
        } else if is_unlooped && clip_is_audio == Some(false) {
            // Clamp left uncrop so we never move before MIDI beat 0.0.
            let min_start = (orig_start_beat - orig_offset).max(0.0);
            new_start = new_start.clamp(min_start, max_start);
            let applied_delta = new_start - orig_start_beat;
            let new_offset_beats = (orig_offset + applied_delta).max(0.0);
            let new_len = (orig_end - new_start).max(min_len);
            let new_end_beats = new_offset_beats + new_len;
            if let Some(clip) = self.project.clip_mut(track_id, clip_id) {
                clip.start_beat = new_start;
            }
            if self.project.set_midi_clip_region(
                track_id,
                clip_id,
                new_offset_beats,
                new_end_beats,
                true,
            ) {
                self.sync_time_selection_to_selected_clips_silent();
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
        } else {
            let new_len = (orig_end - new_start).max(min_len);
            if self
                .project
                .resize_clip(track_id, clip_id, new_start, new_len)
            {
                self.sync_time_selection_to_selected_clips_silent();
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
        }
    }

    pub(super) fn drag_time_range(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::SelectTimeRange {
            panel,
            track_id,
            clip_start_beat,
            anchor_beat,
            lane,
        } = drag else {
            return;
        };
        let head_beat = match panel {
            ActivePanel::Arrangement => {
                let lx = self.arrangement.view.local_x(ev.position.x);
                let raw = self.arrangement.view.beat_at_local_x(lx);
                Self::snap_beat(raw, self.arrangement_snap_beats())
            }
            ActivePanel::ClipDetail => {
                let lx = self.detail.view.local_x(ev.position.x);
                let rel = Self::snap_beat(
                    self.detail.view.beat_at_local_x(lx),
                    self.detail_snap_beats(),
                );
                (clip_start_beat + rel).max(0.0)
            }
        };
        // Lane selections extend over the lanes the pointer crosses.
        let head_lane = lane.and(
            self.lane_at_window_y(track_id, ev.position.y)
                .or(lane),
        );
        let sel = TimeSelection {
            track_id,
            end_track_id: track_id,
            anchor_beat,
            head_beat,
            lane,
            head_lane,
        };
        self.selection.time = Some(sel);
        self.set_insert_marker_beat(sel.start(), cx);
        match panel {
            ActivePanel::Arrangement => {
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
        }
    }

    /// A click beside the clips selects the track and places the insert marker, or clears the
    /// selection below the tracks.
    pub(super) fn click_beside_clips(
        &mut self,
        anchor_track_id: Option<TrackId>,
        start_window_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.selection.track_active = false;
        self.selection.clips.clear();
        self.project.selected_clip = None;
        self.selection.notes.clear();
        if let Some(tid) = anchor_track_id {
            self.project.selected_track = tid;
            let lx = self.arrangement.view.local_x(start_window_x);
            let raw_beat = self.arrangement.view.beat_at_local_x(lx);
            let snapped = Self::snap_beat(raw_beat, self.arrangement_snap_beats());
            // If the click landed inside a clip body, keep Clip Detail synced to it.
            if let Some(cid) = self.project.track(tid).and_then(|t| {
                t.clips
                    .iter()
                    .find(|c| {
                        raw_beat >= c.start_beat - 1e-4
                            && raw_beat <= c.start_beat + c.length_beats + 1e-4
                    })
                    .map(|c| c.id)
            }) {
                let changed = self.project.selected_clip != Some((tid, cid));
                self.project.selected_clip = Some((tid, cid));
                if changed {
                    self.focus_detail_on_selected_clip(tid, cid);
                }
            }
            self.selection.time = Some(TimeSelection::point(tid, snapped));
            self.set_insert_marker_beat(snapped, cx);
        } else {
            self.selection.time = None;
        }
    }
}
