//! Everything done by dragging with the mouse.

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

use daw_core::{
    AutomationTarget, ClipId, DawHost, DeviceId, Edit, ExpressionKind, MidiEventKind, MidiNote, MixerParam, NoteKey, TrackId,
    WarpMap,
    WarpSettings,
};
use daw_ui::{PanSession, RegionDrag, ScrollbarDrag, SliderDrag, is_copy_mod};
use gpui_kit::*;

use super::warp::ClipParamDragKind;
use super::{
    ActivePanel, DawApp, EnvelopePart, EnvelopeTarget, MidiLaneKind, MidiNoteResizeEdge,
    TimeSelection, TrackPanel,
};

mod changes;
mod clips;
mod copies;
mod cursor;
mod devices;
mod expression;
mod mixer;
mod notes;
mod tracks;

pub(super) use cursor::DragCursor;

/// How far the pointer moves before a press becomes a drag.
pub(super) const DRAG_THRESHOLD_PX: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scrollbar {
    /// Down the tracks of the arrangement.
    Arrangement,
    /// Across the strips of the mixer.
    Mixer,
    /// Down the keys of the piano roll.
    PianoRoll,
    /// Down the lanes below it.
    MidiLanes,
}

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
        start_x: Pixels,
    },
    MoveMidiNote {
        key: NoteKey,
        orig_start_beat: f64,
        start: Point<Pixels>,
        has_dragged: bool,
    },
    ResizeMidiNote {
        key: NoteKey,
        orig_start_beat: f64,
        orig_length_beats: f64,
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
    /// Drawing a note, which goes on into the clips after its own.
    DrawMidiNote {
        key: NoteKey,
        /// Where it starts in the Clip Detail.
        beat: f64,
        start_x: Pixels,
    },
    /// Dragging the value of a note vertically, and with it those of the other selected notes.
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
    /// Freehand drawing or `Alt+Drag` linear ramp across the values in a lane.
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
    /// Dragging how far the lane randomizes.
    AdjustMidiLaneRandomAmount {
        lane: MidiLaneKind,
        start_x: Pixels,
        start_y: Pixels,
        orig_amount: f32,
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
    /// Dragging the region of a clip in the Clip Detail, and with it those of the other selected
    /// clip bars.
    ClipRegion {
        track_id: TrackId,
        clip_id: ClipId,
        region: RegionDrag,
        /// The clip bar that was clicked, unless the mouse moves.
        click: Option<((TrackId, ClipId), Modifiers)>,
    },
    LoopRegion(RegionDrag),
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
    /// Dragging a point or a segment of the envelope of a note.
    Envelope {
        target: EnvelopeTarget,
        start: Point<Pixels>,
        has_dragged: bool,
    },
    /// Drawing envelopes freehand over the notes under the pointer.
    DrawEnvelopes {
        kind: ExpressionKind,
        /// The note drawn over last.
        key: Option<NoteKey>,
        /// Where the pointer was before.
        from: Point<Pixels>,
        /// The beats of the Clip Detail drawn over so far.
        drawn: (f64, f64),
        /// `false` while the press may still be a click, which adds a point.
        has_dragged: bool,
    },
    /// Dragging a track to another place in a panel, and with it those selected together with it.
    MoveTrack {
        track_id: TrackId,
        panel: TrackPanel,
        start: Point<Pixels>,
        position: Point<Pixels>,
        /// `false` while the press may still be a click.
        has_dragged: bool,
        /// Whether a click leaves only this track selected, of several.
        click_selects: bool,
    },
    /// Dragging a device to another place in its chain, and with it the other selected ones.
    MoveDevice {
        track_id: TrackId,
        device_id: DeviceId,
        start: Point<Pixels>,
        position: Point<Pixels>,
        /// `false` while the press may still be a click.
        has_dragged: bool,
        /// Whether a click leaves only this device selected, of several.
        click_selects: bool,
    },
    /// Dragging a track header's bottom border to resize its Arrangement row.
    ResizeTrackHeight {
        track_id: TrackId,
        start_y: Pixels,
        start_h: f32,
    },
    /// Dragging a control on the card of a device.
    DeviceControl {
        device_id: DeviceId,
        param_id: u32,
        before: f64,
        drag: SliderDrag,
    },
    /// Dragging the edge above the Devices Panel.
    ResizeDevices {
        start_y: Pixels,
        start_h: f32,
    },
    /// Dragging the edge below the clip bars.
    ResizeClipBars {
        start_y: Pixels,
        start_h: f32,
    },
    Scroll {
        bar: Scrollbar,
        drag: ScrollbarDrag,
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
    /// Whether the mouse was pressed on a control of a track or device, which does not drag it.
    pub pressed_control: bool,
    /// Whether the mouse was pressed on the card of a device.
    pub(super) pressed_card: bool,
    /// Becomes an undo step if the drag changes something.
    pub(super) undo: Option<Edit>,
    /// Dragged clips, or copies of clips, and their place before the drag.
    pub clips: Vec<(TrackId, ClipId, f64)>,
    /// Dragged notes, or copies of notes, as they were before the drag. While a note is drawn, that
    /// note and what goes on in other clips.
    pub notes: Vec<(NoteKey, MidiNote)>,
    /// What each of `clips` is a copy of, while copies are dragged.
    copied_clips: Vec<ClipId>,
    /// What each of `notes` is a copy of, while copies are dragged.
    copied_notes: Vec<NoteKey>,
    /// Selected before the marquee, which extends it.
    pub(super) marquee_base: Option<TimeSelection>,
    /// Selected before the marquee, which adds to it.
    pub marquee_notes: BTreeSet<NoteKey>,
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
            pressed_control: false,
            pressed_card: false,
            undo: None,
            clips: Vec::new(),
            notes: Vec::new(),
            copied_clips: Vec::new(),
            copied_notes: Vec::new(),
            marquee_base: None,
            marquee_notes: BTreeSet::new(),
            warp: None,
            warp_map: None,
            scrub_scroll_scheduled: false,
            scroll_scheduled: false,
            last_scroll: Instant::now(),
        }
    }
}
impl Drag {
    /// Drop what the drag started from.
    fn forget_origins(&mut self) {
        self.notes.clear();
        self.clips.clear();
        self.copied_clips.clear();
        self.copied_notes.clear();
        self.marquee_notes.clear();
        self.marquee_base = None;
        self.warp = None;
        self.warp_map = None;
    }
}

