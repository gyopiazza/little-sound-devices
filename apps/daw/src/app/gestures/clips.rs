//! Dragging clips, and selecting them and time with a marquee.

use std::time::Instant;

use daw_core::{Clip, ClipId, ClipKind, DawHost, TrackId};
use daw_ui::{RegionDrag, RegionHandle, edge_autoscroll_velocity, min_length, snap_to_grid};
use gpui_kit::*;

use super::{DRAG_THRESHOLD_PX, DragState};
use super::super::{ActivePanel, DawApp, TimeSelection, TrackPanel};

/// Width of the zones at the edges of a panel that scroll it during a drag.
const AUTOSCROLL_EDGE_X: f32 = 32.0;
const AUTOSCROLL_EDGE_Y: f32 = 28.0;

fn unless_at_end(velocity: f32, scroll: f32, max: f32) -> f32 {
    let at_end = if velocity < 0.0 { scroll <= 0.0 } else { scroll >= max };
    if at_end { 0.0 } else { velocity }
}

impl<H: DawHost> DawApp<H> {
    /// How fast to scroll the panel something is dragged in while it is at or past the edges, in
    /// pixels per second. Zero where there is nothing more to scroll to.
    fn autoscroll_velocity(&self, drag: DragState) -> Option<(f32, f32)> {
        let (x, y) = match drag {
            DragState::MoveClip {
                current_x,
                has_dragged: true,
                ..
            } => (Some(current_x), None),
            DragState::MarqueeSelectClips {
                current_window_x,
                current_window_y,
                has_dragged: true,
                ..
            } => (Some(current_window_x), Some(current_window_y)),
            DragState::MoveTrack {
                panel: TrackPanel::Arrangement,
                position,
                has_dragged: true,
                ..
            } => (None, Some(position.y)),
            DragState::MoveTrack {
                track_id,
                panel: TrackPanel::Mixer,
                position,
                has_dragged: true,
                ..
            } => return Some((self.mixer_autoscroll_velocity(track_id, position.x), 0.0)),
            DragState::MoveDevice { position, has_dragged: true, .. } => {
                return Some((self.devices_autoscroll_velocity(position), 0.0));
            }
            _ => return None,
        };
        let view = &self.arrangement.view;
        let vx = x.map_or(0.0, |x| {
            let v = edge_autoscroll_velocity(view.local_x(x), 0.0, view.width(), AUTOSCROLL_EDGE_X);
            unless_at_end(v, view.scroll_x, f32::INFINITY)
        });
        let bounds = self.arrangement.bounds.get();
        let view_h = f32::from(bounds.size.height);
        let vy = y.filter(|_| view_h > 1.0).map_or(0.0, |y| {
            let y = f32::from(y - bounds.origin.y);
            let v = edge_autoscroll_velocity(y, 0.0, view_h, AUTOSCROLL_EDGE_Y);
            unless_at_end(v, self.arrangement_scroll_y(), self.max_arrangement_scroll_y())
        });
        Some((vx, vy))
    }

    /// Returns are always in view.
    fn mixer_autoscroll_velocity(&self, track_id: TrackId, x: Pixels) -> f32 {
        if !self.project.tracks.iter().any(|t| t.id == track_id) {
            return 0.0;
        }
        let view = self.overlay_layout.borrow().mixer_scroll_clip;
        let v = edge_autoscroll_velocity(f32::from(x) - view.x, 0.0, view.w, AUTOSCROLL_EDGE_X);
        unless_at_end(v, self.mixer_scroll_x(), self.max_mixer_scroll_x())
    }

    fn devices_autoscroll_velocity(&self, position: Point<Pixels>) -> f32 {
        let view = self.devices_scroll.bounds();
        let (x, width) = (f32::from(position.x - view.left()), f32::from(view.size.width));
        let v = edge_autoscroll_velocity(x, 0.0, width, AUTOSCROLL_EDGE_X);
        let scroll = -f32::from(self.devices_scroll.offset().x);
        unless_at_end(v, scroll, f32::from(self.devices_scroll.max_offset().x))
    }

