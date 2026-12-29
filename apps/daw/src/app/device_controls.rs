//! The controls on the cards of the Devices Panel: which parameters are there, what they show, and
//! changing them.
//!
//! Asking a plugin for its parameters is slow and may hold up its audio, so what the cards show is
//! kept in [`DawApp::control_values`] until something changes the plugin, and only read again when
//! the panel is drawn.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use daw_core::{
    AutomationLane, AutomationTarget, ControlKind, DawHost, DeviceControl, DeviceId, DeviceSlot, DevicesConfig, Edit, EngineCommand,
    FocusTarget, MeterLevel, PARAM_EPSILON, ParamChange, PluginFormat, PluginInstance as _, PluginParamInfo,
    automatic_controls, snap_to_step,
};
use daw_ui::SliderDrag;
use gpui_kit::*;

use super::{DawApp, DragState};
use crate::ui::devices::{devices_panel_h, rows_for_height};

/// What a control shows.
pub(super) struct ControlValue {
    normalized: f64,
    /// `None` until the plugin is asked.
    text: Option<SharedString>,
    automated: bool,
}

pub(super) type ControlValues = HashMap<DeviceId, HashMap<u32, ControlValue>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlState {
    Ready,
    /// Automation moves the parameter, so there is no use in setting it by hand.
    Automated,
    /// The plugin is not there, or has no such parameter.
    Missing,
}

/// A control as it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownControl {
    pub param_id: u32,
    pub name: SharedString,
    pub kind: ControlKind,
    pub step_count: u32,
    pub bipolar: bool,
    pub value: f32,
    pub text: SharedString,
    pub state: ControlState,
    /// What automation does with the parameter.
    pub lane: Option<Arc<AutomationLane>>,
}

fn find_param(params: &[PluginParamInfo], id: u32) -> Option<&PluginParamInfo> {
    params.iter().find(|p| p.id == id)
}

impl<H: DawHost> DawApp<H> {
    // -------------------------------------------------------------------------
    // What the cards show
    // -------------------------------------------------------------------------

    pub fn device_slot(&self, device_id: DeviceId) -> Option<&DeviceSlot> {
        let track = self.project.track_of_device(device_id)?;
        track.devices.iter().find(|slot| slot.id == device_id)
    }

    fn known_params(&self, device_id: DeviceId) -> &[PluginParamInfo] {
        self.plugin_param_cache.get(&device_id).map_or(&[], |params| &params[..])
    }

    /// Whether the plugin of a device is known to have no parameters.
    pub fn has_no_params(&self, device_id: DeviceId) -> bool {
        self.plugin_param_cache.get(&device_id).is_some_and(|params| params.is_empty())
    }

    /// The controls of a device: those the user has picked, or else those it shows by itself.
    pub fn controls_of(&self, slot: &DeviceSlot) -> Vec<DeviceControl> {
        match &slot.controls {
            Some(controls) => controls.clone(),
            None => {
                let suggested = self.suggested_params.get(&slot.id).map_or(&[][..], Vec::as_slice);
                automatic_controls(self.known_params(slot.id), suggested)
            }
        }
    }

    pub fn shown_controls(&self, slot: &DeviceSlot) -> Vec<ShownControl> {
        let params = self.known_params(slot.id);
        let values = self.control_values.get(&slot.id);
        // Otherwise the overlay draws what moves.
        let follows = self.transport.is_playing && !self.overlay_active();
        let beat = self.current_playhead_beat();
        let shown = |control: DeviceControl| {
            let param = find_param(params, control.param_id);
            let value = values.and_then(|values| values.get(&control.param_id));
            let step_count = param.map_or(0, |p| p.step_count);
            let is_automated = value.is_some_and(|v| v.automated);
            let lane = is_automated.then(|| self.lane_of(slot.id, control.param_id)).flatten();
            let resting = value.map_or(0.0, |v| v.normalized as f32);
            ShownControl {
                param_id: control.param_id,
                kind: match param {
                    Some(_) => control.kind_for(step_count),
                    None => control.kind.unwrap_or(ControlKind::Knob),
                },
                step_count,
                bipolar: param.is_some_and(|p| p.bipolar),
                value: match lane {
                    Some(lane) if follows => lane.display_value_at(beat, resting),
                    _ => resting,
                },
                lane: lane.map(|lane| Arc::new(lane.clone())),
                text: value.and_then(|v| v.text.clone()).unwrap_or_default(),
                state: match (param, value) {
                    (Some(_), Some(value)) if value.automated => ControlState::Automated,
                    (Some(_), Some(_)) => ControlState::Ready,
                    _ => ControlState::Missing,
                },
                name: param.map_or(control.name, |p| p.name.clone()).into(),
            }
        };
        self.controls_of(slot).into_iter().map(shown).collect()
    }