impl<H: DawHost> DawApp<H> {
    pub(super) fn handle_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.state else {
            return;
        };
        self.sync_drag_cursor(cx);
        self.update_snap_bypass(&ev.modifiers);
        if self.handle_automation_drag_move(drag, ev.position, cx) {
            return;
        }
        match drag {
            DragState::Volume { track_id, drag } => {
                self.drag_mixer_param(track_id, MixerParam::Volume, drag.value_at(ev.position), cx);
            }
            DragState::Pan { track_id, drag } => {
                self.drag_mixer_param(track_id, MixerParam::Pan, drag.value_at(ev.position), cx);
            }
            DragState::Send {
                track_id,
                return_id,
                drag,
            } => {
                let param = MixerParam::Send(return_id);
                self.drag_mixer_param(track_id, param, drag.value_at(ev.position), cx);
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
            DragState::MoveClip { .. } => self.drag_clips(drag, ev, cx),
            DragState::MarqueeSelectClips { .. } => self.drag_clip_marquee(drag, ev, cx),
            DragState::ResizeClipRight { .. } => self.drag_clip_end(drag, ev, cx),
            DragState::ResizeClipLeft { .. } => self.drag_clip_start(drag, ev, cx),
            DragState::SelectTimeRange { .. } => self.drag_time_range(drag, ev, cx),
            DragState::MoveMidiNote { .. } => self.drag_notes(drag, ev, cx),
            DragState::ResizeMidiNote { .. } => self.drag_note_edge(drag, ev, cx),
            DragState::DrawMidiNote { .. } => self.drag_new_note(drag, ev, cx),
            DragState::MarqueeSelectNotes { .. } => self.drag_note_marquee(drag, ev, cx),
            DragState::AuditionPianoKey { .. } => self.drag_piano_key(drag, ev, cx),
            DragState::EditMidiLaneMarker { .. } => self.drag_lane_marker(drag, ev, cx),
            DragState::DrawMidiLane { .. } => self.drag_lane_line(drag, ev, cx),
            DragState::AdjustMidiLaneRandomAmount { .. } => self.drag_random_amount(drag, ev, cx),
            DragState::Envelope { .. } => self.drag_envelope(drag, ev, cx),
            DragState::DrawEnvelopes { .. } => self.draw_envelopes(drag, ev.position, cx),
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
                self.notify_panel(panel, cx);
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
            DragState::ClipRegion {
                track_id,
                clip_id,
                region,
                click,
            } => {
                let x = ev.position.x;
                if let Some((_, modifiers)) = click {
                    if f32::from(x - region.pointer_x).abs() < DRAG_THRESHOLD_PX {
                        return;
                    }
                    self.drag_pressed_clip_bar((track_id, clip_id), &modifiers, cx);
                }
                self.drag_clip_region(track_id, clip_id, region, x, cx);
            }
            DragState::DeviceControl { device_id, param_id, drag, .. } => {
                self.drag_control(device_id, param_id, drag.value_at(ev.position), cx);
            }
            DragState::ResizeDevices { start_y, start_h } => {
                self.drag_devices_height(start_h + f32::from(start_y - ev.position.y), cx);
            }
            DragState::ResizeClipBars { start_y, start_h } => {
                self.drag_clip_bars_height(start_y, start_h, ev.position.y, cx);
            }
            DragState::LoopRegion(region) => {
                let snap = self.arrangement_snap_beats();
                let (start, end) =
                    region.region_at(ev.position.x, self.arrangement.view.px_per_beat, snap);
                if self.project.set_loop_bounds(start, end) {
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
            DragState::MoveTrack { .. } => self.drag_track(drag, ev, cx),
            DragState::MoveDevice { .. } => self.drag_device(drag, ev, cx),
            DragState::Scroll { bar, drag } => {
                let scroll = drag.scroll_at(ev.position);
                let moved = match bar {
                    Scrollbar::Arrangement => self.set_arrangement_scroll_y(scroll),
                    Scrollbar::Mixer => self.set_mixer_scroll_x(scroll),
                    Scrollbar::PianoRoll => self.set_piano_roll_scroll_y(scroll),
                    Scrollbar::MidiLanes => self.set_midi_lanes_scroll(scroll),
                };
                if moved {
                    self.notify_scrolled(bar, cx);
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
        self.set_drag_copies(is_copy_mod(&ev.modifiers), cx);
    }

    fn notify_scrolled(&self, bar: Scrollbar, cx: &mut Context<Self>) {
        match bar {
            Scrollbar::Arrangement => self.notify_arrangement(cx),
            Scrollbar::Mixer => self.notify_mixer(cx),
            Scrollbar::PianoRoll | Scrollbar::MidiLanes => self.notify_clip_detail(cx),
        }
    }

    pub(super) fn handle_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.drop_copies(cx);
        let mut undo = self.drag.undo.take();
        if let Some(drag) = self.drag.state.take() {
            self.finish_click(drag, undo.as_mut(), cx);
            if let Some(edit) = undo {
                let (changed, focus_after) = self.evaluate_drag_change(drag, &edit.before);
                if changed {
                    self.crop_clips_under_drag(drag);
                    self.record_undo(edit.then_focus(focus_after));
                }
            }
            self.finish_drag(drag, cx);
        }
        self.sync_drag_cursor(cx);
        self.drag.forget_origins();
    }

    /// What a press does that did not become a drag, or that only lasts while the button is down.
    fn finish_click(&mut self, drag: DragState, undo: Option<&mut Edit>, cx: &mut Context<Self>) {
        match drag {
            DragState::ClipRegion { click: Some((clip, modifiers)), .. } => {
                self.select_clip_bar(clip, &modifiers, cx);
            }
            // A plain click on an automation breakpoint deletes it.
            DragState::AutomationPoint {
                track_id,
                target,
                point_idx,
                has_dragged: false,
                ..
            } => {
                if self.delete_automation_point(track_id, target, point_idx, cx) {
                    self.point_just_deleted = true;
                    if let Some(edit) = undo {
                        edit.label = "Delete Automation Point".to_string();
                    }
                }
            }
            DragState::Envelope {
                target: EnvelopeTarget { key, kind, part: EnvelopePart::Point(index), .. },
                has_dragged: false,
                ..
            } => {
                if self.delete_expression_point(key, kind, index) {
                    self.point_just_deleted = true;
                    if let Some(edit) = undo {
                        edit.label = format!("Delete {} Point", kind.label());
                    }
                }
            }
            DragState::DrawEnvelopes { kind, drawn, has_dragged, .. } => {
                if has_dragged {
                    self.thin_drawn_envelopes(kind, drawn);
                }
                if let Some(edit) = undo {
                    if !has_dragged {
                        edit.label = format!("Add {} Point", kind.label());
                    }
                    edit.focus_before = self.expression_change(&edit.before).1;
                }
            }
            DragState::AuditionPianoKey {
                track_id,
                active_pitch,
            } => {
                self.send_live_midi(
                    track_id,
                    MidiEventKind::NoteOff {
                        channel: 0,
                        note: active_pitch,
                        velocity: 0,
                    },
                );
            }
            DragState::MarqueeSelectNotes {
                track_id,
                start_x,
                has_dragged: false,
                ..
            } => self.click_beside_notes(track_id, start_x, cx),
            DragState::MarqueeSelectClips {
                anchor_track_id,
                start_window_x,
                additive: false,
                has_dragged: false,
                ..
            } => self.click_beside_clips(anchor_track_id, start_window_x, cx),
            DragState::MoveTrack { track_id, has_dragged: false, click_selects: true, .. } => {
                self.select_track(track_id, cx);
            }
            DragState::MoveDevice { device_id, has_dragged: false, click_selects: true, .. } => {
                self.select_device(Some(device_id), cx);
            }
            // The name of a clip whose audio is missing leads to the file.
            DragState::MoveClip {
                track_id,
                clip_id,
                has_dragged: false,
                ..
            } => {
                let clip = self.project.clip(track_id, clip_id);
                if let Some(daw_core::ClipKind::Audio(audio)) = clip.map(|clip| &clip.kind)
                    && audio.is_missing()
                {
                    self.show_project_audio(audio.file, cx);
                }
            }
            _ => {}
        }
    }

    /// Send what the drag changed to the engine and show it everywhere.
    fn finish_drag(&mut self, drag: DragState, cx: &mut Context<Self>) {
        let moved_tracks: Vec<TrackId> = self.drag.clips.iter().map(|&(tid, _, _)| tid).collect();
        match drag {
            DragState::ResizeClipRight { track_id, .. }
            | DragState::ResizeClipLeft { track_id, .. } => {
                self.sync_track_clips_only(track_id);
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
            DragState::ClipRegion { .. } => {
                self.sync_tracks_clips_only(moved_tracks);
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
            DragState::DrawMidiNote { .. }
            | DragState::MoveMidiNote {
                has_dragged: true, ..
            }
            | DragState::ResizeMidiNote {
                has_dragged: true, ..
            } => {
                let tracks: Vec<TrackId> =
                    self.drag.notes.iter().map(|(key, _)| key.track_id).collect();
                self.sync_tracks_clips_only(tracks);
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
                for tid in std::iter::once(track_id).chain(moved_tracks) {
                    if seen.insert(tid) {
                        self.sync_track_clips_only(tid);
                        self.sync_track_automation(tid, cx);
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
            | DragState::ResizeClipBars { .. }
            | DragState::AdjustMidiLaneRandomAmount { .. } => {
                self.notify_clip_detail(cx);
            }
            DragState::EditMidiLaneMarker { track_id, .. }
            | DragState::DrawMidiLane { track_id, .. } => {
                self.sync_track_clips_only(track_id);
                self.notify_clip_detail(cx);
            }
            DragState::Envelope { .. } | DragState::DrawEnvelopes { .. } => {
                let tracks: Vec<TrackId> =
                    self.drag.notes.iter().map(|(key, _)| key.track_id).collect();
                self.sync_tracks_clips_only(tracks);
                self.notify_clip_detail(cx);
            }
            DragState::AutomationPoint { .. }
            | DragState::AutomationCurve { .. }
            | DragState::ResizeTrackHeight { .. } => {
                self.notify_arrangement(cx);
            }
            DragState::LoopRegion(_) => {
                self.sync_loop_to_engine();
                self.notify_arrangement(cx);
            }
            DragState::MoveTrack { .. } => self.drop_track(drag, cx),
            DragState::MoveDevice { .. } => self.drop_device(drag, cx),
            DragState::DeviceControl { device_id, param_id, before, .. } => {
                self.finish_control_drag(device_id, param_id, before, cx);
            }
            DragState::ResizeDevices { .. } => {
                self.save_settings();
                cx.notify();
            }
            DragState::Scroll { bar, .. } => self.notify_scrolled(bar, cx),
            DragState::MetronomeVolume { .. } | DragState::PreviewVolume { .. } => {
                self.save_settings();
            }
            DragState::Volume { .. }
            | DragState::Pan { .. }
            | DragState::Send { .. }
            | DragState::Bpm { .. }
            | DragState::MoveClip {
                has_dragged: false, ..
            } => {}
        }
    }
}
