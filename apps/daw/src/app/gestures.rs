//! Everything done by dragging with the mouse.

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

use daw_core::{
    AutomationTarget, ClipId, ClipKind, DawHost, Edit, FocusTarget, MIN_LENGTH_BEATS, MidiEventKind,
    MidiNote, Project, TrackId, WarpMap, WarpSettings,
};
use daw_ui::{
    PanSession, SliderDrag, edge_autoscroll_velocity, min_length, snap_to_grid, snap_to_grid_ceil,
};
use gpui_kit::*;

use crate::ui::arrangement::arrangement_natural_content_height;
use crate::ui::clip_detail::{MAX_PITCH, MIN_PITCH, PIANO_ROW_H};
use super::warp::ClipParamDragKind;
use super::{
    ActivePanel, DawApp, MidiLaneKind, MidiNoteResizeEdge, TimeSelection, resize_midi_note_start,
    shift_midi_note_start,
};

/// Active pointer-drag gesture tracked at the root level so dragging remains
/// smooth even when the cursor leaves the control bounds.
#[derive(Clone, Copy)]
pub enum DragState {
    Volume {
        track_id: TrackId,
        drag: SliderDrag,
    },
    Pan {
        track_id: TrackId,
        drag: SliderDrag,
    },
    Send {
        track_id: TrackId,
        return_id: TrackId,
        drag: SliderDrag,
    },
    Bpm {
        start_bpm: f64,
        start_y: Pixels,
    },
    MetronomeVolume(SliderDrag),
    PreviewVolume(SliderDrag),
    MoveClip {
        track_id: TrackId,
        clip_id: ClipId,
        start_beat: f64,
        start_x: Pixels,
        start_scroll_x: f32,
        current_x: Pixels,
        has_dragged: bool,
    },
    MarqueeSelectClips {
        start_content_x: f32,
        start_content_y: f32,
        start_window_x: Pixels,
        start_window_y: Pixels,
        current_window_x: Pixels,
        current_window_y: Pixels,
        anchor_track_id: Option<TrackId>,
        additive: bool,
        has_dragged: bool,
    },
    ResizeClipRight {
        track_id: TrackId,
        clip_id: ClipId,
        orig_start_beat: f64,
        orig_length_beats: f64,
        start_x: Pixels,
    },
    ResizeClipLeft {
        track_id: TrackId,
        clip_id: ClipId,
        orig_start_beat: f64,
        orig_length_beats: f64,
        /// `offset_secs` for Audio clips, `offset_beats` for MIDI clips.
        orig_offset: f64,
        orig_loop_length_beats: f64,
        start_x: Pixels,
    },
    MoveMidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        orig_pitch: u8,
        orig_start_beat: f64,
        orig_duration_beats: f64,
        start_x: Pixels,
        start_y: Pixels,
        has_dragged: bool,
    },
    ResizeMidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        orig_pitch: u8,
        orig_start_beat: f64,
        orig_duration_beats: f64,
        edge: MidiNoteResizeEdge,
        start_x: Pixels,
        has_dragged: bool,
    },
    PanViewport {
        panel: ActivePanel,
        pan: PanSession,
    },
    ScrubPlayhead {
        panel: ActivePanel,
        clip_start_beat: f64,
        last_window_x: Pixels,
        snap: bool,
        launch_playback: bool,
    },
    SelectTimeRange {
        panel: ActivePanel,
        track_id: TrackId,
        clip_start_beat: f64,
        anchor_beat: f64,
        lane: Option<AutomationTarget>,
    },
    DrawMidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        pitch: u8,
        start_beat: f64,
        start_x: Pixels,
    },
    /// Dragging a Velocity or Probability marker vertically (single note or relative multi-selection).
    EditMidiLaneMarker {
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        note_idx: usize,
        start_y: Pixels,
        lane_height: f32,
        orig_norm: f32,
        current_norm: f32,
    },
    /// Freehand drawing or `Alt+Drag` linear ramp across Velocity or Probability lane.
    DrawMidiLane {
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        start_x: Pixels,
        start_y: Pixels,
        prev_x: Pixels,
        current_x: Pixels,
        current_y: Pixels,
        ramp: bool,
    },
    /// Dragging the per-lane Randomize amount (`±vel` / `±prob%`) control.
    AdjustMidiLaneRandomAmount {
        lane: MidiLaneKind,
        start_x: Pixels,
        start_y: Pixels,
        orig_vel_amount: u8,
        orig_prob_amount: f32,
    },
    MarqueeSelectNotes {
        track_id: TrackId,
        clip_id: ClipId,
        start_x: Pixels,
        start_y: Pixels,
        current_x: Pixels,
        current_y: Pixels,
        additive: bool,
        has_dragged: bool,
    },
    AuditionPianoKey {
        track_id: TrackId,
        active_pitch: u8,
    },
    DragClipRegionStart {
        track_id: TrackId,
        clip_id: ClipId,
        /// Seconds for Audio clips, beats for MIDI clips.
        orig_start: f64,
        orig_end: f64,
        sync_clip_length: bool,
        start_x: Pixels,
    },
    DragClipRegionEnd {
        track_id: TrackId,
        clip_id: ClipId,
        /// Seconds for Audio clips, beats for MIDI clips.
        orig_start: f64,
        orig_end: f64,
        sync_clip_length: bool,
        start_x: Pixels,
    },
    DragClipRegionSlide {
        track_id: TrackId,
        clip_id: ClipId,
        /// Seconds for Audio clips, beats for MIDI clips.
        orig_start: f64,
        region_dur: f64,
        sync_clip_length: bool,
        start_x: Pixels,
    },
    DragLoopStart {
        orig_start_beat: f64,
        orig_end_beat: f64,
        start_x: Pixels,
    },
    DragLoopEnd {
        orig_start_beat: f64,
        orig_end_beat: f64,
        start_x: Pixels,
    },
    DragLoopSlide {
        orig_start_beat: f64,
        orig_length_beats: f64,
        start_x: Pixels,
    },
    /// Dragging (or just-added) automation breakpoint on an Arrangement lane.
    AutomationPoint {
        track_id: TrackId,
        target: AutomationTarget,
        point_idx: usize,
        lane_top: Pixels,
        lane_h: f32,
        /// Horizontal offset between the cursor and the grabbed point (no jump on grab).
        grab_dx: f32,
        /// Pointer position at grab (moves below a small threshold are ignored).
        start: Point<Pixels>,
        /// `false` until the pointer moved past the threshold; a click without a drag
        /// deletes the point (Live behaviour).
        has_dragged: bool,
    },
    /// `Alt`-drag bending the curve of the segment starting at `seg_idx`.
    AutomationCurve {
        track_id: TrackId,
        target: AutomationTarget,
        seg_idx: usize,
        start_y: Pixels,
        start_curve: f32,
        direction: f32,
        lane_h: f32,
    },
    /// Dragging a track header's bottom border to resize its Arrangement row.
    ResizeTrackHeight {
        track_id: TrackId,
        start_y: Pixels,
        start_h: f32,
    },
    /// Dragging the virtualized vertical scrollbar thumb in Arrangement tracks.
    ScrollArrY {
        start_y: Pixels,
        start_scroll_y: f32,
        travel_px: f32,
        max_scroll_y: f32,
    },
    /// Dragging the virtualized horizontal scrollbar thumb in Mixer tracks.
    ScrollMixerX {
        start_x: Pixels,
        start_scroll_x: f32,
        travel_px: f32,
        max_scroll_x: f32,
    },
    /// Dragging the virtualized vertical scrollbar thumb in Piano Roll.
    ScrollPianoY {
        start_y: Pixels,
        start_scroll_y: f32,
        travel_px: f32,
        max_scroll_y: f32,
    },
    DragWarpMarker {
        track_id: TrackId,
        clip_id: ClipId,
        marker_idx: usize,
        start_x: Pixels,
        orig_beat: f64,
        shift_slide: bool,
        has_changed: bool,
    },
    DragClipParam {
        track_id: TrackId,
        clip_id: ClipId,
        kind: ClipParamDragKind,
        start_y: Pixels,
        orig_value: f64,
    },
}

