//! Hosted plugin lifecycle: starting and stopping devices, their saved settings, and the
//! separate undo history each plugin window has.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use daw_core::{
    DawHost, DeviceHistory, DeviceId, DeviceParamChange, DeviceRestore, DeviceSlot, DeviceSnapshot,
    DeviceStates, Edit, EditorWindowId, EngineCommand, FocusTarget, PARAM_EPSILON, ParamChange,
    PluginDescriptor, PluginInstance, PluginKind, Project, Track, TrackId,
    TrackKind,
};
use daw_host::PluginWindowEvent;
use gpui_kit::Context;

use super::DawApp;
use super::clipboard::CopiedDevice;
use super::device_loads::{DeviceLoads, DeviceStatus, live_index};

/// How long a plugin window must be quiet before its changes are recorded as one step. Also
/// gives the audio thread time to hand new values to the plugin's saved state.
const SETTLE_TIME: Duration = Duration::from_millis(200);

/// Block size plugins are prepared for when they do not feed an audio interface.
pub(super) const OFFLINE_BLOCK_SIZE: usize = 512;


/// What is known about changes made to live plugins outside the project history.
#[derive(Default)]
pub(super) struct PluginEdits {
    histories: HashMap<DeviceId, DeviceHistory>,
    /// Hash of each device's settings as last saved or loaded.
    saved_hashes: HashMap<DeviceId, u64>,
    /// Settings of plugins that have not changed since they were asked, as far as is known.
    settings: HashMap<DeviceId, Vec<u8>>,
    /// A plugin was changed since the last save.
    unsaved: bool,
    /// Counts those changes, also after saving.
    changes: u64,
    /// Latest scheduled check of each kind per device; older timers see a newer number and give
    /// up. The kinds are apart so that a gesture never cancels accepting the DAW's own change.
    checks: HashMap<(DeviceId, SettledChange), u64>,
    /// Problems to show with the next status message.
    issues: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SettledChange {
    /// Made by the user in the plugin window: record an undo step.
    Record,
    /// Made by the DAW: the plugin's saved state shows it by now.
    Accept,
}

fn state_hash(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

pub(super) fn device_slots(project: &Project) -> impl Iterator<Item = (TrackId, &DeviceSlot)> {
    project
        .all_tracks()
        .flat_map(|t| t.devices.iter().map(move |d| (t.id, d)))
}

/// What commands call that many devices.
pub fn devices_noun(count: usize) -> &'static str {
    if count == 1 { "Device" } else { "Devices" }
}

impl<H: DawHost> DawApp<H> {
    // -------------------------------------------------------------------------
    // Starting and stopping devices
    // -------------------------------------------------------------------------

    /// `(sample rate, maximum block size)` plugins must be prepared for.
    pub(super) fn plugin_audio_format(&self) -> (f64, usize) {
        self.engine
            .as_ref()
            .map_or((self.project.sample_rate as f64, OFFLINE_BLOCK_SIZE), |e| {
                (e.sample_rate() as f64, e.max_block_size())
            })
    }

    /// Create the plugin of one device right away, restoring `state` if given, without using it
    /// yet. Blocks for as long as the plugin takes; see `device_loads` for the alternative.
    pub(super) fn load_device(
        &mut self,
        slot: &DeviceSlot,
        state: Option<&[u8]>,
    ) -> Result<H::Instance, String> {
        let (sample_rate, max_block) = self.plugin_audio_format();
        let mut instance = self
            .host
            .instantiate(&slot.descriptor, sample_rate, max_block)
            .map_err(|e| e.to_string())?;
        self.restore_device(slot.id, &slot.name, &mut instance, state);
        Ok(instance)
    }

    /// Give a new plugin the settings of its device, if there are any.
    pub(super) fn restore_device(
        &mut self,
        device_id: DeviceId,
        name: &str,
        instance: &mut H::Instance,
        state: Option<&[u8]>,
    ) {
        self.plugin_edits.settings.remove(&device_id);
        if let Some(bytes) = state {
            match instance.load_state(bytes) {
                Ok(()) => {
                    self.plugin_edits.settings.insert(device_id, bytes.to_vec());
                }
                Err(err) => self
                    .report_plugin_issue(format!("{name} could not restore its settings ({err})")),
            }
        }
        if let Ok(bytes) = instance.save_state() {
            self.plugin_edits
                .saved_hashes
                .entry(device_id)
                .or_insert_with(|| state_hash(&bytes));
        }
    }

    /// Put a loaded plugin to work. The engine must already know the track.
    pub(super) fn attach_device(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        mut instance: H::Instance,
    ) {
        if let (Some(eng), Some(processor)) = (self.engine.as_mut(), instance.take_processor()) {
            eng.send(EngineCommand::InsertDevice {
                track_id,
                device_id,
                processor,
            });
            // Plugins do not finish loading in the order of the chain.
            let is_live = |id| self.plugin_instances.contains_key(&id);
            if let Some(index) = live_index(&self.project, device_id, is_live) {
                eng.send(EngineCommand::MoveDevice {
                    track_id,
                    device_id,
                    index,
                });
            }
        }
        self.plugin_instances.insert(device_id, instance);
        self.unloaded_device_states.remove(&device_id);
        let is_bypassed = |(_, d): (_, &DeviceSlot)| d.id == device_id && d.bypassed;
        if device_slots(&self.project).any(is_bypassed) {
            self.send_device_bypass(track_id, device_id, true);
        }
    }