    /// The cards are about to show the devices of another track.
    pub(super) fn watch_shown_devices(&mut self) {
        let shown = self.project.selected_track;
        if self.watched_track.replace(shown) != Some(shown)
            && let Some(engine) = &mut self.engine
        {
            engine.send(EngineCommand::WatchDevices(shown));
        }
    }

    pub fn device_meter(&self, device_id: DeviceId) -> MeterLevel {
        let mut levels = self.meters.device_meters.iter();
        levels.find(|(id, _)| *id == device_id).map(|(_, level)| *level).unwrap_or_default()
    }

    /// Read what the cards of the selected track are about to show and do not know yet.
    pub(super) fn read_control_values(&mut self) {
        let Some(track) = self.project.track(self.project.selected_track) else {
            return;
        };
        for slot in track.devices.clone() {
            if self.plugin_instances.contains_key(&slot.id) {
                self.read_values_of(&slot);
            }
        }
    }

    fn read_values_of(&mut self, slot: &DeviceSlot) {
        let automated: HashSet<u32> = self.automated_params(slot.id);
        let controls = self.controls_of(slot);
        // Automation leaves a parameter anywhere.
        let is_unknown = |values: &HashMap<u32, ControlValue>| {
            let let_go = values.iter().any(|(id, value)| value.automated && !automated.contains(id));
            let is_new = |id: &u32| automated.contains(id) && !values.contains_key(id);
            let known = self.known_params(slot.id);
            let mut shown = controls.iter().map(|c| c.param_id);
            let_go || shown.any(|id| is_new(&id) && find_param(known, id).is_some())
        };
        if self.control_values.get(&slot.id).is_none_or(is_unknown) {
            self.refresh_plugin_params(slot.id);
            self.control_values.insert(slot.id, HashMap::new());
        }
        let controls = self.controls_of(slot);
        let Some(params) = self.plugin_param_cache.get(&slot.id).map(Arc::clone) else {
            return;
        };
        let (Some(instance), Some(values)) =
            (self.plugin_instances.get(&slot.id), self.control_values.get_mut(&slot.id))
        else {
            return;
        };
        let mut unread = Vec::new();
        for param in controls.iter().filter_map(|c| find_param(&params, c.param_id)) {
            let value = values.entry(param.id).or_insert(ControlValue {
                normalized: param.value_normalized,
                text: None,
                automated: false,
            });
            value.automated = automated.contains(&param.id);
            if value.text.is_none() {
                unread.push((param, value.normalized));
            }
        }
        if unread.is_empty() {
            return;
        }
        let asked: Vec<(u32, f64)> = unread.iter().map(|(param, value)| (param.id, *value)).collect();
        for ((param, _), text) in unread.iter().zip(instance.parameter_texts(&asked)) {
            if let Some(value) = values.get_mut(&param.id) {
                let text = text.map(|text| param.with_unit(&text));
                value.text = Some(text.unwrap_or_default().into());
            }
        }
    }

    /// Something changed the plugin: read its parameters again before they are drawn.
    pub(super) fn forget_control_values(&mut self, device_id: DeviceId, cx: &mut Context<Self>) {
        if self.control_values.remove(&device_id).is_some() {
            self.notify_devices(cx);
        }
    }