/// The drag in progress and what it started from.
pub struct Drag {
    pub state: Option<DragState>,
    /// Becomes an undo step if the drag changes something.
    pub(super) undo: Option<Edit>,
    /// Dragged clips at their place before the drag.
    pub clips: Vec<(TrackId, ClipId, f64)>,
    /// Dragged notes as they were before the drag.
    pub notes: Vec<(usize, MidiNote)>,
    /// Selected before the marquee, which adds to it.
    pub marquee_clips: BTreeSet<(TrackId, ClipId)>,
    pub marquee_notes: BTreeSet<usize>,
    pub(super) warp: Option<WarpSettings>,
    pub(super) warp_map: Option<WarpMap>,
    pub(super) scrub_scroll_scheduled: bool,
    pub(super) scroll_scheduled: bool,
    pub last_scroll: Instant,
}

impl Default for Drag {
    fn default() -> Self {
        Self {
            state: None,
            undo: None,
            clips: Vec::new(),
            notes: Vec::new(),
            marquee_clips: BTreeSet::new(),
            marquee_notes: BTreeSet::new(),
            warp: None,
            warp_map: None,
            scrub_scroll_scheduled: false,
            scroll_scheduled: false,
            last_scroll: Instant::now(),
        }
    }
}

impl<H: DawHost> DawApp<H> {
    /// Auto-scroll the Arrangement viewport while dragging clips or making a marquee selection
    /// near/past the edges of the tracks viewport, accelerating as the cursor crosses further past.
    pub(super) fn schedule_arrangement_drag_autoscroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.scroll_scheduled {
            return;
        }
        let (cur_x, cur_y, allow_vertical) = match self.drag.state {
            Some(DragState::MoveClip {
                current_x,
                has_dragged: true,
                ..
            }) => (current_x, px(0.0), false),
            Some(DragState::MarqueeSelectClips {
                current_window_x,
                current_window_y,
                has_dragged: true,
                ..
            }) => (current_window_x, current_window_y, true),
            _ => return,
        };

        let view_w = self.arrangement.view.width();
        let lx = self.arrangement.view.local_x(cur_x);
        let vx = edge_autoscroll_velocity(lx, 0.0, view_w, 32.0);
        let needs_x = (vx < 0.0 && self.arrangement.view.scroll_x > 0.0) || vx > 0.0;

        let tracks_b = self.arrangement.bounds.get();
        let view_h = f32::from(tracks_b.size.height);
        let content_h = arrangement_natural_content_height(&self.project);
        let max_scroll_y = (content_h - view_h).max(0.0);
        let cur_scroll_y = self.arrangement_scroll_y();
        let vy = if allow_vertical && view_h > 1.0 && max_scroll_y > 0.0 {
            let ly = f32::from(cur_y - tracks_b.origin.y);
            edge_autoscroll_velocity(ly, 0.0, view_h, 28.0)
        } else {
            0.0
        };
        let needs_y = (vy < 0.0 && cur_scroll_y > 0.0) || (vy > 0.0 && cur_scroll_y < max_scroll_y);

        if !(needs_x || needs_y) {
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

    pub(super) fn tick_arrangement_drag_autoscroll(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.drag.last_scroll)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.05);
        self.drag.last_scroll = now;

        let Some(drag) = self.drag.state else {
            return;
        };

