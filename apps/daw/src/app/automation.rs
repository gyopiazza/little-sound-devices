//! Arrangement automation: lane management, device/parameter choosers, and
//! breakpoint editing (add / move / delete points, Alt-drag segment curves).

use std::collections::HashMap;
use std::sync::Arc;

use daw_core::{
    AutomationLane, AutomationTarget, AutomationValueKind, DeviceId, FocusTarget, MixerParam,
    PluginHost, PluginInstance as _, PluginParamInfo, Project, Track, TrackId, TrackKind,
};
use daw_ui::{envelope_y_to_value, hit_test_envelope_point};
use gpui_kit::*;

use super::{DawApp, DragState};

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
        MixerParam::Pan => "Track Panning".to_string(),
        MixerParam::Active => "Track Activator".to_string(),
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
        if let Some(track) = self.project.track_mut(track_id) {
            track.automation_expanded = !track.automation_expanded;
            self.open_automation_menu = None;
            cx.notify();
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
                    params.push(MixerParam::Active);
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
            cx.notify();
            return;
        };
        if track.automation_lane(target).is_some() {
            self.status_message = Some("This parameter already has an automation lane".into());
            if let Some(t) = self.project.track_mut(track_id) {
                t.automation_expanded = true;
            }
            cx.notify();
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
            }
            let focus = FocusTarget::Track { track_id };
            self.record_undo(
                "Add Automation Lane",
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
            cx.notify();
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
            cx.notify();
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
        cx.notify();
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

    /// Pointer down on an automation lane body:
    /// - on a breakpoint: drag it (double-click deletes it),
    /// - `Alt` on a segment: drag to bend its curve,
    /// - elsewhere: add a snapped breakpoint and drag it.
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
        self.project.selected_track = track_id;
        let lane_top = f32::from(lane_bounds.origin.y);
        let lane_h = f32::from(lane_bounds.size.height);
        let origin_x = f32::from(lane_bounds.origin.x);
        let mouse_x = f32::from(ev.position.x);
        let mouse_y = f32::from(ev.position.y);
        let ppb = self.arrangement_view.px_per_beat.max(1.0);
        let scroll_x = self.arrangement_view.scroll_x;
        let raw_beat = (((mouse_x - origin_x) + scroll_x) / ppb).max(0.0) as f64;
        let value = envelope_y_to_value(mouse_y, lane_top, lane_h);

        let Some(lane) = self
            .project
            .track(track_id)
            .and_then(|t| t.automation_lane(target))
        else {
            return;
        };
        let hit = hit_test_envelope_point(
            lane, mouse_x, mouse_y, origin_x, lane_top, lane_h, ppb, scroll_x,
        );
        let focus = FocusTarget::Track { track_id };

        if let Some(point_idx) = hit {
            if ev.click_count >= 2 {
                let before = self.project.clone();
                if let Some(l) = self
                    .project
                    .track_mut(track_id)
                    .and_then(|t| t.automation_lane_mut(target))
                {
                    l.remove_point(point_idx);
                }
                self.sync_track_automation(track_id);
                self.record_undo(
                    "Delete Automation Point",
                    before,
                    focus.clone(),
                    focus,
                    HashMap::new(),
                    HashMap::new(),
                );
                cx.notify();
                return;
            }
            let point_x = origin_x + (lane.points[point_idx].beat as f32) * ppb - scroll_x;
            self.begin_drag_undo("Move Automation Point", focus);
            self.drag_state = Some(DragState::AutomationPoint {
                track_id,
                target,
                point_idx,
                lane_top: px(lane_top),
                lane_h,
                grab_dx: mouse_x - point_x,
                has_dragged: false,
            });
            cx.notify();
            return;
        }

        if ev.modifiers.alt && !lane.kind.is_discrete() {
            if let Some(seg_idx) = lane.segment_at(raw_beat) {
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
                cx.notify();
                return;
            }
        }

        let beat = Self::snap_beat(raw_beat, self.arrangement_snap_beats());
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
        self.drag_state = Some(DragState::AutomationPoint {
            track_id,
            target,
            point_idx,
            lane_top: px(lane_top),
            lane_h,
            grab_dx: 0.0,
            has_dragged: true,
        });
        cx.notify();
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
                ..
            } => {
                let ppb = self.arrangement_view.px_per_beat.max(1.0);
                let lx = self.arrangement_view.local_x(pos.x) - grab_dx;
                let raw_beat = ((lx + self.arrangement_view.scroll_x) / ppb).max(0.0) as f64;
                let beat = Self::snap_beat(raw_beat, self.arrangement_snap_beats());
                let value = envelope_y_to_value(f32::from(pos.y), f32::from(lane_top), lane_h);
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
                    cx.notify();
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
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    /// Whether an automation drag changed the lane (for undo recording).
    pub(super) fn automation_drag_changed(
        &self,
        track_id: TrackId,
        target: AutomationTarget,
        before: &Project,
    ) -> bool {
        let lane_of = |p: &Project| {
            p.track(track_id)
                .and_then(|t| t.automation_lane(target))
                .cloned()
        };
        lane_of(before) != lane_of(&self.project)
    }
}