    /// Automation was added, removed or changed: draw the cards again if that matters to them.
    pub(super) fn redraw_automated_controls(&self, cx: &mut Context<Self>) {
        let is_outdated = self.control_values.iter().any(|(device_id, values)| {
            let automated = self.automated_params(*device_id);
            values.iter().any(|(id, value)| value.automated != automated.contains(id))
        });
        if is_outdated {
            self.notify_devices(cx);
        }
    }

    // -------------------------------------------------------------------------
    // Following automation
    // -------------------------------------------------------------------------

    /// The automation that moves a parameter, if any.
    fn lane_of(&self, device_id: DeviceId, param_id: u32) -> Option<&AutomationLane> {
        let target = AutomationTarget::Device { device_id, param_id };
        let mut lanes = self.project.all_tracks().flat_map(|track| &track.automation);
        lanes.find(|lane| lane.target == target && lane.is_active())
    }

    /// The controls of the selected track that automation switches from one value to another. The
    /// overlay does not draw these, because they change too seldom to be worth it.
    fn automated_choices(&self) -> impl Iterator<Item = (DeviceId, u32, u32, &AutomationLane)> {
        let track = self.project.track(self.project.selected_track);
        let devices = track.into_iter().flat_map(|track| &track.devices);
        devices.filter(|slot| self.control_values.contains_key(&slot.id)).flat_map(move |slot| {
            let params = self.known_params(slot.id);
            let choice = move |control: DeviceControl| {
                let steps = find_param(params, control.param_id)?.step_count;
                let lane = self.lane_of(slot.id, control.param_id)?;
                let is_choice = matches!(control.kind_for(steps), ControlKind::Toggle | ControlKind::Menu);
                is_choice.then_some((slot.id, control.param_id, steps, lane))
            };
            self.controls_of(slot).into_iter().filter_map(choice)
        })
    }

    pub(super) fn has_automated_choices(&self) -> bool {
        self.automated_choices().next().is_some()
    }

    /// Show what automation has chosen by now.
    pub(super) fn follow_automated_choices(&mut self, cx: &mut Context<Self>) {
        let beat = self.current_playhead_beat();
        let chosen = |(device_id, param_id, steps, lane): (DeviceId, u32, u32, &AutomationLane)| {
            let value = lane.value_at(beat)?;
            Some((device_id, param_id, snap_to_step(f64::from(value), steps)))
        };
        let chosen: Vec<_> = self.automated_choices().filter_map(chosen).collect();
        self.show_automated_values(chosen, cx);
    }

    /// Playback has stopped at the playhead: automated parameters stay what they were there.
    pub(super) fn settle_automated_controls(&mut self, cx: &mut Context<Self>) {
        let beat = self.current_playhead_beat();
        let mut left = Vec::new();
        for (&device_id, values) in &self.control_values {
            for &param_id in values.iter().filter(|(_, value)| value.automated).map(|(id, _)| id) {
                let value = self.lane_of(device_id, param_id).and_then(|lane| lane.value_at(beat));
                left.extend(value.map(|value| (device_id, param_id, f64::from(value))));
            }
        }
        // Before the panel is drawn again, so that nothing jumps back in the meantime.
        for control in &mut self.overlay_layout.borrow_mut().automated_controls {
            control.resting = control.lane.display_value_at(beat, control.resting);
        }
        self.show_automated_values(left, cx);
    }

    fn show_automated_values(&mut self, new: Vec<(DeviceId, u32, f64)>, cx: &mut Context<Self>) {
        let mut changed = false;
        for (device_id, param_id, normalized) in new {
            let values = self.control_values.get_mut(&device_id);
            let shown = values.and_then(|values| values.get_mut(&param_id));
            if let Some(shown) = shown.filter(|v| (v.normalized - normalized).abs() > PARAM_EPSILON) {
                (shown.normalized, shown.text) = (normalized, None);
                changed = true;
            }
        }
        if changed {
            self.notify_devices(cx);
        }
    }

