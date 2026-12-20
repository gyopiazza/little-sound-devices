//! Arrangement automation: lane management, device/parameter choosers, and
//! breakpoint editing (add / move / delete points, Alt-drag segment curves).

use std::collections::HashMap;
use std::sync::Arc;

use daw_core::{
    AutomationLane, AutomationTarget, AutomationValueKind, ClipId, DeviceId, FocusTarget,
    MixerParam, PluginHost, PluginInstance as _, PluginParamInfo, Project, Track, TrackId,
    TrackKind, move_automation_ranges,
};
use daw_ui::{automation_value_to_y, automation_y_to_value, hit_test_automation_point};
use gpui_kit::*;

use crate::ui::arrangement::{AUTOMATION_LANE_H, arrangement_track_y_range};

use super::{ActivePanel, AutomationSection, DawApp, DawClipboard, DragState, TimeSelection};

/// Vertical distance (px) from the envelope line that still counts as "on the line".
const LINE_HIT_PX: f32 = 5.0;

/// What the pointer is over in an automation lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneHover {
    /// A breakpoint (drag to move, click to delete).
    Point,
    /// The envelope line (click to add a breakpoint).
    Line,
    /// `Alt` over a sloped segment (drag to bend it).
    Curve,
    /// Off the line (drag to select a time range).
    Select,
}

/// Result of classifying a pointer position over a lane.
struct LaneHit {
    hover: LaneHover,
    /// Point index for [`LaneHover::Point`], segment index for [`LaneHover::Curve`].
    index: Option<usize>,
    raw_beat: f64,
}

/// Device column of the track header automation chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationDevice {
    Mixer,
    Device(DeviceId),
}

/// Currently chosen (device, parameter) in a track's automation chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutomationPick {
    pub device: AutomationDevice,
    pub target: Option<AutomationTarget>,
}

impl Default for AutomationPick {
    fn default() -> Self {
        Self {
            device: AutomationDevice::Mixer,
            target: Some(AutomationTarget::Mixer(MixerParam::Volume)),
        }
    }
}

/// Which automation chooser dropdown is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationMenuKind {
    Device,
    Parameter,
}

/// Open automation chooser dropdown (rendered at the root so it never clips).
#[derive(Debug, Clone, Copy)]
pub struct AutomationMenuState {
    pub track_id: TrackId,
    pub kind: AutomationMenuKind,
    pub anchor: Point<Pixels>,
}

/// One selectable automation parameter.
#[derive(Debug, Clone)]
pub struct AutomationParamOption {
    pub target: AutomationTarget,
    pub name: String,
    pub kind: AutomationValueKind,
    /// Current parameter value (normalized), used as the lane's initial flat line.
    pub current: f32,
}

/// Display name of a mixer parameter (send names follow their Return track).
pub fn mixer_param_label(project: &Project, param: MixerParam) -> String {
    match param {
        MixerParam::Volume => "Track Volume".to_string(),
        MixerParam::Pan => "Track Pan".to_string(),
        MixerParam::Mute => "Track Mute".to_string(),
        MixerParam::Send(return_id) => project
            .track(return_id)
            .map(|r| format!("Send {}", r.name))
            .unwrap_or_else(|| "Send".to_string()),
    }
}

/// `(device name, parameter name)` labels for a lane on `track`.
pub fn automation_lane_labels(
    project: &Project,
    track: &Track,
    lane: &AutomationLane,
) -> (String, String) {
    match lane.target {
        AutomationTarget::Mixer(param) => ("Mixer".to_string(), mixer_param_label(project, param)),
        AutomationTarget::Device { device_id, .. } => (
            track
                .devices
                .iter()
                .find(|d| d.id == device_id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "Device".to_string()),
            lane.param_name.clone(),
        ),
    }
}