    pub(super) fn send_device_bypass(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        bypassed: bool,
    ) {
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetDeviceBypass {
                track_id,
                device_id,
                bypassed,
            });
        }
    }

    /// Shut one device down and return its final settings.
    pub(super) fn stop_device(&mut self, track_id: TrackId, device_id: DeviceId) -> DeviceStates {
        let states = self.capture_device_states(&[device_id]);
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::RemoveDevice {
                track_id,
                device_id,
            });
        }
        if let Some(mut instance) = self.plugin_instances.remove(&device_id) {
            instance.close_editor();
        }
        self.device_loads.forget(device_id);
        self.unloaded_device_states.remove(&device_id);
        self.plugin_param_cache.remove(&device_id);
        self.suggested_params.remove(&device_id);
        self.control_values.remove(&device_id);
        self.plugin_edits.histories.remove(&device_id);
        self.plugin_edits.settings.remove(&device_id);
        states
    }

    /// Close every live plugin without touching the project (engine restart).
    pub(super) fn close_all_plugins(&mut self) {
        self.device_loads.cancel();
        self.control_values.clear();
        for (_, mut instance) in self.plugin_instances.drain() {
            instance.close_editor();
        }
    }

    /// Close every live plugin and forget its history (another project takes over).
    pub(super) fn discard_all_plugins(&mut self) {
        self.close_all_plugins();
        self.device_loads = DeviceLoads::default().still_running(&self.device_loads);
        self.unloaded_device_states.clear();
        self.plugin_param_cache.clear();
        self.suggested_params.clear();
        self.plugin_edits = PluginEdits::default();
    }

    /// Stop live devices that `next` no longer contains; returns their final settings.
    pub(super) fn stop_devices_missing_from(&mut self, next: &Project) -> DeviceStates {
        let kept: HashSet<DeviceId> = device_slots(next).map(|(_, d)| d.id).collect();
        let removed: Vec<(TrackId, DeviceId)> = device_slots(&self.project)
            .map(|(track_id, d)| (track_id, d.id))
            .filter(|(_, id)| !kept.contains(id))
            .collect();
        let mut states = DeviceStates::new();
        for (track_id, device_id) in removed {
            states.extend(self.stop_device(track_id, device_id));
        }
        states
    }

    pub(super) fn report_plugin_issue(&mut self, issue: String) {
        self.plugin_edits.issues.push(issue);
    }

    /// Set the status message to `message` plus any plugin problems found since the last call.
    /// Leaves the current message alone when there is neither.
    pub(super) fn show_plugin_issues(&mut self, message: Option<String>) {
        let issues = std::mem::take(&mut self.plugin_edits.issues);
        let parts: Vec<String> = message.into_iter().chain(issues).collect();
        if !parts.is_empty() {
            self.status_message = Some(parts.join(" · "));
        }
    }

    /// Add plugin problems to the status message: plugins finish loading one after the other,
    /// and none may hide what was said before.
    pub(super) fn add_plugin_issues_to_status(&mut self) {
        for issue in std::mem::take(&mut self.plugin_edits.issues) {
            match &mut self.status_message {
                // A plugin that failed again.
                Some(message) if message.contains(&issue) => {}
                Some(message) => {
                    message.push_str(" · ");
                    message.push_str(&issue);
                }
                None => self.status_message = Some(issue),
            }
        }
    }

    // -------------------------------------------------------------------------
    // Saved settings and unsaved changes
    // -------------------------------------------------------------------------

    /// Current settings of `device_ids`. A plugin that refuses is noted in the plugin issues.
    pub(super) fn capture_device_states(&mut self, device_ids: &[DeviceId]) -> DeviceStates {
        let mut states = DeviceStates::new();
        for id in device_ids {
            let Some(instance) = self.plugin_instances.get(id) else {
                // Plugin not live: keep its last saved state so saves/undo never drop it.
                if let Some(bytes) = self.unloaded_device_states.get(id) {
                    states.insert(*id, bytes.clone());
                }
                continue;
            };
            match instance.save_state() {
                Ok(bytes) if bytes.is_empty() => {}
                Ok(bytes) => {
                    states.insert(*id, bytes);
                }
                Err(err) => {
                    let name = &instance.descriptor().name;
                    self.plugin_edits
                        .issues
                        .push(format!("{name} could not save its settings ({err})"));
                }
            }
        }
        states
    }

    pub(super) fn capture_all_device_states(&mut self) -> DeviceStates {
        let (ids, _) = self.devices_to_save();
        self.capture_device_states(&ids)
    }

    /// Every device with settings, and how often plugins have been changed so far.
    pub(super) fn devices_to_save(&self) -> (Vec<DeviceId>, u64) {
        let live = self.plugin_instances.keys();
        let ids = live.chain(self.unloaded_device_states.keys()).copied().collect();
        (ids, self.plugin_edits.changes)
    }

    pub(super) fn has_plugin_issues(&self) -> bool {
        !self.plugin_edits.issues.is_empty()
    }

    /// Settings of one device for a save. Some plugins cannot play while they are asked, so during
    /// playback only those are that may have changed. A change that went unnoticed is found by
    /// [`Self::check_unsaved_changes`].
    pub(super) fn device_settings_to_save(&mut self, device_id: DeviceId) -> DeviceStates {
        let Some(instance) = self.plugin_instances.get(&device_id) else {
            return self.capture_device_states(&[device_id]);
        };
        // An open window can change anything at any time.
        let settled = !instance.is_editor_open();
        if self.transport.is_playing
            && settled
            && let Some(bytes) = self.plugin_edits.settings.get(&device_id)
        {
            return DeviceStates::from([(device_id, bytes.clone())]);
        }
        let states = self.capture_device_states(&[device_id]);
        match states.get(&device_id) {
            Some(bytes) if settled => {
                self.plugin_edits.settings.insert(device_id, bytes.clone());
            }
            _ => self.plugin_settings_may_change(device_id),
        }
        states
    }

    /// Ask the plugin for its settings at the next save.
    pub(super) fn plugin_settings_may_change(&mut self, device_id: DeviceId) {
        self.plugin_edits.settings.remove(&device_id);
    }

    /// Note a change of a plugin that has to be saved.
    fn plugin_was_changed(&mut self) {
        self.plugin_edits.changes += 1;
        self.plugin_edits.unsaved = true;
    }

    /// Record that `states` are now on disk, as they were after `changes`. Later changes stay
    /// unsaved, and so does everything unless the plugins handed over `all` settings.
    pub(super) fn mark_plugins_saved(&mut self, states: &DeviceStates, changes: u64, all: bool) {
        self.plugin_edits.unsaved = !all || self.plugin_edits.changes != changes;
        for (id, bytes) in states {
            self.plugin_edits
                .saved_hashes
                .insert(*id, state_hash(bytes));
        }
    }

    /// Whether the project or any plugin is known to have changed since the last save.
    pub fn has_unsaved_changes(&self) -> bool {
        self.history.is_dirty() || self.plugin_edits.unsaved || self.located_audio.is_unsaved()
    }

    #[cfg(test)]
    pub(super) fn plugin_edits_unsaved(&self) -> bool {
        self.plugin_edits.unsaved
    }

    /// [`Self::has_unsaved_changes`], also asking every plugin for its settings. Catches changes
    /// no window event announced; slower, so only used before the project would be discarded.
    pub(super) fn check_unsaved_changes(&mut self) -> bool {
        if !self.has_unsaved_changes() {
            self.plugin_edits.unsaved = self.plugin_instances.iter().any(|(id, instance)| {
                let Some(saved) = self.plugin_edits.saved_hashes.get(id) else {
                    return false;
                };
                let hash = || instance.save_state().ok().map(|bytes| state_hash(&bytes));
                // Automation moves settings during playback, and some plugins never save the
                // same bytes twice: neither is a change worth asking about.
                self.automated_params(*id).is_empty()
                    && hash().is_some_and(|now| now != *saved && hash() == Some(now))
            });
        }
        self.has_unsaved_changes()
    }

    pub(super) fn automated_params(&self, device_id: DeviceId) -> HashSet<u32> {
        self.project
            .all_tracks()
            .flat_map(|t| &t.automation)
            .filter(|lane| lane.is_active())
            .filter_map(|lane| match lane.target {
                daw_core::AutomationTarget::Device {
                    device_id: id,
                    param_id,
                } if id == device_id => Some(param_id),
                _ => None,
            })
            .collect()
    }

    // -------------------------------------------------------------------------
    // Undo inside plugin windows
    // -------------------------------------------------------------------------

    pub(super) fn on_plugin_window_event(
        &mut self,
        event: PluginWindowEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            PluginWindowEvent::TogglePlay => self.toggle_play(cx),
            PluginWindowEvent::Interaction(window) => {
                if let Some(id) = self.device_of_window(window) {
                    self.check_plugin_when_settled(id, SettledChange::Record, cx);
                }
            }
            PluginWindowEvent::Undo(window) => {
                if let Some(id) = self.device_of_window(window) {
                    self.step_plugin_history(id, DeviceHistory::undo, cx);
                }
            }
            PluginWindowEvent::Redo(window) => {
                if let Some(id) = self.device_of_window(window) {
                    self.step_plugin_history(id, DeviceHistory::redo, cx);
                }
            }
        }
    }

    fn device_of_window(&self, window: EditorWindowId) -> Option<DeviceId> {
        self.plugin_instances
            .iter()
            .find(|(_, instance)| instance.editor_window() == Some(window))
            .map(|(id, _)| *id)
    }

    fn check_plugin_when_settled(
        &mut self,
        device_id: DeviceId,
        change: SettledChange,
        cx: &mut Context<Self>,
    ) {
        self.plugin_settings_may_change(device_id);
        let key = (device_id, change);
        let check = self.plugin_edits.checks.entry(key).or_default();
        *check += 1;
        let scheduled = *check;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE_TIME).await;
            let _ = this.update(cx, |app, cx| {
                // A save meanwhile may have been given what was there before the change.
                app.plugin_settings_may_change(device_id);
                if app.plugin_edits.checks.get(&key) != Some(&scheduled) {
                    return;
                }
                match change {
                    SettledChange::Record => app.record_plugin_step(device_id, cx),
                    SettledChange::Accept => {
                        app.accept_plugin_state(device_id, DeviceHistory::settle)
                    }
                }
            });
        })
        .detach();
    }

    /// Tell the plugin histories which parameters automation moves now. Call after any change to
    /// automation.
    pub(super) fn sync_automated_params(&mut self) {
        let ids: Vec<DeviceId> = self.plugin_edits.histories.keys().copied().collect();
        for id in ids {
            let automated = self.automated_params(id);
            if let (Some(instance), Some(history)) = (
                self.plugin_instances.get(&id),
                self.plugin_edits.histories.get_mut(&id),
            ) {
                history.set_automated(automated, || DeviceSnapshot::capture(instance));
            }
        }
    }

    /// Turn whatever the user changed in the plugin since the last check into one undo step.
    pub(super) fn record_plugin_step(&mut self, device_id: DeviceId, cx: &mut Context<Self>) {
        let (Some(instance), Some(history)) = (
            self.plugin_instances.get(&device_id),
            self.plugin_edits.histories.get_mut(&device_id),
        ) else {
            return;
        };
        let changed = history.observe(DeviceSnapshot::capture(instance));
        if changed {
            self.forget_control_values(device_id, cx);
            let was_unsaved = self.plugin_edits.unsaved;
            self.plugin_was_changed();
            if !was_unsaved {
                // Shows the unsaved marker in the window title.
                cx.notify();
            }
        }
    }

    /// The DAW is about to change a parameter: what the user just did in the plugin window belongs
    /// to its own history, and nothing after that does.
    pub(super) fn begin_param_change(&mut self, device_id: DeviceId, cx: &mut Context<Self>) {
        self.record_plugin_step(device_id, cx);
        if let Some(check) = self.plugin_edits.checks.get_mut(&(device_id, SettledChange::Record)) {
            *check += 1;
        }
    }

    /// Make parameters that the DAW has set undoable with the project.
    pub(super) fn record_param_changes(
        &mut self,
        label: String,
        device_id: DeviceId,
        changes: Vec<ParamChange>,
        cx: &mut Context<Self>,
    ) {
        let track = self.project.track_of_device(device_id);
        let track_id = track.map_or(TrackId(0), |t| t.id);
        let focus = FocusTarget::Device { track_id, device_id };
        let changes = changes.into_iter().map(|change| DeviceParamChange { device_id, change });
        self.history.push_param_changes(label, self.project.clone(), focus, changes.collect());
        self.plugin_changed_by_daw(device_id, cx);
        // The unsaved marker is drawn by the root view.
        cx.notify();
    }

    /// The parameter that the user moved last in the plugin window.
    pub(super) fn last_param_moved(&self, device_id: DeviceId) -> Option<u32> {
        self.plugin_edits.histories.get(&device_id)?.last_param()
    }

    fn accept_plugin_state(
        &mut self,
        device_id: DeviceId,
        accept: fn(&mut DeviceHistory, DeviceSnapshot),
    ) {
        if let (Some(instance), Some(history)) = (
            self.plugin_instances.get(&device_id),
            self.plugin_edits.histories.get_mut(&device_id),
        ) {
            accept(history, DeviceSnapshot::capture(instance));
        }
    }

    pub(super) fn step_plugin_history(
        &mut self,
        device_id: DeviceId,
        step: fn(&mut DeviceHistory) -> Option<DeviceRestore>,
        cx: &mut Context<Self>,
    ) {
        // A gesture may have ended moments ago without being recorded yet.
        self.record_plugin_step(device_id, cx);
        let Some(restore) = self
            .plugin_edits
            .histories
            .get_mut(&device_id)
            .and_then(step)
        else {
            return;
        };
        let Some(instance) = self.plugin_instances.get_mut(&device_id) else {
            return;
        };
        let result = match &restore {
            DeviceRestore::Params(values) => instance.set_parameters(values),
            DeviceRestore::State(bytes) => instance.load_state(bytes),
        };
        if let Err(err) = result {
            self.status_message = Some(format!("Plugin undo failed: {err}"));
        }
        self.plugin_was_changed();
        self.plugin_changed_by_daw(device_id, cx);
        cx.notify();
    }

    /// The DAW itself changed this plugin: do not mistake it for a gesture in its window.
    pub(super) fn plugin_changed_by_daw(&mut self, device_id: DeviceId, cx: &mut Context<Self>) {
        self.forget_control_values(device_id, cx);
        self.accept_plugin_state(device_id, DeviceHistory::rebase_unsettled);
        self.check_plugin_when_settled(device_id, SettledChange::Accept, cx);
    }

    /// Set parameters as part of a project undo/redo step, leaving alone every parameter that
    /// was changed by hand since the step was made.
    pub(super) fn apply_param_changes(
        &mut self,
        changes: &[DeviceParamChange],
        cx: &mut Context<Self>,
    ) {
        let mut by_device: HashMap<DeviceId, Vec<ParamChange>> = HashMap::new();
        for c in changes {
            by_device.entry(c.device_id).or_default().push(c.change);
        }
        for (device_id, changes) in by_device {
            // Whatever comes next, like saving, must find the changed settings.
            self.load_waiting_device(device_id, cx);
            self.set_unchanged_params(device_id, &changes, cx);
        }
    }

    pub(super) fn set_unchanged_params(
        &mut self,
        device_id: DeviceId,
        changes: &[ParamChange],
        cx: &mut Context<Self>,
    ) {
        // Anything the user just did in the plugin window belongs to its own history.
        self.record_plugin_step(device_id, cx);
        let Some(instance) = self.plugin_instances.get_mut(&device_id) else {
            return;
        };
        let current: HashMap<u32, f64> = instance
            .parameters()
            .into_iter()
            .map(|p| (p.id, p.value_normalized))
            .collect();
        let values: Vec<(u32, f64)> = changes
            .iter()
            .filter(|c| {
                current
                    .get(&c.id)
                    .is_some_and(|now| (now - c.before).abs() <= PARAM_EPSILON)
            })
            .map(|c| (c.id, c.after))
            .collect();
        if let Err(err) = instance.set_parameters(&values) {
            let name = &instance.descriptor().name;
            let issue = format!("{name} could not restore its parameters ({err})");
            self.plugin_edits.issues.push(issue);
        }
        self.plugin_changed_by_daw(device_id, cx);
    }

    // -------------------------------------------------------------------------
    // User actions on devices
    // -------------------------------------------------------------------------

    pub fn insert_plugin(
        &mut self,
        track_id: TrackId,
        descriptor: PluginDescriptor,
        cx: &mut Context<Self>,
    ) {
        if !self.plugin_fits(&descriptor, track_id) {
            self.status_message = Some(format!("{} needs a MIDI track", descriptor.name));
            cx.notify();
            return;
        }
        let before = self.project.clone();
        self.insert_plugin_since(before, track_id, track_id, descriptor, cx);
    }

    /// Whether `track_id` exists and can use the plugin.
    pub fn plugin_fits(&self, descriptor: &PluginDescriptor, track_id: TrackId) -> bool {
        let track = self.project.track(track_id);
        track.is_some_and(|t| descriptor.kind.fits(t.kind))
    }

    /// Some plugins only tell what they are once they have started (VST3 without
    /// `moduleinfo.json`) and pass for audio effects until then. Correct what is known about
    /// them, and say so if the track turns out to be of no use to the plugin.
    pub(super) fn learn_plugin_kind(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        plugin: &PluginDescriptor,
        cx: &mut Context<Self>,
    ) {
        self.correct_scanned_kind(plugin, cx);
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        let track_kind = track.kind;
        let Some(slot) = track.devices.iter_mut().find(|d| d.id == device_id) else {
            return;
        };
        if slot.descriptor.kind == plugin.kind {
            return;
        }
        slot.descriptor.kind = plugin.kind;
        if !plugin.kind.fits(track_kind) {
            let name = slot.name.clone();
            self.report_plugin_issue(format!("{name} needs notes: add it to a MIDI track instead"));
        }
    }

    pub(super) fn correct_scanned_kind(
        &mut self,
        plugin: &PluginDescriptor,
        cx: &mut Context<Self>,
    ) {
        // Not the other way round: projects may have been saved before the kind was known.
        let is_wrong = |p: &PluginDescriptor| {
            p.id == plugin.id && p.kind == PluginKind::Effect && plugin.kind != p.kind
        };
        if !self.scanned_plugins.iter().any(is_wrong) {
            return;
        }
        let mut plugins = self.scanned_plugins.to_vec();
        for wrong in plugins.iter_mut().filter(|p| is_wrong(p)) {
            wrong.kind = plugin.kind;
        }
        self.scanned_plugins = plugins.into();
        self.refresh_browser_list(cx);
    }

    /// Add a plugin together with a track for it: audio for audio effects, MIDI for the rest.
    pub fn insert_plugin_on_new_track(
        &mut self,
        descriptor: PluginDescriptor,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let selected_before = self.project.selected_track;
        let kind = match descriptor.kind {
            PluginKind::Instrument | PluginKind::NoteEffect => TrackKind::Midi,
            PluginKind::Effect => TrackKind::Audio,
        };
        let track_id = self.project.add_track(kind, None);
        self.sync_engine(cx);
        if self.insert_plugin_since(before, selected_before, track_id, descriptor, cx) {
            self.focus_new_track(track_id, cx);
        } else {
            self.sync_engine(cx);
        }
        self.notify_all(cx);
    }

    /// Add a plugin as one undo step with everything changed since `before`. The device is there
    /// at once and its plugin follows. Returns `false` if the track is gone.
    fn insert_plugin_since(
        &mut self,
        before: Project,
        focus_before: TrackId,
        track_id: TrackId,
        descriptor: PluginDescriptor,
        cx: &mut Context<Self>,
    ) -> bool {
        let label = format!("Add {}", descriptor.name);
        let controls = self.settings.devices.default_controls.get(&descriptor.id).cloned();
        let Some(device_id) = self.project.add_device(track_id, descriptor, controls) else {
            return false;
        };
        self.record_undo(Edit::new(
            label,
            before,
            FocusTarget::Track {
                track_id: focus_before,
            },
        )
        .then_focus(FocusTarget::Device {
                track_id,
                device_id,
            }));
        self.status_message = None;
        self.queue_device(device_id, cx);
        cx.notify();
        true
    }

    /// Remove a device, and those selected together with it.
    pub fn remove_device(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        self.remove_devices("Remove", track_id, &self.devices_to_change(device_id), cx);
    }

    /// Remove devices of one track as one step, which is called `verb`. Returns their settings.
    pub(super) fn remove_devices(
        &mut self,
        verb: &str,
        track_id: TrackId,
        devices: &[DeviceId],
        cx: &mut Context<Self>,
    ) -> DeviceStates {
        let before = self.project.clone();
        let mut states = DeviceStates::new();
        let mut removed = Vec::new();
        for &device_id in devices {
            if self.project.remove_device(track_id, device_id) {
                states.extend(self.stop_device(track_id, device_id));
                removed.push(device_id);
            }
        }
        let Some(&device_id) = removed.first() else {
            return states;
        };
        if let Some(ref mut eng) = self.engine {
            eng.drain_retired();
        }
        self.sync_track_automation(track_id, cx);
        self.record_undo(Edit::new(
            format!("{verb} {}", devices_noun(removed.len())),
            before,
            FocusTarget::Device {
                track_id,
                device_id,
            },
        )
        .then_focus(FocusTarget::Track { track_id })
        .device_states(states.clone(), DeviceStates::new()));
        self.show_plugin_issues(None);
        cx.notify();
        states
    }

    /// Add copies of devices, each with its settings, before the one at `index` of a chain, and
    /// select them. Those that are of no use to the track are left out, and the user is told.
    pub(super) fn insert_device_copies(
        &mut self,
        verb: &str,
        track_id: TrackId,
        index: usize,
        devices: Vec<CopiedDevice>,
        cx: &mut Context<Self>,
    ) {
        let (fitting, others): (Vec<_>, Vec<_>) =
            devices.into_iter().partition(|(slot, _)| self.plugin_fits(&slot.descriptor, track_id));
        self.status_message = others.first().map(|(slot, _)| {
            format!("{} needs notes: add it to a MIDI track instead", slot.name)
        });
        let before = self.project.clone();
        let selected_before = before.selected_track;
        let (slots, settings): (Vec<_>, Vec<_>) = fitting.into_iter().unzip();
        let copies = self.project.insert_devices(track_id, index, slots);
        let Some(&device_id) = copies.first() else {
            cx.notify();
            return;
        };
        let states = copies.iter().zip(settings).filter_map(|(id, state)| Some((*id, state?)));
        let states: DeviceStates = states.collect();
        self.unloaded_device_states.extend(states.clone());
        self.project.show_track(track_id);
        self.record_undo(Edit::new(
            format!("{verb} {}", devices_noun(copies.len())),
            before,
            FocusTarget::Track { track_id: selected_before },
        )
        .then_focus(FocusTarget::Device { track_id, device_id })
        .device_states(DeviceStates::new(), states));
        for &id in &copies {
            self.queue_device(id, cx);
        }
        self.select_devices(Some(device_id), copies.into_iter().collect(), cx);
        self.notify_all(cx);
    }

    /// Move devices into a gap of the chain they are in, see [`Project::move_devices`].
    pub fn move_devices(
        &mut self,
        track_id: TrackId,
        devices: &[DeviceId],
        gap: usize,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if !self.project.move_devices(track_id, devices, gap) {
            return;
        }
        self.sync_device_order(track_id);
        let label = format!("Move {}", devices_noun(devices.len()));
        let focus = devices.first().map_or(FocusTarget::Track { track_id }, |&device_id| {
            FocusTarget::Device { track_id, device_id }
        });
        self.record_undo(Edit::new(label, before, focus));
        self.notify_all(cx);
    }

    /// Bring the devices of a track that the engine has into the order of the project.
    pub(super) fn sync_device_order(&mut self, track_id: TrackId) {
        let (Some(engine), Some(track)) = (&mut self.engine, self.project.track(track_id)) else {
            return;
        };
        let ids = track.devices.iter().map(|slot| slot.id);
        for (index, device_id) in ids.filter(|id| self.plugin_instances.contains_key(id)).enumerate() {
            engine.send(EngineCommand::MoveDevice { track_id, device_id, index });
        }
    }

    /// The tracks on which devices that stay have another order in `next`.
    pub(super) fn tracks_with_moved_devices(&self, next: &Project) -> Vec<TrackId> {
        let shared = |track: &Track, other: &Track| -> Vec<DeviceId> {
            let ids = track.devices.iter().map(|slot| slot.id);
            ids.filter(|id| other.devices.iter().any(|slot| slot.id == *id)).collect()
        };
        let is_moved = |new: &&Track| {
            self.project.track(new.id).is_some_and(|old| shared(old, new) != shared(new, old))
        };
        next.all_tracks().filter(is_moved).map(|t| t.id).collect()
    }

    pub fn open_device_editor(
        &mut self,
        _track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        let Some(instance) = self.plugin_instances.get_mut(&device_id) else {
            let mut slots = device_slots(&self.project);
            let name = slots.find(|(_, d)| d.id == device_id).map(|(_, d)| &d.name);
            if let Some(name) = name {
                self.status_message = Some(match self.device_status(device_id) {
                    DeviceStatus::Failed(err) => format!("{name} failed to load ({err})"),
                    _ => format!("{name} is still loading"),
                });
                cx.notify();
            }
            return;
        };
        let was_open = instance.is_editor_open();
        if let Err(err) = instance.open_editor() {
            self.status_message = Some(err);
            cx.notify();
            return;
        }
        self.plugin_edits.settings.remove(&device_id);
        let known = self.plugin_edits.histories.contains_key(&device_id);
        if !known {
            let history = DeviceHistory::new(instance);
            self.plugin_edits.histories.insert(device_id, history);
            self.sync_automated_params();
        } else if was_open {
            self.record_plugin_step(device_id, cx);
        } else {
            // Whatever changed while the window was closed was not done in it.
            self.accept_plugin_state(device_id, DeviceHistory::rebase);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::{TestPluginHost, finish_device_loads, synth_descriptor};
    use crate::app::tests::open_test_daw;
    use daw_core::{AutomationLane, AutomationPoint, AutomationTarget, AutomationValueKind};
    use crate::app::ActivePanel;
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Entity, TestAppContext, Window, test::TestWindowExt as _,
    };

    type TestApp = Entity<DawApp<TestPluginHost>>;

    fn add_synth(app: &TestApp, cx: &mut TestAppContext) -> (TrackId, DeviceId) {
        let added = app.update(cx, |a, cx| {
            let track_id = a.project.tracks[0].id;
            a.insert_plugin(track_id, synth_descriptor(), cx);
            (track_id, a.project.tracks[0].devices.last().unwrap().id)
        });
        finish_device_loads(cx);
        app.update(cx, |a, cx| a.open_device_editor(added.0, added.1, cx));
        added
    }

    fn param(app: &TestApp, device: DeviceId, id: usize, cx: &mut TestAppContext) -> f64 {
        app.read_with(cx, |a, _| {
            a.plugin_instances[&device].patch.lock().params[id]
        })
    }

    /// The user drags a knob in the plugin window and lets go.
    fn turn_knob(app: &TestApp, device: DeviceId, id: usize, value: f64, cx: &mut TestAppContext) {
        app.update(cx, |a, cx| {
            let instance = &a.plugin_instances[&device];
            instance.patch.lock().params[id] = value;
            let window = instance.editor_window().unwrap();
            a.on_plugin_window_event(PluginWindowEvent::Interaction(window), cx);
        });
        cx.executor().advance_clock(SETTLE_TIME * 2);
        cx.run_until_parked();
    }

    fn plugin_undo(app: &TestApp, device: DeviceId, cx: &mut TestAppContext) {
        app.update(cx, |a, cx| {
            let window = a.plugin_instances[&device].editor_window().unwrap();
            a.on_plugin_window_event(PluginWindowEvent::Undo(window), cx);
        });
    }

    #[gpui_kit::test]
    fn plugin_and_project_undo_are_separate(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (_, first) = add_synth(&app, cx);
        let (_, second) = add_synth(&app, cx);
        turn_knob(&app, first, 3, 0.9, cx);
        app.update(cx, |a, cx| a.set_bpm(140.0, cx));
        turn_knob(&app, second, 3, 0.1, cx);

        plugin_undo(&app, first, cx);
        assert_eq!(param(&app, first, 3, cx), 0.5);
        assert_eq!(param(&app, second, 3, cx), 0.1);
        // Nothing left to undo here: the project must stay as it is.
        plugin_undo(&app, first, cx);
        assert_eq!(app.read_with(cx, |a, _| a.project.bpm), 140.0);

        app.update(cx, |a, cx| a.undo(cx));
        assert_eq!(app.read_with(cx, |a, _| a.project.bpm), 120.0);
        assert_eq!(param(&app, second, 3, cx), 0.1);
        plugin_undo(&app, second, cx);
        assert_eq!(param(&app, second, 3, cx), 0.5);
    }

    /// VST3 plugins may show a new value in their saved state only after the next audio block.
    #[gpui_kit::test]
    fn a_late_saved_state_does_not_undo_the_undo(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (_, device) = add_synth(&app, cx);
        turn_knob(&app, device, 3, 0.6, cx);
        turn_knob(&app, device, 3, 0.8, cx);
        let hold_state = |app: &TestApp, cx: &mut TestAppContext| {
            app.update(cx, |a, _| {
                let plugin = a.plugin_instances.get_mut(&device).unwrap();
                plugin.late_state = Some(plugin.save_state().unwrap());
            });
        };
        let run_audio = |app: &TestApp, cx: &mut TestAppContext| {
            app.update(cx, |a, cx| {
                let plugin = a.plugin_instances.get_mut(&device).unwrap();
                plugin.late_state = None;
                // Letting go of the Z key.
                let window = plugin.editor_window().unwrap();
                a.on_plugin_window_event(PluginWindowEvent::Interaction(window), cx);
            });
        };

        // Twice in a row, faster than the state settles.
        for expected in [0.6, 0.5] {
            hold_state(&app, cx);
            plugin_undo(&app, device, cx);
            run_audio(&app, cx);
            assert_eq!(param(&app, device, 3, cx), expected);
        }
        cx.executor().advance_clock(SETTLE_TIME * 2);
        cx.run_until_parked();
        plugin_undo(&app, device, cx);
        assert_eq!(param(&app, device, 3, cx), 0.5, "nothing left to undo");
        app.update(cx, |a, cx| {
            let window = a.plugin_instances[&device].editor_window().unwrap();
            a.on_plugin_window_event(PluginWindowEvent::Redo(window), cx);
        });
        assert_eq!(param(&app, device, 3, cx), 0.6);
    }

    #[gpui_kit::test]
    fn undo_right_after_a_gesture_undoes_that_gesture(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (_, device) = add_synth(&app, cx);
        app.update(cx, |a, _| {
            a.plugin_instances[&device].patch.lock().wavetable = 7;
        });
        plugin_undo(&app, device, cx);
        app.read_with(cx, |a, _| {
            assert_eq!(a.plugin_instances[&device].patch.lock().wavetable, 0);
        });
    }

    #[gpui_kit::test]
    fn asking_for_an_open_window_again_keeps_its_changes(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (track_id, device) = add_synth(&app, cx);
        let wavetable = |app: &TestApp, cx: &mut TestAppContext| {
            app.read_with(cx, |a, _| a.plugin_instances[&device].patch.lock().wavetable)
        };
        // A preset menu announces nothing.
        app.update(cx, |a, cx| {
            a.plugin_instances[&device].patch.lock().wavetable = 7;
            a.open_device_editor(track_id, device, cx);
            assert!(a.plugin_edits_unsaved());
        });
        plugin_undo(&app, device, cx);
        assert_eq!(wavetable(&app, cx), 0);

        // What changes while the window is closed is not its business.
        app.update(cx, |a, cx| {
            let plugin = a.plugin_instances.get_mut(&device).unwrap();
            plugin.close_editor();
            plugin.patch.lock().wavetable = 9;
            a.open_device_editor(track_id, device, cx);
        });
        plugin_undo(&app, device, cx);
        assert_eq!(wavetable(&app, cx), 9);
    }

    #[gpui_kit::test]
    fn a_value_left_by_removed_automation_is_not_undone(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (track_id, device) = add_synth(&app, cx);
        app.update(cx, |a, cx| {
            let target = AutomationTarget::Device {
                device_id: device,
                param_id: 7,
            };
            let mut lane =
                AutomationLane::new(target, "Param 7", AutomationValueKind::Continuous, 0.5);
            lane.points = vec![AutomationPoint {
                beat: 0.0,
                value: 0.9,
                curve: 0.0,
            }];
            a.project.track_mut(track_id).unwrap().automation.push(lane);
            a.sync_track_automation(track_id, cx);
            // Playback has moved the parameter.
            a.plugin_instances[&device].patch.lock().params[7] = 0.9;
            a.clear_automation_lane(track_id, target, cx);
        });
        turn_knob(&app, device, 3, 0.8, cx);
        plugin_undo(&app, device, cx);
        assert_eq!(param(&app, device, 3, cx), 0.5);
        assert_eq!(param(&app, device, 7, cx), 0.9);
    }

    #[gpui_kit::test]
    fn plugin_changes_count_as_unsaved_and_save_failures_are_reported(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (_, device) = add_synth(&app, cx);
        let dir = std::env::temp_dir().join(format!("plugin-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.daw");
        let save = |cx: &mut TestAppContext| {
            app.update(cx, |a, cx| a.save_to(path.clone(), None, None, cx));
            cx.run_until_parked();
        };
        save(cx);
        app.update(cx, |a, _| assert!(!a.check_unsaved_changes()));
        turn_knob(&app, device, 3, 0.9, cx);
        app.update(cx, |a, _| assert!(a.has_unsaved_changes()));
        save(cx);
        app.update(cx, |a, _| {
            assert!(!a.check_unsaved_changes());
            // A change no window event announced is still caught before quitting.
            a.plugin_instances[&device].patch.lock().wavetable = 3;
            assert!(!a.has_unsaved_changes());
            assert!(a.check_unsaved_changes());
            a.plugin_instances.get_mut(&device).unwrap().fail_save = true;
        });
        save(cx);
        app.update(cx, |a, _| {
            assert!(a.has_unsaved_changes());
            let status = a.status_message.clone().unwrap();
            assert!(status.contains("Test Synth could not save"), "{status}");
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn saving_during_playback_only_asks_plugins_that_may_have_changed(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (_, device) = add_synth(&app, cx);
        let dir = std::env::temp_dir().join(format!("plugin-reuse-{}", std::process::id()));
        let path = dir.join("song.daw");
        // The wavetable that ends up in the file.
        let save = |cx: &mut TestAppContext| {
            app.update(cx, |a, cx| a.save_to(path.clone(), None, None, cx));
            cx.run_until_parked();
            let file = daw_core::ProjectFile::load_from_path(&path).unwrap();
            let loaded = file.into_project(daw_engine::load_audio_file);
            loaded.device_states[&device][0]
        };
        let set = |wavetable: u8, cx: &mut TestAppContext| {
            app.update(cx, |a, _| {
                a.plugin_instances[&device].patch.lock().wavetable = wavetable;
            });
        };
        app.update(cx, |a, _| {
            let instance = a.plugin_instances.get_mut(&device).unwrap();
            assert!(instance.is_editor_open(), "opens when added");
            instance.close_editor();
        });
        assert_eq!(save(cx), 0);
        app.update(cx, |a, _| a.transport.is_playing = true);
        set(1, cx);
        assert_eq!(save(cx), 0, "nothing announced a change");
        app.update(cx, |a, _| assert!(a.check_unsaved_changes(), "found before quitting"));

        turn_knob(&app, device, 3, 0.9, cx);
        assert_eq!(save(cx), 1);

        // The plugin takes a moment to show a change, and the save comes first.
        app.update(cx, |a, cx| {
            a.plugin_changed_by_daw(device, cx);
            a.save_to(path.clone(), None, None, cx);
        });
        cx.run_until_parked();
        set(2, cx);
        cx.executor().advance_clock(SETTLE_TIME * 2);
        cx.run_until_parked();
        assert_eq!(save(cx), 2);

        app.update(cx, |a, _| {
            a.plugin_instances.get_mut(&device).unwrap().open_editor().unwrap();
        });
        set(3, cx);
        assert_eq!(save(cx), 3, "its window is open");
        app.update(cx, |a, _| {
            a.plugin_instances.get_mut(&device).unwrap().close_editor();
        });
        set(4, cx);
        assert_eq!(save(cx), 4, "first save since its window was open");

        app.update(cx, |a, _| a.transport.is_playing = false);
        set(5, cx);
        assert_eq!(save(cx), 5, "not playing");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn redoing_an_added_plugin_keeps_its_tweaks(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let (track_id, device) = add_synth(&app, cx);
        turn_knob(&app, device, 3, 0.9, cx);
        app.update(cx, |a, cx| {
            a.undo(cx);
            assert!(a.plugin_instances.is_empty());
            a.redo(cx);
        });
        finish_device_loads(cx);
        assert_eq!(param(&app, device, 3, cx), 0.9);
        app.update(cx, |a, cx| {
            a.remove_device(track_id, device, cx);
            a.undo(cx);
        });
        finish_device_loads(cx);
        assert_eq!(param(&app, device, 3, cx), 0.9);
    }

    /// Draws, then runs `act` in the window, and draws what came of it.
    fn step(
        cx: &mut TestAppContext,
        handle: AnyWindowHandle,
        act: impl FnOnce(&mut Window, &mut gpui_kit::App),
    ) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    }

    fn devices(app: &TestApp, cx: &mut TestAppContext) -> Vec<DeviceId> {
        app.read_with(cx, |a, _| a.project.tracks[0].devices.iter().map(|d| d.id).collect())
    }

    #[gpui_kit::test]
    fn delete_removes_the_device_whose_card_was_clicked(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);
        let (track, first) = add_synth(&app, cx);
        let (_, second) = add_synth(&app, cx);
        let clip = app.update(cx, |a, cx| {
            a.add_midi_clip(track, 0.0, cx);
            let clip = a.project.tracks[0].clips[0].id;
            a.select_track(track, cx);
            a.select_clip(track, clip, cx);
            clip
        });

        for (key, device, left) in [("backspace", first, vec![second]), ("delete", second, vec![])] {
            step(cx, handle, |w, cx| w.click(("device-card", device.0), cx));
            app.read_with(cx, |a, _| assert_eq!(a.selected_devices(), [device]));
            step(cx, handle, |w, cx| w.press(key, cx));
            assert_eq!(devices(&app, cx), left);
            // Once more by accident: the clip and the track behind it stay.
            step(cx, handle, |w, cx| w.press(key, cx));
            assert_eq!(devices(&app, cx), left);
        }
        app.update(cx, |a, cx| {
            assert!(a.project.clip(track, clip).is_some());
            a.undo(cx);
            assert_eq!(a.selected_devices(), [second], "back as it was");
            a.select_clip(track, clip, cx);
        });
    }

    #[gpui_kit::test]
    fn commands_are_about_a_device_until_something_else_is_selected(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);
        let (track, device) = add_synth(&app, cx);
        let clip = app.update(cx, |a, cx| {
            a.add_midi_clip(track, 4.0, cx);
            let clip = a.project.tracks[0].clips[0].id;
            a.activate_panel(ActivePanel::Arrangement, cx);
            a.select_clip(track, clip, cx);
            clip
        });
        let card = ("device-card", device.0);

        step(cx, handle, |w, cx| w.click(card, cx));
        for key in ["secondary-j", "left"] {
            step(cx, handle, |w, cx| w.press(key, cx));
        }
        app.read_with(cx, |a, _| {
            assert_eq!(a.project.tracks.len(), 2);
            assert_eq!(a.project.tracks[0].clips.len(), 1);
            assert_eq!(a.project.clip(track, clip).unwrap().start_beat, 4.0);
        });
        step(cx, handle, |w, cx| w.press("escape", cx));
        app.read_with(cx, |a, _| assert!(a.selected_devices().is_empty()));

        step(cx, handle, |w, cx| w.click(card, cx));
        app.update(cx, |a, cx| {
            a.activate_panel(ActivePanel::Arrangement, cx);
            a.select_clip(track, clip, cx);
            assert!(a.selected_devices().is_empty());
        });
        step(cx, handle, |w, cx| w.press("backspace", cx));
        assert_eq!(devices(&app, cx), [device]);
        app.read_with(cx, |a, _| assert!(a.project.clip(track, clip).is_none()));
    }

    #[gpui_kit::test]
    fn the_menu_of_a_card_removes_its_device(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);
        let (_, first) = add_synth(&app, cx);
        let (_, second) = add_synth(&app, cx);
        step(cx, handle, |w, cx| w.right_click(("device-card", first.0), cx));
        app.read_with(cx, |a, _| assert_eq!(a.selected_devices(), [first]));
        // "Open Plugin Editor", "Bypass Device", a line, "Cut Device", "Copy Device",
        // "Duplicate Device", "Remove Device".
        step(cx, handle, |w, cx| w.within("popup-menu").click(6usize, cx));
        assert_eq!(devices(&app, cx), [second]);
        app.read_with(cx, |a, _| assert!(a.clipboard.is_none()));
    }
}