    /// The plugins that automation changes while their window is open, and that do not show it
    /// there by themselves, as CLAP plugins do.
    fn automated_windows(&self) -> impl Iterator<Item = (DeviceId, HashSet<u32>)> {
        let open = self.plugin_instances.iter().filter(|(_, instance)| {
            instance.is_editor_open() && instance.descriptor().format != PluginFormat::Clap
        });
        open.map(|(&id, _)| (id, self.automated_params(id))).filter(|(_, params)| !params.is_empty())
    }

    pub(super) fn automates_open_window(&self) -> bool {
        self.transport.is_playing && self.automated_windows().next().is_some()
    }

    pub(super) fn show_automation_in_windows(&mut self) {
        if !self.transport.is_playing {
            return;
        }
        for (device_id, params) in self.automated_windows().collect::<Vec<_>>() {
            if let Some(instance) = self.plugin_instances.get_mut(&device_id) {
                instance.show_automation(&params.into_iter().collect::<Vec<_>>());
            }
        }
    }

    /// The values that a menu of a parameter lists, by name.
    pub fn param_choices(&self, device_id: DeviceId, param_id: u32) -> Vec<(f64, SharedString)> {
        let Some(param) = find_param(self.known_params(device_id), param_id) else {
            return Vec::new();
        };
        let Some(instance) = self.plugin_instances.get(&device_id) else {
            return Vec::new();
        };
        let steps = param.step_count.max(1);
        let values: Vec<f64> = (0..=steps).map(|i| f64::from(i) / f64::from(steps)).collect();
        let asked: Vec<(u32, f64)> = values.iter().map(|value| (param_id, *value)).collect();
        let texts = instance.parameter_texts(&asked).into_iter().enumerate();
        let names = texts.map(|(i, text)| match text {
            Some(text) => param.with_unit(&text).into(),
            None => (i + 1).to_string().into(),
        });
        values.into_iter().zip(names).collect()
    }

    // -------------------------------------------------------------------------
    // Setting parameters
    // -------------------------------------------------------------------------

    /// The value of a parameter before the DAW changes it, or `None` if it cannot.
    fn value_before_change(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        cx: &mut Context<Self>,
    ) -> Option<f64> {
        if self.automated_params(device_id).contains(&param_id) {
            return None;
        }
        let instance = self.plugin_instances.get(&device_id)?;
        let value = find_param(&instance.parameters(), param_id)?.value_normalized;
        self.begin_param_change(device_id, cx);
        Some(value)
    }

    pub fn begin_control_drag(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        drag: SliderDrag,
        cx: &mut Context<Self>,
    ) {
        self.select_device(Some(device_id), cx);
        if let Some(before) = self.value_before_change(device_id, param_id, cx) {
            self.drag.state = Some(DragState::DeviceControl { device_id, param_id, before, drag });
        }
    }

    pub(super) fn drag_control(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        value: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(param) = find_param(self.known_params(device_id), param_id) else {
            return;
        };
        let normalized = snap_to_step(f64::from(value), param.step_count);
        let values = self.control_values.get_mut(&device_id);
        let Some(shown) = values.and_then(|values| values.get_mut(&param_id)) else {
            return;
        };
        if shown.normalized == normalized {
            return;
        }
        (shown.normalized, shown.text) = (normalized, None);
        // The audio thread takes it along with the next block, without locking the plugin.
        let track_id = self.project.track_of_device(device_id).map(|track| track.id);
        if let (Some(engine), Some(track_id)) = (&mut self.engine, track_id) {
            engine.send(EngineCommand::SetDeviceParameter {
                track_id,
                device_id,
                param_id,
                normalized,
            });
        }
        let instance = self.plugin_instances.get_mut(&device_id);
        if let Some(instance) = instance.filter(|instance| instance.is_editor_open()) {
            instance.show_parameter(param_id, normalized);
        }
        self.notify_devices(cx);
    }