/// Current (non-automated) value of a lane's parameter, normalized — the flat line shown
/// before the first breakpoint is added.
pub fn automation_fallback_value(track: &Track, lane: &AutomationLane) -> f32 {
    match lane.target {
        AutomationTarget::Mixer(param) => param.current_normalized(track),
        AutomationTarget::Device { .. } => lane.default_value,
    }
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    /// Fold / unfold a track's automation lanes (view state only, no undo entry).
    pub fn toggle_track_automation_expanded(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        track.automation_expanded = !track.automation_lanes_visible();
        let expanded = track.automation_expanded;
        if expanded {
            track.collapsed = false;
        }
        let had_menu = self.open_automation_menu.take().is_some();
        if expanded {
            self.ensure_arrangement_track_visible(track_id, true);
        }
        if had_menu {
            cx.notify();
        } else {
            self.notify_arrangement(cx);
        }
    }

    /// The track's chooser selection, falling back to Mixer/Volume when the chosen device
    /// no longer exists.
    pub fn automation_pick(&self, track: &Track) -> AutomationPick {
        let pick = self
            .automation_picks
            .get(&track.id)
            .copied()
            .unwrap_or_default();
        match pick.device {
            AutomationDevice::Device(id) if !track.devices.iter().any(|d| d.id == id) => {
                AutomationPick::default()
            }
            _ => pick,
        }
    }

    /// Query (and cache) a hosted plugin's automatable parameters.
    pub fn refresh_plugin_params(&mut self, device_id: DeviceId) -> Arc<[PluginParamInfo]> {
        let params: Arc<[PluginParamInfo]> = self
            .plugin_instances
            .get(&device_id)
            .map(|inst| Arc::from(inst.parameters()))
            .unwrap_or_else(|| Arc::from([]));
        if params.is_empty() {
            if let Some(cached) = self.plugin_param_cache.get(&device_id) {
                return Arc::clone(cached);
            }
        }
        self.plugin_param_cache
            .insert(device_id, Arc::clone(&params));
        params
    }

    /// Parameters selectable for `device` on `track` (uses the plugin parameter cache).
    pub fn automation_param_options(
        &self,
        track: &Track,
        device: AutomationDevice,
    ) -> Vec<AutomationParamOption> {
        match device {
            AutomationDevice::Mixer => {
                let mut params = vec![MixerParam::Volume, MixerParam::Pan];
                if track.kind != TrackKind::Master {
                    params.push(MixerParam::Mute);
                }
                params.extend(track.sends.iter().map(|s| MixerParam::Send(s.return_id)));
                params
                    .into_iter()
                    .map(|param| AutomationParamOption {
                        target: AutomationTarget::Mixer(param),
                        name: mixer_param_label(&self.project, param),
                        kind: param.value_kind(),
                        current: param.current_normalized(track),
                    })
                    .collect()
            }
            AutomationDevice::Device(device_id) => self
                .plugin_param_cache
                .get(&device_id)
                .map(|params| {
                    params
                        .iter()
                        .map(|p| AutomationParamOption {
                            target: AutomationTarget::Device {
                                device_id,
                                param_id: p.id,
                            },
                            name: p.name.clone(),
                            kind: p.value_kind(),
                            current: p.value_normalized as f32,
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn open_automation_chooser(
        &mut self,
        track_id: TrackId,
        kind: AutomationMenuKind,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.open_automation_menu {
            if open.track_id == track_id && open.kind == kind {
                self.open_automation_menu = None;
                cx.notify();
                return;
            }
        }
        self.open_routing_menu = None;
        if kind == AutomationMenuKind::Parameter {
            if let Some(track) = self.project.track(track_id) {
                if let AutomationDevice::Device(device_id) = self.automation_pick(track).device {
                    self.refresh_plugin_params(device_id);
                }
            }
        }
        self.open_automation_menu = Some(AutomationMenuState {
            track_id,
            kind,
            anchor,
        });
        cx.notify();
    }

    pub fn close_automation_chooser(&mut self, cx: &mut Context<Self>) {
        if self.open_automation_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Choose the device column; selects that device's first parameter.
    pub fn set_automation_pick_device(
        &mut self,
        track_id: TrackId,
        device: AutomationDevice,
        cx: &mut Context<Self>,
    ) {
        if let AutomationDevice::Device(device_id) = device {
            self.refresh_plugin_params(device_id);
        }
        let Some(track) = self.project.track(track_id) else {
            return;
        };
        let target = self
            .automation_param_options(track, device)
            .first()
            .map(|o| o.target);
        self.automation_picks
            .insert(track_id, AutomationPick { device, target });
        self.open_automation_menu = None;
        cx.notify();
    }

    pub fn set_automation_pick_param(
        &mut self,
        track_id: TrackId,
        target: AutomationTarget,
        cx: &mut Context<Self>,
    ) {
        let device = match target {
            AutomationTarget::Mixer(_) => AutomationDevice::Mixer,
            AutomationTarget::Device { device_id, .. } => AutomationDevice::Device(device_id),
        };
        self.automation_picks.insert(
            track_id,
            AutomationPick {
                device,
                target: Some(target),
            },
        );
        self.open_automation_menu = None;
        cx.notify();
    }

    /// Add a lane for the track's chosen (device, parameter) and unfold the track.
    pub fn add_automation_lane_from_pick(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let Some(track) = self.project.track(track_id) else {
            return;
        };
        let pick = self.automation_pick(track);
        let Some(target) = pick.target else {
            self.status_message = Some("Choose a parameter to automate first".to_string());
            self.notify_transport(cx);
            return;
        };
        if track.automation_lane(target).is_some() {
            self.status_message = Some("This parameter already has an automation lane".into());
            if let Some(t) = self.project.track_mut(track_id) {
                t.automation_expanded = true;
                t.collapsed = false;
            }
            self.ensure_arrangement_track_visible(track_id, true);
            self.notify_arrangement(cx);
            self.notify_transport(cx);
            return;
        }
        let Some(option) = self
            .automation_param_options(track, pick.device)
            .into_iter()
            .find(|o| o.target == target)
        else {
            return;
        };

        let before = self.project.clone();
        let lane = AutomationLane::new(target, option.name, option.kind, option.current);
        if self.project.add_automation_lane(track_id, lane) {
            if let Some(t) = self.project.track_mut(track_id) {
                t.automation_expanded = true;
                t.collapsed = false;
            }
            self.ensure_arrangement_track_visible(track_id, true);
            let focus = FocusTarget::Track { track_id };
            self.record_undo(
                "Add Automation Lane",
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
            self.notify_arrangement(cx);
        }
    }

    pub fn remove_automation_lane(
        &mut self,
        track_id: TrackId,
        target: AutomationTarget,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if self.project.remove_automation_lane(track_id, target) {
            self.sync_track_automation(track_id);
            let focus = FocusTarget::Track { track_id };
            self.record_undo(
                "Remove Automation Lane",
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
            self.notify_arrangement(cx);
        }
    }

    /// Delete every breakpoint of a lane (keeps the lane).
    pub fn clear_automation_lane(
        &mut self,
        track_id: TrackId,
        target: AutomationTarget,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let Some(lane) = self
            .project
            .track_mut(track_id)
            .and_then(|t| t.automation_lane_mut(target))
        else {
            return;
        };
        if lane.points.is_empty() {
            return;
        }
        lane.points.clear();
        self.sync_track_automation(track_id);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(
            "Clear Automation",
            before,
            focus.clone(),
            focus,
            HashMap::new(),
            HashMap::new(),
        );
        self.notify_arrangement(cx);
    }

    /// Push one track's envelopes to the audio thread (cheap; no full track sync).
    pub fn sync_track_automation(&mut self, track_id: TrackId) {
        let Some(track) = self.project.track(track_id) else {
            return;
        };
        if let Some(ref mut eng) = self.engine {
            eng.sync_track_automation(track);
        }
    }

    /// Classify the pointer over a lane (Live-style: points can only be added on the line).
    fn lane_hit(
        &self,
        track_id: TrackId,
        target: AutomationTarget,
        pos: Point<Pixels>,
        alt: bool,
        bounds: Bounds<Pixels>,
    ) -> Option<LaneHit> {
        let track = self.project.track(track_id)?;
        let lane = track.automation_lane(target)?;
        let top = f32::from(bounds.origin.y);
        let h = f32::from(bounds.size.height);
        let origin_x = f32::from(bounds.origin.x);
        let (x, y) = (f32::from(pos.x), f32::from(pos.y));
        let ppb = self.arrangement_view.px_per_beat.max(1.0);
        let scroll_x = self.arrangement_view.scroll_x;
        let raw_beat = (((x - origin_x) + scroll_x) / ppb).max(0.0) as f64;
        if let Some(idx) = hit_test_automation_point(lane, x, y, origin_x, top, h, ppb, scroll_x) {
            return Some(LaneHit {
                hover: LaneHover::Point,
                index: Some(idx),
                raw_beat,
            });
        }
        if alt && !lane.kind.is_discrete() {
            if let Some(seg) = lane.segment_at(raw_beat) {
                let (p0, p1) = (lane.points[seg], lane.points[seg + 1]);
                if (p0.value - p1.value).abs() > 1e-4 {
                    return Some(LaneHit {
                        hover: LaneHover::Curve,
                        index: Some(seg),
                        raw_beat,
                    });
                }
            }
        }
        let fallback = automation_fallback_value(track, lane);
        let line_y = automation_value_to_y(lane.display_value_at(raw_beat, fallback), top, h);
        let hover = if (y - line_y).abs() <= LINE_HIT_PX {
            LaneHover::Line
        } else {
            LaneHover::Select
        };
        Some(LaneHit {
            hover,
            index: None,
            raw_beat,
        })
    }

    /// Pointer moved over a lane: update the hover kind (cursor) when it changes.
    pub fn automation_lane_hover(
        &mut self,
        track_id: TrackId,
        target: AutomationTarget,
        ev: &MouseMoveEvent,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.drag_state.is_some() {
            return;
        }
        let hover = self
            .lane_hit(track_id, target, ev.position, ev.modifiers.alt, bounds)
            .map(|h| (track_id, target, h.hover));
        if hover != self.automation_hover {
            self.automation_hover = hover;
            self.notify_arrangement(cx);
        }
    }

    /// Pointer down on an automation lane body (Live-style):
    /// - on a breakpoint: drag it (a click without dragging deletes it),
    /// - `Alt` on a sloped segment: drag to bend its curve,
    /// - on the line: add a snapped breakpoint on the line and drag it,
    /// - off the line: make a time selection in the lane (double-click adds a point there).
    pub fn automation_lane_mouse_down(
        &mut self,
        track_id: TrackId,
        target: AutomationTarget,
        ev: &MouseDownEvent,
        lane_bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.update_snap_bypass(&ev.modifiers);
        self.open_automation_menu = None;
        self.track_selection_active = false;
        self.project.selected_track = track_id;
        if std::mem::take(&mut self.automation_point_just_deleted) && ev.click_count >= 2 {
            return;
        }
        let lane_top = f32::from(lane_bounds.origin.y);
        let lane_h = f32::from(lane_bounds.size.height);
        let origin_x = f32::from(lane_bounds.origin.x);
        let mouse_x = f32::from(ev.position.x);
        let mouse_y = f32::from(ev.position.y);
        let ppb = self.arrangement_view.px_per_beat.max(1.0);
        let scroll_x = self.arrangement_view.scroll_x;

        let Some(hit) = self.lane_hit(track_id, target, ev.position, ev.modifiers.alt, lane_bounds)
        else {
            return;
        };
        let Some(track) = self.project.track(track_id) else {
            return;
        };
        let Some(lane) = track.automation_lane(target) else {
            return;
        };
        let fallback = automation_fallback_value(track, lane);
        let focus = FocusTarget::Track { track_id };

        match (hit.hover, hit.index) {
            (LaneHover::Point, Some(point_idx)) => {
                self.time_selection = None;
                let point_x = origin_x + (lane.points[point_idx].beat as f32) * ppb - scroll_x;
                self.begin_drag_undo("Move Automation Point", focus);
                self.drag_state = Some(DragState::AutomationPoint {
                    track_id,
                    target,
                    point_idx,
                    lane_top: px(lane_top),
                    lane_h,
                    grab_dx: mouse_x - point_x,
                    start: ev.position,
                    has_dragged: false,
                });
                self.notify_arrangement(cx);
            }
            (LaneHover::Curve, Some(seg_idx)) => {
                self.time_selection = None;
                let (p0, p1) = (lane.points[seg_idx], lane.points[seg_idx + 1]);
                self.begin_drag_undo("Curve Automation", focus);
                self.drag_state = Some(DragState::AutomationCurve {
                    track_id,
                    target,
                    seg_idx,
                    start_y: ev.position.y,
                    start_curve: p0.curve,
                    // Dragging up bends a rising segment upward (and a falling one too).
                    direction: if p1.value >= p0.value { -1.0 } else { 1.0 },
                    lane_h,
                });
                self.notify_arrangement(cx);
            }
            (LaneHover::Line, _) if ev.click_count >= 2 => {}
            (hover, _) if hover == LaneHover::Line || ev.click_count >= 2 => {
                self.time_selection = None;
                let beat = Self::snap_beat(hit.raw_beat, self.arrangement_snap_beats());
                // On the line the new point sits on the line; a double-click off the line
                // drops it where the pointer is.
                let value = if hover == LaneHover::Line {
                    lane.display_value_at(beat, fallback)
                } else {
                    automation_y_to_value(mouse_y, lane_top, lane_h)
                };
                self.begin_drag_undo("Add Automation Point", focus);
                let Some(l) = self
                    .project
                    .track_mut(track_id)
                    .and_then(|t| t.automation_lane_mut(target))
                else {
                    return;
                };
                let point_idx = l.insert_point(beat, value);
                self.sync_track_automation(track_id);
                let point_x = origin_x + (beat as f32) * ppb - scroll_x;
                self.drag_state = Some(DragState::AutomationPoint {
                    track_id,
                    target,
                    point_idx,
                    lane_top: px(lane_top),
                    lane_h,
                    grab_dx: mouse_x - point_x,
                    start: ev.position,
                    has_dragged: true,
                });
                self.notify_arrangement(cx);
            }
            _ => self.start_lane_time_select(track_id, target, hit.raw_beat, cx),
        }
    }

    /// Begin a time selection inside an automation lane (edit commands then apply only
    /// to that lane's envelope).
    fn start_lane_time_select(
        &mut self,
        track_id: TrackId,
        target: AutomationTarget,
        raw_beat: f64,
        cx: &mut Context<Self>,
    ) {
        let beat = Self::snap_beat(raw_beat, self.arrangement_snap_beats());
        self.selected_clips.clear();
        self.track_selection_active = false;
        self.time_selection = Some(TimeSelection {
            track_id,
            end_track_id: track_id,
            anchor_beat: beat,
            head_beat: beat,
            lane: Some(target),
            head_lane: Some(target),
        });
        self.set_insert_marker_beat(beat, cx);
        self.drag_state = Some(DragState::SelectTimeRange {
            panel: ActivePanel::Arrangement,
            track_id,
            clip_start_beat: 0.0,
            anchor_beat: beat,
            lane: Some(target),
        });
        self.notify_arrangement(cx);
    }

    /// Re-place the envelope sections under clips that moved since `before` (automation
    /// follows its clips, like Live with "Lock Envelopes" off). Recomputed from `before`
    /// so repeated calls during a drag never accumulate.
    pub(super) fn carry_clip_automation(&mut self, before: &Project, clips: &[(TrackId, ClipId)]) {
        let mut tracks: Vec<TrackId> = clips.iter().map(|&(tid, _)| tid).collect();
        tracks.sort();
        tracks.dedup();
        for tid in tracks {
            let Some(orig) = before.track(tid) else {
                continue;
            };
            if !orig.automation.iter().any(AutomationLane::is_active) {
                continue;
            }
            let moves: Vec<(f64, f64, f64)> = clips
                .iter()
                .filter(|&&(t, _)| t == tid)
                .filter_map(|&(_, cid)| {
                    let was = before.clip(tid, cid)?;
                    let now = self.project.clip(tid, cid)?;
                    ((now.start_beat - was.start_beat).abs() > 1e-9).then_some((
                        was.start_beat,
                        was.length_beats,
                        now.start_beat,
                    ))
                })
                .collect();
            let mut lanes = orig.automation.clone();
            move_automation_ranges(&mut lanes, &moves);
            let changed = self
                .project
                .track_mut(tid)
                .is_some_and(|t| {
                    let changed = t.automation != lanes;
                    t.automation = lanes;
                    changed
                });
            if changed {
                self.sync_track_automation(tid);
            }
        }
    }

    /// Envelope sections under each clip, relative to `origin` (copied along with clips).
    pub(super) fn clip_automation_sections(
        &self,
        clips: &[(TrackId, f64, f64)],
        origin: f64,
    ) -> Vec<AutomationSection> {
        clips
            .iter()
            .filter_map(|&(tid, start, len)| {
                let lanes = self.project.extract_track_automation(tid, start, start + len);
                (!lanes.is_empty()).then(|| AutomationSection {
                    offset: (start - origin).max(0.0),
                    length: len,
                    lanes,
                })
            })
            .collect()
    }

    /// Lanes covered by a lane time selection, in track order (anchor lane through the
    /// lane the drag ended on). Empty for selections on the clip row.
    pub fn selected_lane_targets(&self, sel: &TimeSelection) -> Vec<AutomationTarget> {
        let Some(anchor) = sel.lane else {
            return Vec::new();
        };
        let Some(track) = self.project.track(sel.track_id) else {
            return Vec::new();
        };
        let index_of = |t: AutomationTarget| track.automation.iter().position(|l| l.target == t);
        let Some(a) = index_of(anchor) else {
            return Vec::new();
        };
        let h = sel.head_lane.and_then(index_of).unwrap_or(a);
        track.automation[a.min(h)..=a.max(h)]
            .iter()
            .map(|l| l.target)
            .collect()
    }

    /// Lane of `track_id` under window `y` (clamped to its first / last lane), used to
    /// extend a lane time selection vertically (works for User, Return, and Master tracks).
    pub(super) fn lane_at_window_y(&self, track_id: TrackId, y: Pixels) -> Option<AutomationTarget> {
        let tracks_b = self.arrangement_tracks_bounds.get();
        let view_h = f32::from(tracks_b.size.height);
        let content_y = f32::from(y - tracks_b.origin.y) + self.arrangement_scroll_y();
        let track = self.project.track(track_id)?;
        if !track.automation_lanes_visible() || track.automation.is_empty() {
            return None;
        }
        let (top, main_h, _) = arrangement_track_y_range(&self.project, track_id, view_h)?;
        let rel = content_y - top - main_h;
        let idx = (rel / AUTOMATION_LANE_H)
            .floor()
            .clamp(0.0, (track.automation.len() - 1) as f32) as usize;
        Some(track.automation[idx].target)
    }

    /// Copy the envelopes inside a lane time selection (one or more lanes).
    pub(super) fn copy_lane_selection(&mut self, sel: TimeSelection, cx: &mut Context<Self>) {
        let targets = self.selected_lane_targets(&sel);
        let Some(track) = self.project.track(sel.track_id) else {
            return;
        };
        let lanes: Vec<AutomationLane> = targets
            .iter()
            .filter_map(|&t| track.automation_lane(t))
            .map(|lane| AutomationLane {
                points: lane.extract_range(sel.start(), sel.end()),
                ..lane.clone()
            })
            .collect();
        if lanes.iter().all(|l| l.points.is_empty()) {
            self.status_message = Some("No automation in the selection".into());
            cx.notify();
            return;
        }
        let len = sel.end() - sel.start();
        let count = lanes.len();
        self.clipboard = Some(DawClipboard::Automation {
            length_beats: len,
            lanes,
        });
        self.status_message = Some(if count == 1 {
            format!("Copied {len:.2} beats of automation")
        } else {
            format!("Copied {len:.2} beats of automation from {count} lanes")
        });
        cx.notify();
    }

    /// Paste copied envelope sections at the selection start (or the snapped playhead).
    ///
    /// - one copied lane goes into the selected lane, whatever its parameter (like Live),
    ///   or into the same parameter's lane;
    /// - several lanes go into the lanes with the same parameters when the destination
    ///   track has them all, otherwise in order starting at the selected lane.
    pub(super) fn paste_automation(
        &mut self,
        length_beats: f64,
        sections: Vec<AutomationLane>,
        cx: &mut Context<Self>,
    ) {
        let (track_id, at, anchor) = match self.time_selection {
            Some(sel) => (
                sel.track_id,
                sel.start(),
                self.selected_lane_targets(&sel).first().copied(),
            ),
            None => (
                self.project.selected_track,
                Self::snap_beat(self.current_playhead_beat(), self.arrangement_snap_beats()),
                None,
            ),
        };
        let Some(track) = self.project.track(track_id) else {
            return;
        };
        let dest: Vec<AutomationTarget> = track.automation.iter().map(|l| l.target).collect();
        let all_match = sections.iter().all(|s| dest.contains(&s.target));
        let mapped: Vec<AutomationLane> = if sections.len() == 1 {
            let target = anchor.unwrap_or(sections[0].target);
            sections
                .into_iter()
                .filter(|_| dest.contains(&target))
                .map(|s| AutomationLane { target, ..s })
                .collect()
        } else if all_match {
            sections
        } else {
            let first = anchor
                .and_then(|a| dest.iter().position(|&t| t == a))
                .unwrap_or(0);
            sections
                .into_iter()
                .zip(dest.iter().skip(first))
                .map(|(s, &target)| AutomationLane { target, ..s })
                .collect()
        };
        if mapped.is_empty() {
            self.status_message =
                Some("Select an automation lane to paste automation into".into());
            cx.notify();
            return;
        }
        let pasted: Vec<usize> = mapped
            .iter()
            .filter_map(|l| dest.iter().position(|&t| t == l.target))
            .collect();
        let before = self.project.clone();
        if self
            .project
            .paste_track_automation(track_id, at, length_beats, &mapped)
        {
            let lo = pasted.iter().min().map(|&i| dest[i]);
            let hi = pasted.iter().max().map(|&i| dest[i]);
            self.time_selection = Some(TimeSelection {
                track_id,
                end_track_id: track_id,
                anchor_beat: at,
                head_beat: at + length_beats,
                lane: lo,
                head_lane: hi,
            });
            self.finish_automation_edit("Paste Automation", track_id, before, cx);
        }
    }

    /// Delete the envelopes inside a lane time selection.
    pub(super) fn delete_lane_selection(&mut self, sel: TimeSelection, cx: &mut Context<Self>) {
        let targets = self.selected_lane_targets(&sel);
        let before = self.project.clone();
        let mut changed = false;
        if let Some(track) = self.project.track_mut(sel.track_id) {
            for target in targets {
                if let Some(l) = track.automation_lane_mut(target) {
                    changed |= l.clear_range(sel.start(), sel.end());
                }
            }
        }
        if changed {
            self.finish_automation_edit("Delete Automation", sel.track_id, before, cx);
        }
    }

    /// Duplicate the envelopes inside a lane time selection right after it.
    pub(super) fn duplicate_lane_selection(&mut self, sel: TimeSelection, cx: &mut Context<Self>) {
        let targets = self.selected_lane_targets(&sel);
        let (s, e) = (sel.start(), sel.end());
        let before = self.project.clone();
        let mut changed = false;
        if let Some(track) = self.project.track_mut(sel.track_id) {
            for target in targets {
                if let Some(l) = track.automation_lane_mut(target) {
                    let section = l.extract_range(s, e);
                    changed |= !section.is_empty() && l.replace_range(e, e - s, &section);
                }
            }
        }
        if changed {
            self.time_selection = Some(TimeSelection {
                anchor_beat: e,
                head_beat: e + (e - s),
                ..sel
            });
            self.finish_automation_edit("Duplicate Automation", sel.track_id, before, cx);
        }
    }

    fn finish_automation_edit(
        &mut self,
        label: &str,
        track_id: TrackId,
        before: Project,
        cx: &mut Context<Self>,
    ) {
        self.sync_track_automation(track_id);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(
            label,
            before,
            focus.clone(),
            focus,
            HashMap::new(),
            HashMap::new(),
        );
        self.status_message = None;
        self.notify_arrangement(cx);
        self.notify_transport(cx);
    }

    /// Root pointer-move handling for automation drags. Returns `true` if handled.
    pub(super) fn handle_automation_drag_move(
        &mut self,
        drag: DragState,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        match drag {
            DragState::AutomationPoint {
                track_id,
                target,
                point_idx,
                lane_top,
                lane_h,
                grab_dx,
                start,
                has_dragged,
            } => {
                // Ignore tiny jitter so clicking a point (to delete it) never nudges it.
                const DRAG_THRESHOLD_PX: f32 = 4.0;
                if !has_dragged
                    && f32::from(pos.x - start.x).abs() < DRAG_THRESHOLD_PX
                    && f32::from(pos.y - start.y).abs() < DRAG_THRESHOLD_PX
                {
                    return true;
                }
                let ppb = self.arrangement_view.px_per_beat.max(1.0);
                let lx = self.arrangement_view.local_x(pos.x) - grab_dx;
                let raw_beat = ((lx + self.arrangement_view.scroll_x) / ppb).max(0.0) as f64;
                let beat = Self::snap_beat(raw_beat, self.arrangement_snap_beats());
                let value = automation_y_to_value(f32::from(pos.y), f32::from(lane_top), lane_h);
                let moved = self
                    .project
                    .track_mut(track_id)
                    .and_then(|t| t.automation_lane_mut(target))
                    .is_some_and(|l| l.move_point(point_idx, beat, value));
                if let Some(DragState::AutomationPoint { has_dragged, .. }) =
                    self.drag_state.as_mut()
                {
                    *has_dragged = true;
                }
                if moved {
                    self.sync_track_automation(track_id);
                    self.notify_arrangement(cx);
                }
                true
            }
            DragState::AutomationCurve {
                track_id,
                target,
                seg_idx,
                start_y,
                start_curve,
                direction,
                lane_h,
            } => {
                let dy = f32::from(pos.y - start_y) / lane_h.max(1.0);
                let curve = start_curve + dy * 2.0 * direction;
                let changed = self
                    .project
                    .track_mut(track_id)
                    .and_then(|t| t.automation_lane_mut(target))
                    .is_some_and(|l| l.set_curve(seg_idx, curve));
                if changed {
                    self.sync_track_automation(track_id);
                    self.notify_arrangement(cx);
                }
                true
            }
            _ => false,
        }
    }

    /// Remove one breakpoint and push the lane to the engine.
    pub(super) fn delete_automation_point(
        &mut self,
        track_id: TrackId,
        target: AutomationTarget,
        point_idx: usize,
    ) -> bool {
        let removed = self
            .project
            .track_mut(track_id)
            .and_then(|t| t.automation_lane_mut(target))
            .is_some_and(|l| l.remove_point(point_idx));
        if removed {
            self.sync_track_automation(track_id);
        }
        removed
    }

    /// Whether an automation drag changed the lane (for undo recording).
    pub(super) fn automation_drag_changed(
        &self,
        track_id: TrackId,
        target: AutomationTarget,
        before: &Project,
    ) -> bool {
        let before_lane = before
            .track(track_id)
            .and_then(|t| t.automation_lane(target));
        let after_lane = self
            .project
            .track(track_id)
            .and_then(|t| t.automation_lane(target));
        before_lane != after_lane
    }
}
