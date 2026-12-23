//! Plugins on tracks and their parameters.

use std::cmp::Reverse;

use daw_control::limits::{
    GROUPS_PAGE, MAX_CHOICES, MAX_SEARCH_PAGE, SEARCH_PAGE, SMALL_PLUGIN_PARAMS,
};
use daw_control::params::{self, Groups};
use daw_control::tools::{
    DeviceAction, DeviceEdit, ParamsFind, ParamsInspect, ParamsSet, PluginFind, PluginType,
};
use daw_control::{ToolError, ToolResult};
use daw_core::{
    DeviceId, DeviceParamChange, FocusTarget, PARAM_EPSILON, ParamChange, PluginHost,
    PluginInstance, PluginKind, PluginParamInfo, TrackId,
};
use gpui_kit::Context;
use serde_json::{Value, json};

use super::{AGENT_LABEL, need, needs_midi_track, no_device, num};
use crate::app::{DawApp, DeviceStatus};

/// What the plugin shows for a value, with the unit if the plugin leaves it out.
fn text(plugin: &impl PluginInstance, param: &PluginParamInfo, value: f64) -> Option<String> {
    let text = plugin.parameter_text(param.id, value)?;
    let text = text.trim();
    if param.unit.is_empty() || text.ends_with(param.unit.trim()) {
        Some(text.to_string())
    } else {
        Some(format!("{text} {}", param.unit.trim()))
    }
}

fn value_json(plugin: &impl PluginInstance, param: &PluginParamInfo) -> Value {
    let mut out = json!({
        "id": param.id,
        "name": param.name,
        "value": num(param.value_normalized),
    });
    if let Some(text) = text(plugin, param, param.value_normalized) {
        out["text"] = json!(text);
    }
    out
}

/// A parameter with what is needed to choose a new value for it.
fn param_json(plugin: &impl PluginInstance, param: &PluginParamInfo, group: &str) -> Value {
    let mut out = value_json(plugin, param);
    if !group.is_empty() {
        out["group"] = json!(group);
    }
    let texts = |steps: u32| -> Option<Vec<(f64, String)>> {
        (0..=steps)
            .map(|i| i as f64 / steps as f64)
            .map(|value| Some((value, text(plugin, param, value)?)))
            .collect()
    };
    match param.step_count {
        0 => {
            // Lowest, middle, highest: the middle reveals whether the scale is linear.
            if let Some(range) = texts(2) {
                out["range"] = range.into_iter().map(|(_, text)| text).collect();
            }
        }
        steps if steps < MAX_CHOICES => {
            if let Some(choices) = texts(steps) {
                out["choices"] = choices
                    .into_iter()
                    .map(|(value, text)| json!([num(value), text]))
                    .collect();
            }
        }
        steps => out["steps"] = json!(steps + 1),
    }
    out
}