        match drag {
            DragState::MoveClip {
                track_id,
                clip_id,
                start_beat,
                start_x,
                start_scroll_x,
                current_x,
                has_dragged: true,
            } => {
                let view_w = self.arrangement.view.width();
                let lx = self.arrangement.view.local_x(current_x);
                let vx = edge_autoscroll_velocity(lx, 0.0, view_w, 32.0);
                let old_sx = self.arrangement.view.scroll_x;
                let new_sx = (old_sx + vx * dt).max(0.0);
                if (new_sx - old_sx).abs() > 1e-3 {
                    self.arrangement.view.scroll_x = new_sx;
                    self.pause_follow();
                    self.apply_move_clip(
                        track_id,
                        clip_id,
                        start_beat,
                        start_x,
                        start_scroll_x,
                        current_x,
                    );
                    self.notify_arrangement(cx);
                }
            }
            DragState::MarqueeSelectClips {
                start_content_x,
                start_content_y,
                current_window_x,
                current_window_y,
                additive,
                has_dragged: true,
                ..
            } => {
                let view_w = self.arrangement.view.width();
                let lx = self.arrangement.view.local_x(current_window_x);
                let vx = edge_autoscroll_velocity(lx, 0.0, view_w, 32.0);
                let old_sx = self.arrangement.view.scroll_x;
                let new_sx = (old_sx + vx * dt).max(0.0);

                let tracks_b = self.arrangement.bounds.get();
                let view_h = f32::from(tracks_b.size.height);
                let content_h = arrangement_natural_content_height(&self.project);
                let max_scroll_y = (content_h - view_h).max(0.0);
                let old_sy = self.arrangement_scroll_y();
                let vy = if view_h > 1.0 && max_scroll_y > 0.0 {
                    let ly = f32::from(current_window_y - tracks_b.origin.y);
                    edge_autoscroll_velocity(ly, 0.0, view_h, 28.0)
                } else {
                    0.0
                };
                let new_sy = (old_sy + vy * dt).clamp(0.0, max_scroll_y);

                let sx_changed = (new_sx - old_sx).abs() > 1e-3;
                let sy_changed = (new_sy - old_sy).abs() > 1e-3;
                if sx_changed || sy_changed {
                    self.arrangement.view.scroll_x = new_sx;
                    if sx_changed {
                        self.pause_follow();
                    }
                    if sy_changed {
                        self.arrangement.scroll_y = new_sy;
                    }
                    self.apply_marquee_select_clips(
                        start_content_x,
                        start_content_y,
                        current_window_x,
                        current_window_y,
                        additive,
                    );
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.state else {
            return;
        };
        self.update_snap_bypass(&ev.modifiers);
        if self.handle_automation_drag_move(drag, ev.position, cx) {
            return;
        }
        match drag {
            DragState::Volume { track_id, drag } => {
                self.set_track_volume(track_id, drag.value_at(ev.position), cx);
            }
            DragState::Pan { track_id, drag } => {
                self.set_track_pan(track_id, drag.value_at(ev.position), cx);
            }
            DragState::Send {
                track_id,
                return_id,
                drag,
            } => {
                self.set_send(track_id, return_id, drag.value_at(ev.position), cx);
            }
            DragState::MetronomeVolume(drag) => {
                self.drag_metronome_volume(drag.value_at(ev.position), cx);
            }
            DragState::PreviewVolume(drag) => {
                self.drag_preview_volume(drag.value_at(ev.position), cx);
            }
            DragState::Bpm { start_bpm, start_y } => {
                let dy: f32 = (start_y - ev.position.y).into();
                let new_bpm = (start_bpm + (dy as f64) * 0.4).round();
                self.set_bpm(new_bpm, cx);
            }
            DragState::MoveClip {
                track_id,
                clip_id,
                start_beat,
                start_x,
                start_scroll_x,
                has_dragged,
                ..
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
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
                let lx = self.arrangement.view.local_x(ev.position.x);
                let near_edge =
                    edge_autoscroll_velocity(lx, 0.0, self.arrangement.view.width(), 32.0).abs()
                        > 0.0;
                if updated || near_edge {
                    self.notify_arrangement(cx);
                }
            }
            DragState::MarqueeSelectClips {
                start_content_x,
                start_content_y,
                start_window_x,
                start_window_y,
                anchor_track_id,
                additive,
                has_dragged,
                ..
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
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
            DragState::ResizeClipRight {
                track_id,
                clip_id,
                orig_start_beat,
                orig_length_beats,
                start_x,
            } => {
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
            DragState::ResizeClipLeft {
                track_id,
                clip_id,
                orig_start_beat,
                orig_length_beats,
                orig_offset,
                orig_loop_length_beats,
                start_x,
            } => {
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
            DragState::MoveMidiNote {
                track_id,
                clip_id,
                note_idx,
                orig_pitch,
                orig_start_beat,
                orig_duration_beats,
                start_x,
                start_y,
                has_dragged,
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                let dx: f32 = (ev.position.x - start_x).into();
                let dy: f32 = (ev.position.y - start_y).into();
                if !has_dragged {
                    if dx.abs() < DRAG_THRESHOLD_PX && dy.abs() < DRAG_THRESHOLD_PX {
                        return;
                    }
                    self.drag.state = Some(DragState::MoveMidiNote {
                        track_id,
                        clip_id,
                        note_idx,
                        orig_pitch,
                        orig_start_beat,
                        orig_duration_beats,
                        start_x,
                        start_y,
                        has_dragged: true,
                    });
                }
                let snap = self.detail_snap_beats();
                let delta_beats = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;
                let snapped_anchor = snap_to_grid(orig_start_beat + delta_beats, snap).max(0.0);
                let beat_shift = snapped_anchor - orig_start_beat;
                let delta_rows = (dy / PIANO_ROW_H).round() as i32;

                let mut updated = false;
                if self.drag.notes.is_empty() {
                    let new_pitch = (orig_pitch as i32 - delta_rows)
                        .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                        as u8;
                    updated = self.project.update_midi_note(
                        track_id,
                        clip_id,
                        note_idx,
                        new_pitch,
                        snapped_anchor,
                        orig_duration_beats,
                    );
                } else {
                    for &(idx, orig) in &self.drag.notes {
                        let new_pitch = (orig.pitch as i32 - delta_rows)
                            .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                            as u8;
                        let new_start = (orig.start_beat + beat_shift).max(0.0);
                        if self.project.update_midi_note(
                            track_id,
                            clip_id,
                            idx,
                            new_pitch,
                            new_start,
                            orig.duration_beats,
                        ) {
                            updated = true;
                        }
                    }
                }
                if updated {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::ResizeMidiNote {
                track_id,
                clip_id,
                note_idx,
                orig_pitch,
                orig_start_beat,
                orig_duration_beats,
                edge,
                start_x,
                has_dragged,
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                let dx: f32 = (ev.position.x - start_x).into();
                if !has_dragged {
                    if dx.abs() < DRAG_THRESHOLD_PX {
                        return;
                    }
                    self.drag.state = Some(DragState::ResizeMidiNote {
                        track_id,
                        clip_id,
                        note_idx,
                        orig_pitch,
                        orig_start_beat,
                        orig_duration_beats,
                        edge,
                        start_x,
                        has_dragged: true,
                    });
                }
                let snap = self.detail_snap_beats();
                let min_len = min_length(snap);
                let delta_beats = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;

                let mut updated = false;
                match edge {
                    MidiNoteResizeEdge::End => {
                        let new_anchor_dur =
                            snap_to_grid(orig_duration_beats + delta_beats, snap).max(min_len);
                        let dur_shift = new_anchor_dur - orig_duration_beats;
                        if self.drag.notes.is_empty() {
                            updated = self.project.update_midi_note(
                                track_id,
                                clip_id,
                                note_idx,
                                orig_pitch,
                                orig_start_beat,
                                new_anchor_dur,
                            );
                        } else {
                            for &(idx, orig) in &self.drag.notes {
                                let new_dur = (orig.duration_beats + dur_shift).max(min_len);
                                if self.project.update_midi_note(
                                    track_id,
                                    clip_id,
                                    idx,
                                    orig.pitch,
                                    orig.start_beat,
                                    new_dur,
                                ) {
                                    updated = true;
                                }
                            }
                        }
                    }
                    MidiNoteResizeEdge::Start => {
                        let (new_anchor_start, new_anchor_dur) = resize_midi_note_start(
                            orig_start_beat,
                            orig_duration_beats,
                            delta_beats,
                            snap,
                            min_len,
                        );
                        let start_shift = new_anchor_start - orig_start_beat;
                        if self.drag.notes.is_empty() {
                            updated = self.project.update_midi_note(
                                track_id,
                                clip_id,
                                note_idx,
                                orig_pitch,
                                new_anchor_start,
                                new_anchor_dur,
                            );
                        } else {
                            for &(idx, orig) in &self.drag.notes {
                                let (new_start, new_dur) = shift_midi_note_start(
                                    orig.start_beat,
                                    orig.duration_beats,
                                    start_shift,
                                    min_len,
                                );
                                if self.project.update_midi_note(
                                    track_id,
                                    clip_id,
                                    idx,
                                    orig.pitch,
                                    new_start,
                                    new_dur,
                                ) {
                                    updated = true;
                                }
                            }
                        }
                    }
                }
                if updated {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::PanViewport { panel, pan } => {
                let dx: f32 = (ev.position.x - pan.start_x).into();
                let dy: f32 = (ev.position.y - pan.start_y).into();
                let scroll_x = (pan.orig_scroll_x - dx).max(0.0);
                if std::mem::replace(&mut self.viewport_mut(panel).scroll_x, scroll_x) != scroll_x {
                    self.pause_follow();
                }
                if pan.vertical {
                    let target_y = pan.orig_scroll_y - dy;
                    match panel {
                        ActivePanel::Arrangement => {
                            let _ = self.set_arrangement_scroll_y(target_y);
                        }
                        ActivePanel::ClipDetail => {
                            let _ = self.set_piano_roll_scroll_y(target_y);
                        }
                    }
                }
                match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                }
            }
            DragState::ScrubPlayhead {
                panel,
                clip_start_beat,
                snap,
                launch_playback,
                ..
            } => {
                self.drag.state = Some(DragState::ScrubPlayhead {
                    panel,
                    clip_start_beat,
                    last_window_x: ev.position.x,
                    snap,
                    launch_playback,
                });
                self.scrub_to_window_x(panel, clip_start_beat, ev.position.x, snap, launch_playback, cx);
            }
            DragState::SelectTimeRange {
                panel,
                track_id,
                clip_start_beat,
                anchor_beat,
                lane,
            } => {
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
            DragState::DrawMidiNote {
                track_id,
                clip_id,
                note_idx,
                pitch,
                start_beat,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let snap = self.detail_snap_beats();
                let new_dur = if dx <= 3.0 {
                    self.detail_default_note_len()
                } else {
                    let raw_dur = (dx / self.detail.view.px_per_beat.max(1.0)) as f64;
                    snap_to_grid_ceil(raw_dur, snap).max(min_length(snap))
                };
                if self
                    .project
                    .update_midi_note(track_id, clip_id, note_idx, pitch, start_beat, new_dur)
                {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::EditMidiLaneMarker {
                track_id,
                clip_id,
                lane,
                note_idx,
                start_y,
                lane_height,
                orig_norm,
                ..
            } => {
                // Fine-tune with Shift (0.25x sensitivity), standard 1:1 vertical drag otherwise.
                let dy: f32 = (start_y - ev.position.y).into();
                let sens = if ev.modifiers.shift { 0.25 } else { 1.0 };
                let delta_norm = (dy / lane_height.max(1.0)) * sens;
                let next_norm = (orig_norm + delta_norm).clamp(0.0, 1.0);
                self.drag.state = Some(DragState::EditMidiLaneMarker {
                    track_id,
                    clip_id,
                    lane,
                    note_idx,
                    start_y,
                    lane_height,
                    orig_norm,
                    current_norm: next_norm,
                });

                let mut changed = false;
                for &(idx, orig_note) in &self.drag.notes {
                    match lane {
                        MidiLaneKind::Velocity => {
                            let delta_vel = (delta_norm * 126.0).round() as i32;
                            let v = (orig_note.velocity as i32 + delta_vel).clamp(1, 127) as u8;
                            changed |= self.project.set_midi_note_velocity(track_id, clip_id, idx, v);
                        }
                        MidiLaneKind::Probability => {
                            let p = ((orig_note.probability + delta_norm).clamp(0.0, 1.0) * 100.0)
                                .round()
                                / 100.0;
                            changed |= self
                                .project
                                .set_midi_note_probability(track_id, clip_id, idx, p);
                        }
                    }
                }
                if changed {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::DrawMidiLane {
                track_id,
                clip_id,
                lane,
                start_x,
                start_y,
                prev_x,
                ramp,
                ..
            } => {
                let effective_ramp = ramp || ev.modifiers.alt;
                let end_y = if effective_ramp && ev.modifiers.shift {
                    start_y
                } else {
                    ev.position.y
                };
                self.drag.state = Some(DragState::DrawMidiLane {
                    track_id,
                    clip_id,
                    lane,
                    start_x,
                    start_y,
                    prev_x: ev.position.x,
                    current_x: ev.position.x,
                    current_y: end_y,
                    ramp: effective_ramp,
                });
                if effective_ramp {
                    let start_norm = self.midi_lane_norm_at_y(lane, start_y);
                    let end_norm = self.midi_lane_norm_at_y(lane, end_y);
                    let _ = self.apply_midi_lane_ramp(
                        track_id,
                        clip_id,
                        lane,
                        start_x,
                        start_norm,
                        ev.position.x,
                        end_norm,
                    );
                } else {
                    let norm = self.midi_lane_norm_at_y(lane, ev.position.y);
                    let _ = self.paint_midi_lane_span(
                        track_id,
                        clip_id,
                        lane,
                        prev_x,
                        ev.position.x,
                        norm,
                    );
                }
                self.notify_clip_detail(cx);
            }
            DragState::AdjustMidiLaneRandomAmount {
                lane,
                start_x,
                start_y,
                orig_vel_amount,
                orig_prob_amount,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let dy: f32 = (start_y - ev.position.y).into();
                let delta = dx + dy;
                match lane {
                    MidiLaneKind::Velocity => {
                        let next = (orig_vel_amount as f32 + delta * 0.5).round().clamp(1.0, 127.0)
                            as u8;
                        if next != self.midi_lanes.velocity_amount {
                            self.midi_lanes.velocity_amount = next;
                            self.notify_clip_detail(cx);
                        }
                    }
                    MidiLaneKind::Probability => {
                        let next = ((orig_prob_amount + delta * 0.005).clamp(0.05, 1.0) * 20.0)
                            .round()
                            / 20.0;
                        if (next - self.midi_lanes.probability_amount).abs() > 1e-4 {
                            self.midi_lanes.probability_amount = next;
                            self.notify_clip_detail(cx);
                        }
                    }
                }
            }
            DragState::MarqueeSelectNotes {
                track_id,
                clip_id,
                start_x,
                start_y,
                additive,
                has_dragged,
                ..
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                let dx = f32::from(ev.position.x - start_x).abs();
                let dy = f32::from(ev.position.y - start_y).abs();
                let dragged = has_dragged || dx >= DRAG_THRESHOLD_PX || dy >= DRAG_THRESHOLD_PX;
                self.drag.state = Some(DragState::MarqueeSelectNotes {
                    track_id,
                    clip_id,
                    start_x,
                    start_y,
                    current_x: ev.position.x,
                    current_y: ev.position.y,
                    additive,
                    has_dragged: dragged,
                });
                if dragged {
                    let b = self.detail.bounds.get();
                    let ppb = self.detail.view.px_per_beat.max(1.0);
                    let scroll_x = self.detail.view.scroll_x;
                    let scroll_y = self.detail.scroll_y;
                    let lx0 = f32::from(start_x - b.origin.x) + scroll_x;
                    let lx1 = f32::from(ev.position.x - b.origin.x) + scroll_x;
                    let ly0 = f32::from(start_y - b.origin.y) + scroll_y;
                    let ly1 = f32::from(ev.position.y - b.origin.y) + scroll_y;

                    let raw_start = (lx0 / ppb).max(0.0) as f64;
                    let raw_cur = (lx1 / ppb).max(0.0) as f64;
                    let snap = self.detail_snap_beats();
                    let snapped_start = Self::snap_beat(raw_start, snap);
                    let snapped_cur = Self::snap_beat(raw_cur, snap);
                    let sel_min = snapped_start.min(snapped_cur);
                    let sel_max = snapped_start.max(snapped_cur);
                    let has_time_frame = sel_max - sel_min > 1e-4;

                    let (beat_min, beat_max) = if has_time_frame {
                        (sel_min, sel_max)
                    } else {
                        (raw_start.min(raw_cur), raw_start.max(raw_cur))
                    };
                    let row_min = (ly0.min(ly1) / PIANO_ROW_H).floor() as i32;
                    let row_max = (ly0.max(ly1) / PIANO_ROW_H).floor() as i32;
                    let pitch_hi = (MAX_PITCH as i32 - row_min)
                        .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                        as u8;
                    let pitch_lo = (MAX_PITCH as i32 - row_max)
                        .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                        as u8;

                    self.selection.notes = if additive {
                        self.drag.marquee_notes.clone()
                    } else {
                        BTreeSet::new()
                    };
                    let mut origin = 0.0;
                    if let Some(clip) = self.project.clip(track_id, clip_id) {
                        origin = clip.timeline(self.project.bpm).origin();
                        if let ClipKind::Midi(midi) = &clip.kind {
                            for (idx, note) in midi.notes.iter().enumerate() {
                                let n_end = note.start_beat + note.duration_beats;
                                let time_hit = n_end > beat_min && note.start_beat < beat_max;
                                let pitch_hit = note.pitch >= pitch_lo && note.pitch <= pitch_hi;
                                if time_hit && pitch_hit {
                                    self.selection.notes.insert(idx);
                                }
                            }
                        }
                    }
                    if has_time_frame {
                        let abs_start = (origin + snapped_start).max(0.0);
                        let abs_cur = (origin + snapped_cur).max(0.0);
                        self.selection.time =
                            Some(TimeSelection::range(track_id, track_id, abs_start, abs_cur));
                        self.insert_marker_beat = abs_start.min(abs_cur);
                        self.selection.last_midi_timespan = Some((
                            track_id,
                            clip_id,
                            abs_start.min(abs_cur),
                            abs_start.max(abs_cur),
                        ));
                    } else {
                        self.selection.time = None;
                    }
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
            }
            DragState::AuditionPianoKey {
                track_id,
                active_pitch,
            } => {
                let ly = self.detail_content_y(ev.position.y);
                let row_idx = (ly / PIANO_ROW_H).floor() as i32;
                let new_pitch =
                    (MAX_PITCH as i32 - row_idx).clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
                if new_pitch != active_pitch {
                    self.send_live_midi(
                        track_id,
                        MidiEventKind::NoteOff {
                            channel: 0,
                            note: active_pitch,
                            velocity: 0,
                        },
                    );
                    self.send_live_midi(
                        track_id,
                        MidiEventKind::NoteOn {
                            channel: 0,
                            note: new_pitch,
                            velocity: 100,
                        },
                    );
                    self.drag.state = Some(DragState::AuditionPianoKey {
                        track_id,
                        active_pitch: new_pitch,
                    });
                    self.notify_clip_detail(cx);
                }
            }
            DragState::DragClipRegionStart {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.detail.view.px_per_beat.max(1.0);
                let is_audio = self
                    .project
                    .clip(track_id, clip_id)
                    .is_some_and(|c| matches!(c.kind, ClipKind::Audio(_)));
                let changed = if is_audio {
                    let bpm = self.project.bpm.max(1.0);
                    let px_per_sec = (ppb as f64) * bpm / 60.0;
                    let mut new_start_secs = (orig_start + (dx as f64) / px_per_sec).max(0.0);
                    if self.detail_snap_beats() > 0.0 {
                        let beat = new_start_secs * bpm / 60.0;
                        new_start_secs =
                            Self::snap_beat(beat, self.detail_snap_beats()) * 60.0 / bpm;
                    }
                    self.project.set_audio_clip_region(
                        track_id,
                        clip_id,
                        new_start_secs,
                        orig_end,
                        sync_clip_length,
                    )
                } else {
                    let snap = self.detail_snap_beats();
                    let min_len = min_length(snap);
                    let max_start = (orig_end - min_len).max(0.0);
                    let mut new_start_beats =
                        (orig_start + (dx as f64) / (ppb as f64)).clamp(0.0, max_start);
                    if snap > 0.0 {
                        new_start_beats = Self::snap_beat(new_start_beats, snap).clamp(0.0, max_start);
                    }
                    self.project.set_midi_clip_region(
                        track_id,
                        clip_id,
                        new_start_beats,
                        orig_end,
                        sync_clip_length,
                    )
                };
                if changed {
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragClipRegionEnd {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.detail.view.px_per_beat.max(1.0);
                let is_audio = self
                    .project
                    .clip(track_id, clip_id)
                    .is_some_and(|c| matches!(c.kind, ClipKind::Audio(_)));
                let changed = if is_audio {
                    let bpm = self.project.bpm.max(1.0);
                    let px_per_sec = (ppb as f64) * bpm / 60.0;
                    let mut new_end_secs =
                        (orig_end + (dx as f64) / px_per_sec).max(orig_start);
                    if self.detail_snap_beats() > 0.0 {
                        let beat = new_end_secs * bpm / 60.0;
                        new_end_secs =
                            Self::snap_beat(beat, self.detail_snap_beats()) * 60.0 / bpm;
                    }
                    self.project.set_audio_clip_region(
                        track_id,
                        clip_id,
                        orig_start,
                        new_end_secs,
                        sync_clip_length,
                    )
                } else {
                    let snap = self.detail_snap_beats();
                    let min_len = min_length(snap);
                    let mut new_end_beats =
                        (orig_end + (dx as f64) / (ppb as f64)).max(orig_start + min_len);
                    if snap > 0.0 {
                        new_end_beats =
                            Self::snap_beat(new_end_beats, snap).max(orig_start + min_len);
                    }
                    self.project.set_midi_clip_region(
                        track_id,
                        clip_id,
                        orig_start,
                        new_end_beats,
                        sync_clip_length,
                    )
                };
                if changed {
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragClipRegionSlide {
                track_id,
                clip_id,
                orig_start,
                region_dur,
                sync_clip_length,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.detail.view.px_per_beat.max(1.0);
                let bpm = self.project.bpm.max(1.0);
                let audio_buf_dur = self
                    .project
                    .clip(track_id, clip_id)
                    .and_then(|c| match &c.kind {
                        ClipKind::Audio(a) => Some(
                            a.timeline_duration_secs(bpm)
                                .max(a.region_start_secs(bpm) + region_dur),
                        ),
                        ClipKind::Midi(_) => None,
                    });
                let changed = if let Some(buf_dur) = audio_buf_dur {
                    let bpm = self.project.bpm.max(1.0);
                    let px_per_sec = (ppb as f64) * bpm / 60.0;
                    let max_start = (buf_dur - region_dur).max(0.0);
                    let mut new_start_secs =
                        (orig_start + (dx as f64) / px_per_sec).clamp(0.0, max_start);
                    if self.detail_snap_beats() > 0.0 {
                        let beat = new_start_secs * bpm / 60.0;
                        new_start_secs = (Self::snap_beat(beat, self.detail_snap_beats()) * 60.0
                            / bpm)
                            .clamp(0.0, max_start);
                    }
                    let new_end_secs = (new_start_secs + region_dur).min(buf_dur);
                    self.project.set_audio_clip_region(
                        track_id,
                        clip_id,
                        new_start_secs,
                        new_end_secs,
                        sync_clip_length,
                    )
                } else {
                    let snap = self.detail_snap_beats();
                    let mut new_start_beats =
                        (orig_start + (dx as f64) / (ppb as f64)).max(0.0);
                    if snap > 0.0 {
                        new_start_beats = Self::snap_beat(new_start_beats, snap).max(0.0);
                    }
                    let new_end_beats = new_start_beats + region_dur;
                    self.project.set_midi_clip_region(
                        track_id,
                        clip_id,
                        new_start_beats,
                        new_end_beats,
                        sync_clip_length,
                    )
                };
                if changed {
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragLoopStart {
                orig_start_beat,
                orig_end_beat,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.arrangement.view.px_per_beat.max(1.0);
                let snap = self.arrangement_snap_beats();
                let min_len = if snap > 0.0 {
                    snap.max(MIN_LENGTH_BEATS)
                } else {
                    MIN_LENGTH_BEATS
                };
                let max_start = (orig_end_beat - min_len).max(0.0);
                let mut new_start =
                    (orig_start_beat + (dx as f64) / (ppb as f64)).clamp(0.0, max_start);
                if snap > 0.0 {
                    new_start = Self::snap_beat(new_start, snap).clamp(0.0, max_start);
                }
                if self.project.set_loop_bounds(new_start, orig_end_beat) {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragLoopEnd {
                orig_start_beat,
                orig_end_beat,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.arrangement.view.px_per_beat.max(1.0);
                let snap = self.arrangement_snap_beats();
                let min_len = if snap > 0.0 {
                    snap.max(MIN_LENGTH_BEATS)
                } else {
                    MIN_LENGTH_BEATS
                };
                let min_end = orig_start_beat + min_len;
                let mut new_end = (orig_end_beat + (dx as f64) / (ppb as f64)).max(min_end);
                if snap > 0.0 {
                    new_end = Self::snap_beat(new_end, snap).max(min_end);
                }
                if self.project.set_loop_bounds(orig_start_beat, new_end) {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragLoopSlide {
                orig_start_beat,
                orig_length_beats,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.arrangement.view.px_per_beat.max(1.0);
                let snap = self.arrangement_snap_beats();
                let mut new_start = (orig_start_beat + (dx as f64) / (ppb as f64)).max(0.0);
                if snap > 0.0 {
                    new_start = Self::snap_beat(new_start, snap).max(0.0);
                }
                if self.project.set_loop_region(new_start, orig_length_beats) {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
            }
            // Handled by `handle_automation_drag_move` above.
            DragState::AutomationPoint { .. } | DragState::AutomationCurve { .. } => {}
            DragState::ResizeTrackHeight {
                track_id,
                start_y,
                start_h,
            } => {
                self.drag_track_height(track_id, start_y, start_h, ev.position.y, cx);
            }
            DragState::ScrollArrY {
                start_y,
                start_scroll_y,
                travel_px,
                max_scroll_y,
            } => {
                let dy = f32::from(ev.position.y - start_y);
                let delta = if travel_px > 1.0 {
                    dy * (max_scroll_y / travel_px)
                } else {
                    0.0
                };
                if self.set_arrangement_scroll_y(start_scroll_y + delta) {
                    self.notify_arrangement(cx);
                }
            }
            DragState::ScrollMixerX {
                start_x,
                start_scroll_x,
                travel_px,
                max_scroll_x,
            } => {
                let dx = f32::from(ev.position.x - start_x);
                let delta = if travel_px > 1.0 {
                    dx * (max_scroll_x / travel_px)
                } else {
                    0.0
                };
                if self.set_mixer_scroll_x(start_scroll_x + delta) {
                    self.notify_mixer(cx);
                }
            }
            DragState::ScrollPianoY {
                start_y,
                start_scroll_y,
                travel_px,
                max_scroll_y,
            } => {
                let dy = f32::from(ev.position.y - start_y);
                let delta = if travel_px > 1.0 {
                    dy * (max_scroll_y / travel_px)
                } else {
                    0.0
                };
                if self.set_piano_roll_scroll_y(start_scroll_y + delta) {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::DragWarpMarker {
                track_id,
                clip_id,
                marker_idx,
                start_x,
                orig_beat,
                shift_slide,
                ..
            } => {
                self.update_drag_warp_marker(
                    track_id,
                    clip_id,
                    marker_idx,
                    start_x,
                    orig_beat,
                    shift_slide,
                    ev.position.x,
                    cx,
                );
            }
            DragState::DragClipParam {
                track_id,
                clip_id,
                kind,
                start_y,
                orig_value,
            } => {
                self.update_drag_clip_param(
                    track_id,
                    clip_id,
                    kind,
                    start_y,
                    orig_value,
                    ev.position.y,
                    ev.modifiers.shift,
                    cx,
                );
            }
        }
    }

    pub(super) fn handle_mouse_up(&mut self, cx: &mut Context<Self>) {
        let mut pending_undo = self.drag.undo.take();
        if let Some(drag) = self.drag.state.take() {
            // A plain click on an automation breakpoint (no drag) deletes it.
            if let DragState::AutomationPoint {
                track_id,
                target,
                point_idx,
                has_dragged: false,
                ..
            } = drag
            {
                if self.delete_automation_point(track_id, target, point_idx) {
                    self.automation_point_just_deleted = true;
                    if let Some(Edit { label, .. }) = pending_undo.as_mut() {
                        *label = "Delete Automation Point".to_string();
                    }
                }
            }
            // Release any held audition piano key note.
            if let DragState::AuditionPianoKey {
                track_id,
                active_pitch,
            } = drag
            {
                self.send_live_midi(
                    track_id,
                    MidiEventKind::NoteOff {
                        channel: 0,
                        note: active_pitch,
                        velocity: 0,
                    },
                );
            }

            // Plain click without drag in Piano Roll select mode places the thin snapped highlight line.
            if let DragState::MarqueeSelectNotes {
                track_id,
                clip_id,
                start_x,
                has_dragged: false,
                ..
            } = drag
            {
                let b = self.detail.bounds.get();
                let lx = f32::from(start_x - b.origin.x).max(0.0) + self.detail.view.scroll_x;
                let rel_beat = Self::snap_beat(
                    (lx / self.detail.view.px_per_beat.max(1.0)) as f64,
                    self.detail_snap_beats(),
                );
                let clip_origin = self
                    .project
                    .clip(track_id, clip_id)
                    .map(|c| c.timeline(self.project.bpm).origin())
                    .unwrap_or(0.0);
                let arr_beat = (clip_origin + rel_beat).max(0.0);
                self.selection.time = Some(TimeSelection::point(track_id, arr_beat));
                self.set_insert_marker_beat(arr_beat, cx);
            }

            // Plain click without drag outside clips in Arrangement selects the track and
            // places the thin snapped highlight line (or clears selection on empty background).
            if let DragState::MarqueeSelectClips {
                anchor_track_id,
                start_window_x,
                additive,
                has_dragged: false,
                ..
            } = drag
            {
                if !additive {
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

            if let Some(edit) = pending_undo {
                let (changed, focus_after) = self.evaluate_drag_change(drag, &edit.before);
                if changed {
                    self.record_undo(edit.then_focus(focus_after));
                }
            }
            let move_tracks: Vec<TrackId> = self.drag.clips.iter().map(|&(tid, _, _)| tid).collect();
            self.drag.notes.clear();
            self.drag.clips.clear();
            self.drag.marquee_notes.clear();
            self.drag.marquee_clips.clear();
            self.drag.warp = None;
            self.drag.warp_map = None;

            match drag {
                DragState::ResizeClipRight { track_id, .. }
                | DragState::ResizeClipLeft { track_id, .. }
                | DragState::DragClipRegionStart { track_id, .. }
                | DragState::DragClipRegionEnd { track_id, .. }
                | DragState::DragClipRegionSlide { track_id, .. }
                | DragState::DrawMidiNote { track_id, .. } => {
                    self.sync_track_clips_only(track_id);
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::MoveMidiNote {
                    track_id,
                    has_dragged: true,
                    ..
                }
                | DragState::ResizeMidiNote {
                    track_id,
                    has_dragged: true,
                    ..
                } => {
                    self.sync_track_clips_only(track_id);
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
                DragState::DragWarpMarker {
                    track_id,
                    clip_id,
                    has_changed,
                    ..
                } => {
                    if has_changed {
                        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
                        self.notify_arrangement(cx);
                    }
                    self.notify_clip_detail(cx);
                }
                DragState::DragClipParam {
                    track_id,
                    clip_id,
                    kind,
                    ..
                } => {
                    if kind.requires_render() {
                        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
                    } else {
                        self.sync_track_clips_only(track_id);
                    }
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::MoveMidiNote {
                    has_dragged: false, ..
                }
                | DragState::ResizeMidiNote {
                    has_dragged: false, ..
                } => {
                    self.notify_clip_detail(cx);
                }
                DragState::MoveClip {
                    track_id,
                    has_dragged: true,
                    ..
                } => {
                    let mut seen = HashSet::new();
                    for tid in std::iter::once(track_id).chain(move_tracks) {
                        if seen.insert(tid) {
                            self.sync_track_clips_only(tid);
                            self.sync_track_automation(tid);
                        }
                    }
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::PanViewport { panel, .. } => match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                },
                DragState::ScrubPlayhead {
                    launch_playback, ..
                } => {
                    if launch_playback {
                        let start_samples = self.transport.sample_position;
                        self.play_from_samples(start_samples, None, cx);
                    } else {
                        self.wake_overlay();
                        self.notify_transport(cx);
                        self.notify_arrangement(cx);
                        self.notify_clip_detail(cx);
                    }
                }
                DragState::SelectTimeRange {
                    panel: ActivePanel::Arrangement,
                    ..
                }
                | DragState::MarqueeSelectClips { .. } => {
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::SelectTimeRange {
                    panel: ActivePanel::ClipDetail,
                    ..
                }
                | DragState::MarqueeSelectNotes { .. }
                | DragState::AuditionPianoKey { .. }
                | DragState::ScrollPianoY { .. }
                | DragState::AdjustMidiLaneRandomAmount { .. } => {
                    self.notify_clip_detail(cx);
                }
                DragState::EditMidiLaneMarker { track_id, .. }
                | DragState::DrawMidiLane { track_id, .. } => {
                    self.sync_track_clips_only(track_id);
                    self.notify_clip_detail(cx);
                }
                DragState::AutomationPoint { .. }
                | DragState::AutomationCurve { .. }
                | DragState::ResizeTrackHeight { .. }
                | DragState::ScrollArrY { .. } => {
                    self.notify_arrangement(cx);
                }
                DragState::DragLoopStart { .. }
                | DragState::DragLoopEnd { .. }
                | DragState::DragLoopSlide { .. } => {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
                DragState::ScrollMixerX { .. } => {
                    self.notify_mixer(cx);
                }
                DragState::MetronomeVolume { .. } | DragState::PreviewVolume { .. } => {
                    self.save_settings();
                }
                _ => {}
            }
        } else {
            self.drag.notes.clear();
            self.drag.clips.clear();
            self.drag.marquee_notes.clear();
            self.drag.marquee_clips.clear();
            self.drag.warp = None;
            self.drag.warp_map = None;
        }
    }

    pub(super) fn evaluate_drag_change(&self, drag: DragState, before: &Project) -> (bool, FocusTarget) {
        match drag {
            DragState::Volume { track_id, .. } => {
                let old_v = before.track(track_id).map(|t| t.volume).unwrap_or(0.0);
                let new_v = self
                    .project
                    .track(track_id)
                    .map(|t| t.volume)
                    .unwrap_or(0.0);
                (
                    (old_v - new_v).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Pan { track_id, .. } => {
                let old_p = before.track(track_id).map(|t| t.pan).unwrap_or(0.0);
                let new_p = self.project.track(track_id).map(|t| t.pan).unwrap_or(0.0);
                (
                    (old_p - new_p).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Send {
                track_id,
                return_id,
                ..
            } => {
                let get_send = |p: &Project| {
                    p.track(track_id)
                        .and_then(|t| t.sends.iter().find(|s| s.return_id == return_id))
                        .map(|s| s.amount)
                        .unwrap_or(0.0)
                };
                (
                    (get_send(before) - get_send(&self.project)).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Bpm { .. } => (
                (before.bpm - self.project.bpm).abs() > 1e-4,
                FocusTarget::Global,
            ),
            DragState::DragLoopStart { .. }
            | DragState::DragLoopEnd { .. }
            | DragState::DragLoopSlide { .. } => (
                (before.loop_start_beat - self.project.loop_start_beat).abs() > 1e-6
                    || (before.loop_length_beats - self.project.loop_length_beats).abs() > 1e-6,
                FocusTarget::Global,
            ),
            DragState::MoveClip {
                track_id, clip_id, ..
            }
            | DragState::ResizeClipLeft {
                track_id, clip_id, ..
            }
            | DragState::ResizeClipRight {
                track_id, clip_id, ..
            }
            | DragState::DragClipRegionStart {
                track_id, clip_id, ..
            }
            | DragState::DragClipRegionEnd {
                track_id, clip_id, ..
            }
            | DragState::DragClipRegionSlide {
                track_id, clip_id, ..
            } => {
                let old_c = before.clip(track_id, clip_id);
                let new_c = self.project.clip(track_id, clip_id);
                match (old_c, new_c) {
                    (Some(a), Some(b)) => {
                        let offset_changed = match (&a.kind, &b.kind) {
                            (ClipKind::Audio(aa), ClipKind::Audio(bb)) => {
                                (aa.offset_secs - bb.offset_secs).abs() > 1e-5
                                    || (aa.offset_beats - bb.offset_beats).abs() > 1e-5
                            }
                            (ClipKind::Midi(aa), ClipKind::Midi(bb)) => {
                                (aa.offset_beats - bb.offset_beats).abs() > 1e-5
                            }
                            _ => false,
                        };
                        let changed = (a.start_beat - b.start_beat).abs() > 1e-4
                            || (a.length_beats - b.length_beats).abs() > 1e-4
                            || (a.loop_length_beats - b.loop_length_beats).abs() > 1e-4
                            || offset_changed;
                        (
                            changed,
                            FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat: b.start_beat,
                            },
                        )
                    }
                    _ => (false, FocusTarget::Track { track_id }),
                }
            }
            DragState::DragWarpMarker {
                track_id, clip_id, ..
            }
            | DragState::DragClipParam {
                track_id, clip_id, ..
            } => {
                let old_c = before.clip(track_id, clip_id);
                let new_c = self.project.clip(track_id, clip_id);
                match (old_c, new_c) {
                    (Some(a), Some(b)) => {
                        let changed = match (&a.kind, &b.kind) {
                            (ClipKind::Audio(aa), ClipKind::Audio(bb)) => {
                                aa.warp != bb.warp
                                    || (aa.gain - bb.gain).abs() > 1e-5
                                    || (aa.transpose_semitones - bb.transpose_semitones).abs() > 1e-4
                            }
                            _ => false,
                        };
                        (
                            changed,
                            FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat: b.start_beat,
                            },
                        )
                    }
                    _ => (false, FocusTarget::Track { track_id }),
                }
            }
            DragState::MoveMidiNote {
                track_id,
                clip_id,
                note_idx,
                has_dragged,
                ..
            }
            | DragState::ResizeMidiNote {
                track_id,
                clip_id,
                note_idx,
                has_dragged,
                ..
            } => {
                if !has_dragged {
                    return (false, FocusTarget::Global);
                }
                let affected_indices: Vec<usize> = if self.drag.notes.is_empty() {
                    vec![note_idx]
                } else {
                    self.drag.notes.iter().map(|&(i, _)| i).collect()
                };
                let get_note = |p: &Project, i: usize| {
                    p.clip(track_id, clip_id).and_then(|c| {
                        if let ClipKind::Midi(m) = &c.kind {
                            m.notes.get(i).copied()
                        } else {
                            None
                        }
                    })
                };
                let changed = affected_indices.iter().any(|&i| {
                    match (get_note(before, i), get_note(&self.project, i)) {
                        (Some(a), Some(b)) => {
                            a.pitch != b.pitch
                                || (a.start_beat - b.start_beat).abs() > 1e-4
                                || (a.duration_beats - b.duration_beats).abs() > 1e-4
                        }
                        _ => false,
                    }
                });
                match get_note(&self.project, note_idx) {
                    Some(b) => (
                        changed,
                        FocusTarget::MidiNote {
                            track_id,
                            clip_id,
                            pitch: b.pitch,
                            start_beat: b.start_beat,
                            note_indices: affected_indices,
                        },
                    ),
                    None => (
                        false,
                        FocusTarget::Clip {
                            track_id,
                            clip_id,
                            start_beat: 0.0,
                        },
                    ),
                }
            }
            DragState::DrawMidiNote {
                track_id,
                clip_id,
                note_idx,
                pitch,
                start_beat,
                ..
            } => (
                true,
                FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch,
                    start_beat,
                    note_indices: vec![note_idx],
                },
            ),
            DragState::AutomationPoint {
                track_id, target, ..
            }
            | DragState::AutomationCurve {
                track_id, target, ..
            } => (
                self.automation_drag_changed(track_id, target, before),
                FocusTarget::Track { track_id },
            ),
            DragState::EditMidiLaneMarker {
                track_id,
                clip_id,
                note_idx,
                ..
            } => {
                let get_note = |p: &Project, i: usize| {
                    p.clip(track_id, clip_id).and_then(|c| {
                        if let ClipKind::Midi(m) = &c.kind {
                            m.notes.get(i).copied()
                        } else {
                            None
                        }
                    })
                };
                let affected_indices: Vec<usize> = if self.drag.notes.is_empty() {
                    vec![note_idx]
                } else {
                    self.drag.notes.iter().map(|&(i, _)| i).collect()
                };
                let changed = affected_indices.iter().any(|&i| {
                    match (get_note(before, i), get_note(&self.project, i)) {
                        (Some(a), Some(b)) => {
                            a.velocity != b.velocity || (a.probability - b.probability).abs() > 1e-4
                        }
                        _ => false,
                    }
                });
                match get_note(&self.project, note_idx) {
                    Some(b) => (
                        changed,
                        FocusTarget::MidiNote {
                            track_id,
                            clip_id,
                            pitch: b.pitch,
                            start_beat: b.start_beat,
                            note_indices: affected_indices,
                        },
                    ),
                    None => (
                        false,
                        FocusTarget::Clip {
                            track_id,
                            clip_id,
                            start_beat: 0.0,
                        },
                    ),
                }
            }
            DragState::DrawMidiLane {
                track_id, clip_id, ..
            } => {
                let changed = match (
                    before.clip(track_id, clip_id),
                    self.project.clip(track_id, clip_id),
                ) {
                    (Some(a), Some(b)) => match (&a.kind, &b.kind) {
                        (ClipKind::Midi(ma), ClipKind::Midi(mb)) => ma.notes != mb.notes,
                        _ => false,
                    },
                    _ => false,
                };
                (
                    changed,
                    FocusTarget::Clip {
                        track_id,
                        clip_id,
                        start_beat: 0.0,
                    },
                )
            }
            DragState::PanViewport { .. }
            | DragState::MetronomeVolume { .. }
            | DragState::PreviewVolume { .. }
            | DragState::ScrubPlayhead { .. }
            | DragState::SelectTimeRange { .. }
            | DragState::MarqueeSelectNotes { .. }
            | DragState::MarqueeSelectClips { .. }
            | DragState::AuditionPianoKey { .. }
            | DragState::ResizeTrackHeight { .. }
            | DragState::ScrollArrY { .. }
            | DragState::ScrollMixerX { .. }
            | DragState::ScrollPianoY { .. }
            | DragState::AdjustMidiLaneRandomAmount { .. } => (false, FocusTarget::Global),
        }
    }
}