    /// Hand the final value to the plugin itself, which also reaches one that gets no audio, and
    /// make the drag one undo step.
    pub(super) fn finish_control_drag(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        before: f64,
        cx: &mut Context<Self>,
    ) {
        let values = self.control_values.get(&device_id);
        let shown = values.and_then(|values| values.get(&param_id)).map(|v| v.normalized);
        // Something else changed the plugin during the drag: take what it has got so far.
        let value = shown.or_else(|| {
            let params = self.plugin_instances.get(&device_id)?.parameters();
            Some(find_param(&params, param_id)?.value_normalized)
        });
        if let Some(value) = value {
            self.apply_param(device_id, param_id, before, value, cx);
        }
    }

    /// Set a parameter to one of its values, or anywhere if it is continuous.
    pub fn set_control(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        value: f64,
        cx: &mut Context<Self>,
    ) {
        if let Some(before) = self.value_before_change(device_id, param_id, cx) {
            self.apply_param(device_id, param_id, before, value, cx);
        }
    }

    pub fn reset_control(&mut self, device_id: DeviceId, param_id: u32, cx: &mut Context<Self>) {
        let default = find_param(self.known_params(device_id), param_id).map(|p| p.default_normalized);
        if let Some(default) = default {
            self.set_control(device_id, param_id, default, cx);
        }
    }

    fn apply_param(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        before: f64,
        value: f64,
        cx: &mut Context<Self>,
    ) {
        if (value - before).abs() <= PARAM_EPSILON {
            return;
        }
        let Some(instance) = self.plugin_instances.get_mut(&device_id) else {
            return;
        };
        if let Err(err) = instance.set_parameters(&[(param_id, value)]) {
            let name = &instance.descriptor().name;
            self.status_message = Some(format!("{name} could not change its parameter ({err})"));
            self.forget_control_values(device_id, cx);
            cx.notify();
            return;
        }
        // What the plugin made of it.
        let params = instance.parameters();
        let Some(param) = find_param(&params, param_id) else {
            return;
        };
        let after = param.value_normalized;
        if (after - before).abs() <= PARAM_EPSILON {
            self.forget_control_values(device_id, cx);
            return;
        }
        let change = ParamChange { id: param_id, before, after };
        self.record_param_changes(format!("Change {}", param.name), device_id, vec![change], cx);
    }

    // -------------------------------------------------------------------------
    // Picking controls
    // -------------------------------------------------------------------------

    /// Change which controls a device has, as one undo step.
    pub fn toggle_scope(&mut self, device_id: DeviceId, cx: &mut Context<Self>) {
        let Some(track_id) = self.project.track_of_device(device_id).map(|track| track.id) else {
            return;
        };
        let before = self.project.clone();
        let Some(slot) = self.project.device_mut(track_id, device_id) else {
            return;
        };
        slot.has_scope = !slot.has_scope;
        let label = if slot.has_scope { "Show Scope" } else { "Hide Scope" };
        self.record_undo(Edit::new(label, before, FocusTarget::Device { track_id, device_id }));
        self.notify_devices(cx);
        cx.notify();
    }

    fn edit_controls(
        &mut self,
        label: &str,
        device_id: DeviceId,
        edit: impl FnOnce(&[PluginParamInfo], Vec<DeviceControl>) -> Option<Vec<DeviceControl>>,
        cx: &mut Context<Self>,
    ) {
        let track_id = self.project.track_of_device(device_id).map(|track| track.id);
        let (Some(track_id), Some(slot)) = (track_id, self.device_slot(device_id)) else {
            return;
        };
        let controls = edit(self.known_params(device_id), self.controls_of(slot));
        if controls == slot.controls {
            return;
        }
        let before = self.project.clone();
        if let Some(slot) = self.project.device_mut(track_id, device_id) {
            slot.controls = controls;
        }
        let focus = FocusTarget::Device { track_id, device_id };
        self.record_undo(Edit::new(label, before, focus));
        self.notify_devices(cx);
        cx.notify();
    }