/// One page of `items` with the total and where to continue.
fn page(key: &str, items: Vec<Value>, total: usize, offset: usize) -> Value {
    let next = offset + items.len();
    let mut out = json!({ "total": total });
    if next < total && !items.is_empty() {
        out["next_offset"] = json!(next);
    }
    out[key] = json!(items);
    out
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    /// The running plugin of a device.
    pub(super) fn live_device(&self, id: u64) -> Result<&H::Instance, ToolError> {
        let track = self
            .project
            .track_of_device(DeviceId(id))
            .ok_or_else(|| no_device(id))?;
        self.plugin_instances.get(&DeviceId(id)).ok_or_else(|| {
            let slot = track.devices.iter().find(|d| d.id.0 == id);
            let name = slot.map_or("This plugin", |d| d.name.as_str());
            match self.device_status(DeviceId(id)) {
                DeviceStatus::Failed(reason) => format!("{name} failed to load ({reason})."),
                _ => format!("{name} is still being loaded; try again in a moment."),
            }
            .into()
        })
    }

    pub(super) fn plugin_find(&self, args: &PluginFind) -> ToolResult {
        let instruments = args.kind.map(|kind| kind == PluginType::Instrument);
        let mut found: Vec<_> = self
            .scanned_plugins
            .iter()
            .filter(|p| instruments.is_none_or(|i| i == (p.kind == PluginKind::Instrument)))
            .filter_map(|p| Some((params::match_score(&args.query, &p.name, &p.vendor)?, p)))
            .collect();
        found.sort_by_key(|(score, _)| Reverse(*score));
        let items = found.iter().skip(args.offset).take(SEARCH_PAGE);
        let items = items.map(|(_, p)| {
            json!({
                "id": p.id,
                "name": p.name,
                "vendor": p.vendor,
                "kind": match p.kind {
                    PluginKind::Instrument => "instrument",
                    PluginKind::Effect => "effect",
                    PluginKind::NoteEffect => "midi_effect",
                },
                "format": p.format.badge(),
            })
        });
        let mut out = page("plugins", items.collect(), found.len(), args.offset);
        if self.scanning_plugins {
            out["note"] = json!("Plugins are still being scanned; the list may be incomplete.");
        }
        Ok(out)
    }

    pub(super) fn device_edit(
        &mut self,
        edits: &[DeviceEdit],
        cx: &mut Context<Self>,
    ) -> ToolResult {
        let label = match edits {
            [only] => match only.action {
                DeviceAction::Add => "Add Plugin",
                DeviceAction::Remove => "Remove Plugin",
                DeviceAction::Bypass => "Bypass Plugin",
                DeviceAction::Enable => "Enable Plugin",
            },
            _ => "Edit Plugins",
        };
        let plugins = self.scanned_plugins.clone();
        let new = self.edit_project(label, cx, |draft| {
            let mut new = Vec::new();
            for edit in edits {
                if edit.action == DeviceAction::Add {
                    let wanted = need(edit.plugin.as_deref(), "plugin")?;
                    let plugin = plugins.iter().find(|p| p.id == wanted).ok_or_else(|| {
                        format!("There is no plugin with id '{wanted}'. Use plugin_find.")
                    })?;
                    let track = draft.track(need(edit.track, "track")?)?;
                    if !plugin.kind.fits(track.kind) {
                        return Err(needs_midi_track(&plugin.name, &track.name));
                    }
                    let track_id = track.id;
                    new.extend(draft.project.add_device(track_id, plugin.clone()));
                    draft.focus = FocusTarget::Track { track_id };
                    continue;
                }
                let id = need(edit.device, "device")?;
                let track = draft.project.track_of_device(DeviceId(id));
                let track_id = track.ok_or_else(|| no_device(id))?.id;
                draft.focus = FocusTarget::Track { track_id };
                if edit.action == DeviceAction::Remove {
                    draft.project.remove_device(track_id, DeviceId(id));
                    continue;
                }
                let mut slots = draft.track(track_id.0)?.devices.iter_mut();
                let slot = slots.find(|d| d.id.0 == id).ok_or_else(|| no_device(id))?;
                slot.bypassed = edit.action == DeviceAction::Bypass;
            }
            Ok(new)
        })?;
        let devices = new.iter().filter_map(|id| {
            let plugin = self.plugin_instances.get(id)?;
            Some(json!({
                "id": id.0,
                "name": plugin.descriptor().name,
                "params": plugin.parameters().len(),
            }))
        });
        Ok(json!({ "new": devices.collect::<Value>() }))
    }

    pub(super) fn params_inspect(&self, args: &ParamsInspect) -> ToolResult {
        let plugin = self.live_device(args.device)?;
        let infos = plugin.parameters();
        let groups = Groups::of(&infos);
        let mut out = json!({
            "name": plugin.descriptor().name,
            "vendor": plugin.descriptor().vendor,
            "total": infos.len(),
        });
        if infos.len() <= SMALL_PLUGIN_PARAMS {
            out["params"] = infos
                .iter()
                .map(|p| param_json(plugin, p, groups.name(p)))
                .collect();
            return Ok(out);
        }
        out["changed"] = json!(infos.iter().filter(|p| params::is_changed(p)).count());
        let list = groups.list(&infos);
        let shown = list.iter().skip(args.offset).take(GROUPS_PAGE);
        out["groups"] = shown.map(|g| json!([g.name, g.count])).collect();
        let next = args.offset.saturating_add(GROUPS_PAGE);
        if next < list.len() {
            out["next_offset"] = json!(next);
        }
        Ok(out)
    }

    pub(super) fn params_find(&self, args: &ParamsFind) -> ToolResult {
        let plugin = self.live_device(args.device)?;
        let infos = plugin.parameters();
        let groups = Groups::of(&infos);
        let mut found: Vec<(u32, &PluginParamInfo)> = infos
            .iter()
            .filter(|p| args.group.as_deref().is_none_or(|g| groups.name(p) == g))
            .filter(|p| !args.changed || params::is_changed(p))
            .filter_map(|p| {
                Some((
                    params::match_score(&args.query, &p.name, groups.name(p))?,
                    p,
                ))
            })
            .collect();
        found.sort_by_key(|(score, _)| Reverse(*score));
        let limit = args.limit.unwrap_or(SEARCH_PAGE).clamp(1, MAX_SEARCH_PAGE);
        let items = found.iter().skip(args.offset).take(limit);
        let items = items.map(|(_, p)| param_json(plugin, p, groups.name(p)));
        Ok(page("params", items.collect(), found.len(), args.offset))
    }

    pub(super) fn params_set(&mut self, args: &ParamsSet, cx: &mut Context<Self>) -> ToolResult {
        let device_id = DeviceId(args.device);
        let before = self.live_device(args.device)?.parameters();
        let mut values: Vec<(u32, f64)> = Vec::new();
        for change in args.changes.iter() {
            let param = params::resolve(&before, &change.param)?;
            if !(0.0..=1.0).contains(&change.value) {
                let name = &param.name;
                return Err(format!("The value for '{name}' must be between 0 and 1.").into());
            }
            values.retain(|(id, _)| *id != param.id);
            values.push((param.id, change.value));
        }

        // Anything the user just did in the plugin window belongs to its own history.
        self.record_plugin_step(device_id, cx);
        let plugin = self
            .plugin_instances
            .get_mut(&device_id)
            .ok_or_else(|| no_device(args.device))?;
        plugin.set_parameters(&values)?;
        let after = plugin.parameters();
        let is_set = |p: &&PluginParamInfo| values.iter().any(|(id, _)| *id == p.id);
        let mut out = json!({
            "params": after
                .iter()
                .filter(is_set)
                .map(|p| value_json(plugin, p))
                .collect::<Value>(),
        });
        let changes: Vec<DeviceParamChange> = before
            .iter()
            .filter(is_set)
            .filter_map(|was| {
                let now = after.iter().find(|p| p.id == was.id)?.value_normalized;
                let changed = (now - was.value_normalized).abs() > PARAM_EPSILON;
                changed.then_some(DeviceParamChange {
                    device_id,
                    change: ParamChange {
                        id: was.id,
                        before: was.value_normalized,
                        after: now,
                    },
                })
            })
            .collect();
        let name = plugin.descriptor().name.clone();

        let automated = self.automated_params(device_id);
        let automated: Vec<&str> = after
            .iter()
            .filter(is_set)
            .filter(|p| automated.contains(&p.id))
            .map(|p| p.name.as_str())
            .collect();
        if !automated.is_empty() {
            out["automated"] = json!(automated);
        }
        if !changes.is_empty() {
            let track = self.project.track_of_device(device_id);
            let track_id = track.map_or(TrackId(0), |t| t.id);
            let focus = FocusTarget::Device {
                track_id,
                device_id,
            };
            let label = format!("{AGENT_LABEL}: Adjust {name}");
            self.history
                .push_param_changes(label.clone(), self.project.clone(), focus, changes);
            self.plugin_changed_by_daw(device_id, cx);
            self.status_message = Some(label);
            // The status message and the unsaved marker are drawn by the root view.
            self.notify_transport(cx);
            cx.notify();
        }
        Ok(out)
    }
}