    /// Scroll on the next frame if the drag in progress needs it.
    pub(in crate::app) fn schedule_drag_autoscroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.scroll_scheduled {
            return;
        }
        let Some(velocity) = self.drag.state.and_then(|drag| self.autoscroll_velocity(drag)) else {
            return;
        };
        if velocity == (0.0, 0.0) {
            self.drag.last_scroll = Instant::now();
            return;
        }
        self.drag.scroll_scheduled = true;
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |_window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.drag.scroll_scheduled = false;
                this.tick_drag_autoscroll(cx);
            });
        });
    }

    pub(in crate::app) fn tick_drag_autoscroll(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.drag.last_scroll)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.05);
        self.drag.last_scroll = now;

        let Some(drag) = self.drag.state else {
            return;
        };
        let Some((vx, vy)) = self.autoscroll_velocity(drag) else {
            return;
        };
        if let DragState::MoveTrack { panel: TrackPanel::Mixer, .. } = drag {
            if self.set_mixer_scroll_x(self.mixer_scroll_x() + vx * dt) {
                self.notify_mixer(cx);
            }
            return;
        }
        if let DragState::MoveDevice { .. } = drag {
            let max = self.devices_scroll.max_offset().x;
            let mut offset = self.devices_scroll.offset();
            offset.x = (offset.x - px(vx * dt)).clamp(-max, px(0.0));
            self.devices_scroll.set_offset(offset);
            self.notify_devices(cx);
            return;
        }
        let old = (self.arrangement.view.scroll_x, self.arrangement_scroll_y());
        let new = (
            (old.0 + vx * dt).max(0.0),
            (old.1 + vy * dt).clamp(0.0, self.max_arrangement_scroll_y()),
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
                    cx,
                );
            }
            DragState::MarqueeSelectClips {
                start_content_x,
                start_content_y,
                current_window_x,
                current_window_y,
                ..
            } => {
                self.apply_marquee_select_clips(
                    start_content_x,
                    start_content_y,
                    current_window_x,
                    current_window_y,
                );
                self.notify_clip_detail(cx);
            }
            _ => {}
        }
        self.notify_arrangement(cx);
    }

    /// Put a dragged clip back to where the drag found it, and return it.
    fn restore_dragged_clip(&mut self, track_id: TrackId, clip_id: ClipId) -> Option<Clip> {
        let before = self.drag.undo.as_ref()?.before.clip(track_id, clip_id)?.clone();
        self.project.clip_mut(track_id, clip_id)?.restore_placement(&before);
        Some(before)
    }

    /// Drag the region of a clip in the Clip Detail with the pointer at `x`. Those of the other
    /// dragged clips move as far.
    pub(super) fn drag_clip_region(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        region: RegionDrag,
        x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let snap = self.detail_snap_beats();
        let (start, end) = region.region_at(x, self.detail.view.px_per_beat, snap);
        let shift = self.region_grid_shift(track_id, clip_id);
        let (mut start, mut end) = (start - shift, end - shift);
        if region.handle == RegionHandle::Whole {
            end -= start.min(0.0);
        }
        start = start.max(0.0);
        let bpm = self.project.bpm.max(1.0);
        let grabbed = (track_id, clip_id);
        let before = self.drag.undo.as_ref().and_then(|edit| edit.before.clip(track_id, clip_id));
        let Some(timeline) = before.map(|clip| clip.timeline(bpm)) else {
            return;
        };
        let moved = match region.handle {
            RegionHandle::End => end - timeline.content_end(),
            _ => start - timeline.content_start,
        };
        let mut changed = false;
        for i in 0..self.drag.clips.len() {
            let (track_id, clip_id, _) = self.drag.clips[i];
            let Some(before) = self.restore_dragged_clip(track_id, clip_id) else {
                continue;
            };
            let (start, end) = if (track_id, clip_id) == grabbed {
                (start, end)
            } else {
                let own = before.timeline(bpm);
                RegionDrag::new(region.handle, own.content_start, own.content_end(), x)
                    .moved_by(moved, 0.0)
            };
            changed |= self.set_clip_region(track_id, before, region.handle, start, end);
        }
        if changed {
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    /// Give a clip that is as `before` another region.
    fn set_clip_region(
        &mut self,
        track_id: TrackId,
        before: Clip,
        handle: RegionHandle,
        mut start: f64,
        mut end: f64,
    ) -> bool {
        let clip_id = before.id;
        let bpm = self.project.bpm.max(1.0);
        let changed = match self.project.clip(track_id, clip_id).map(|c| &c.kind) {
            Some(ClipKind::Audio(audio)) => {
                let secs_per_beat = 60.0 / bpm;
                if handle == RegionHandle::Whole {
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
                )
            }
            Some(ClipKind::Midi(_)) => {
                self.project.set_midi_clip_region(track_id, clip_id, start, end)
            }
            None => false,
        };
        // A clip whose beginning is cut off goes on playing what it does.
        if handle == RegionHandle::Start
            && before.cut_beats > 0.0
            && let Some(clip) = self.project.clip_mut(track_id, clip_id)
        {
            let first = before.timeline(bpm).first_content();
            clip.set_cut((first - clip.timeline(bpm).content_start).max(0.0));
        }
        changed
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
            cx,
        );
        let near_edge = self.drag.state.and_then(|d| self.autoscroll_velocity(d)).is_some_and(|(vx, _)| vx != 0.0);
        if updated || near_edge {
            self.notify_arrangement(cx);
        }
    }

    /// Cut out of the other clips what the clips changed by `drag` were dropped on.
    pub(super) fn crop_clips_under_drag(&mut self, drag: DragState) {
        let clips: Vec<_> = match drag {
            // While copies are dragged, these are the copies.
            DragState::MoveClip { .. } => {
                self.drag.clips.iter().map(|&(tid, cid, _)| (tid, cid)).collect()
            }
            DragState::ResizeClipRight { track_id, clip_id, .. }
            | DragState::ResizeClipLeft { track_id, clip_id, .. } => vec![(track_id, clip_id)],
            _ => return,
        };
        self.project.clear_under_clips(&clips);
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
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Drag the start of a clip. What it plays stays in place, and past the start of its region it
    /// repeats, as it does past the end.
    pub(super) fn drag_clip_start(&mut self, drag: DragState, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let DragState::ResizeClipLeft {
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
        let max_start = (orig_start_beat + orig_length_beats - min_length(snap)).max(0.0);
        let new_start = snap_to_grid(orig_start_beat + delta_beats, snap).clamp(0.0, max_start);
        if self.restore_dragged_clip(track_id, clip_id).is_none() {
            return;
        }
        if let Some(clip) = self.project.clip_mut(track_id, clip_id) {
            clip.cut_to(new_start - orig_start_beat, orig_length_beats);
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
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
                let rel = self.snap_detail_beat(self.detail.view.beat_at_local_x(lx));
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
        self.project.selected_clips.clear();
        self.project.selected_clip = None;
        self.selection.notes.clear();
        if let Some(tid) = anchor_track_id {
            self.project.select_track(tid);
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
                self.choose_clip((tid, cid));
            }
            self.selection.time = Some(TimeSelection::point(tid, snapped));
            self.set_insert_marker_beat(snapped, cx);
        } else {
            self.selection.time = None;
        }
    }
}