    /// Add a control for a parameter at the end, or remove the one it has.
    pub fn toggle_control(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.device_slot(device_id) else {
            return;
        };
        let is_shown = self.controls_of(slot).iter().any(|c| c.param_id == param_id);
        let label = if is_shown { "Remove Control" } else { "Add Control" };
        let edit = |params: &[PluginParamInfo], mut controls: Vec<DeviceControl>| {
            if is_shown {
                controls.retain(|c| c.param_id != param_id);
            } else {
                controls.extend(find_param(params, param_id).map(DeviceControl::new));
            }
            Some(controls)
        };
        self.edit_controls(label, device_id, edit, cx);
    }

    /// Move a control by `by` places.
    pub fn move_control(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        by: isize,
        cx: &mut Context<Self>,
    ) {
        let edit = |_: &[PluginParamInfo], mut controls: Vec<DeviceControl>| {
            if let Some(from) = controls.iter().position(|c| c.param_id == param_id) {
                let control = controls.remove(from);
                controls.insert(from.saturating_add_signed(by).min(controls.len()), control);
            }
            Some(controls)
        };
        self.edit_controls("Move Control", device_id, edit, cx);
    }

    pub fn set_control_kind(
        &mut self,
        device_id: DeviceId,
        param_id: u32,
        kind: ControlKind,
        cx: &mut Context<Self>,
    ) {
        let edit = |_: &[PluginParamInfo], mut controls: Vec<DeviceControl>| {
            for control in controls.iter_mut().filter(|c| c.param_id == param_id) {
                control.kind = Some(kind);
            }
            Some(controls)
        };
        self.edit_controls("Change Control", device_id, edit, cx);
    }

    /// Bring back what a new device with this plugin shows.
    pub fn reset_controls(&mut self, device_id: DeviceId, cx: &mut Context<Self>) {
        let plugin = self.device_slot(device_id).map(|slot| &slot.descriptor.id);
        let default = plugin.and_then(|id| self.settings.devices.default_controls.get(id)).cloned();
        self.edit_controls("Reset Controls", device_id, |_, _| default, cx);
    }

    /// Give new devices with the same plugin the controls of this one.
    pub fn save_default_controls(
        &mut self,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.device_slot(device_id) else {
            return;
        };
        let (plugin, name) = (slot.descriptor.id.clone(), slot.name.clone());
        let controls = self.controls_of(slot);
        self.settings.devices.default_controls.insert(plugin, controls);
        self.save_settings();
        self.status_message = Some(format!("New {name} devices will have these controls"));
        cx.notify();
    }

    /// The parameter the user moved last in the plugin window, unless it has a control already.
    pub fn param_to_add(&self, slot: &DeviceSlot) -> Option<(u32, String)> {
        let id = self.last_param_moved(slot.id)?;
        if self.controls_of(slot).iter().any(|c| c.param_id == id) {
            return None;
        }
        Some((id, find_param(self.known_params(slot.id), id)?.name.clone()))
    }

    // -------------------------------------------------------------------------
    // Height of the panel
    // -------------------------------------------------------------------------

    /// How many rows of controls the panel shows: as many as the user wants, if there is room.
    pub fn device_rows(&self) -> usize {
        let wanted = self.settings.devices.rows.clamp(1, DevicesConfig::MAX_ROWS);
        wanted.min(self.max_device_rows)
    }

    /// `available` is what the other panels can spare.
    pub(super) fn limit_device_rows(&mut self, available: f32) {
        let fits = |rows: &usize| devices_panel_h(*rows) <= available;
        self.max_device_rows = (1..=DevicesConfig::MAX_ROWS).rev().find(fits).unwrap_or(1);
    }

    pub fn begin_resize_devices(&mut self, start_y: Pixels, cx: &mut Context<Self>) {
        let start_h = devices_panel_h(self.device_rows());
        self.drag.state = Some(DragState::ResizeDevices { start_y, start_h });
        cx.notify();
    }

    pub(super) fn drag_devices_height(&mut self, height: f32, cx: &mut Context<Self>) {
        let rows = rows_for_height(height).min(self.max_device_rows);
        if rows != self.device_rows() {
            self.settings.devices.rows = rows;
            self.notify_devices(cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests;
