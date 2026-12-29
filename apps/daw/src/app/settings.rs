//! The settings window: devices, ports and plugin folders.

use std::sync::Arc;
use std::collections::HashMap;
use std::path::PathBuf;

use daw_core::{
    AudioDeviceInfo, DawHost, DeviceId, PluginDescriptor, PluginFormat, STANDARD_BUFFER_SIZES,
    STANDARD_SAMPLE_RATES, default_plugin_scan_config, is_plugin_path, latency_ms,
};
use daw_engine::AudioEngine;
use gpui_kit::component::select::{SearchableVec, SelectEvent, SelectItem, SelectState};
use gpui_kit::*;

use super::DawApp;
use gpui_kit::component::command::CommandState;

/// Active tab inside the Settings modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Audio,
    Midi,
    Plugins,
}

/// One of the choices of a setting; `None` leaves the choice to the system.
#[derive(Clone)]
pub struct SettingOption<T> {
    value: Option<T>,
    label: SharedString,
}

impl<T: Clone + PartialEq + 'static> SelectItem for SettingOption<T> {
    type Value = Option<T>;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

type Options<T> = SearchableVec<SettingOption<T>>;

/// A dropdown that changes one audio setting.
pub struct SettingSelect<T: Clone + PartialEq + 'static> {
    pub state: Entity<SelectState<Options<T>>>,
    _chosen: Subscription,
}

impl<T: Clone + PartialEq + 'static> SettingSelect<T> {
    fn new<H: DawHost>(
        set: fn(&mut DawApp<H>, Option<T>, &mut Context<DawApp<H>>),
        window: &mut Window,
        cx: &mut Context<DawApp<H>>,
    ) -> Self {
        let state = cx.new(|cx| SelectState::new(Options::new(Vec::new()), None, window, cx));
        let _chosen = cx.subscribe_in(
            &state,
            window,
            move |app, _, event: &SelectEvent<Options<T>>, _, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    set(app, value.clone(), cx);
                    app.settings_window.selects_dirty = true;
                }
            },
        );
        Self { state, _chosen }
    }

    /// Offer `default` and then `options`.
    fn show(
        &self,
        default: impl Into<SharedString>,
        options: impl IntoIterator<Item = (T, String)>,
        selected: &Option<T>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let default = SettingOption {
            value: None,
            label: default.into(),
        };
        let options = options.into_iter().map(|(value, label)| SettingOption {
            value: Some(value),
            label: label.into(),
        });
        let items = Options::new(std::iter::once(default).chain(options).collect::<Vec<_>>());
        self.state.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            state.set_selected_value(selected, window, cx);
        });
    }
}

/// The dropdowns of the Audio tab.
pub struct AudioSettingsSelects {
    pub output_device: SettingSelect<String>,
    pub input_device: SettingSelect<String>,
    pub sample_rate: SettingSelect<u32>,
    pub buffer_size: SettingSelect<u32>,
}

impl AudioSettingsSelects {
    pub(super) fn new<H: DawHost>(window: &mut Window, cx: &mut Context<DawApp<H>>) -> Self {
        Self {
            output_device: SettingSelect::new(DawApp::set_audio_device, window, cx),
            input_device: SettingSelect::new(DawApp::set_audio_input_device, window, cx),
            sample_rate: SettingSelect::new(DawApp::set_audio_sample_rate, window, cx),
            buffer_size: SettingSelect::new(DawApp::set_audio_buffer_size, window, cx),
        }
    }
}

/// The devices and ports of the computer when it was last asked.
#[derive(Default)]
pub struct AudioHardware {
    pub outputs: Vec<AudioDeviceInfo>,
    pub inputs: Vec<AudioDeviceInfo>,
    pub midi_inputs: Vec<String>,
    pub midi_outputs: Vec<String>,
}

impl AudioHardware {
    pub(super) fn list() -> Self {
        let mut hardware = Self::default();
        hardware.refresh_audio();
        hardware.refresh_midi();
        hardware
    }

    fn refresh_audio(&mut self) {
        self.outputs = AudioEngine::list_output_devices();
        self.inputs = AudioEngine::list_input_devices();
    }

    fn refresh_midi(&mut self) {
        self.midi_inputs = AudioEngine::list_midi_input_ports();
        self.midi_outputs = AudioEngine::list_midi_output_ports();
    }
}

pub struct SettingsWindow {
    pub open: bool,
    pub tab: SettingsTab,
    pub hardware: AudioHardware,
    pub selects: AudioSettingsSelects,
    /// The dropdowns no longer show the present devices and settings.
    pub(super) selects_dirty: bool,
}

impl SettingsWindow {
    pub(super) fn new<H: DawHost>(
        hardware: AudioHardware,
        window: &mut Window,
        cx: &mut Context<DawApp<H>>,
    ) -> Self {
        Self {
            open: false,
            tab: SettingsTab::General,
            hardware,
            selects: AudioSettingsSelects::new(window, cx),
            selects_dirty: true,
        }
    }
}

pub struct CommandPalette {
    pub open: bool,
    pub(super) focus_pending: bool,
    pub state: Entity<CommandState>,
    /// Lists the parameters of this device instead of commands.
    pub device: Option<DeviceId>,
}

impl CommandPalette {
    pub(super) fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            open: false,
            focus_pending: false,
            state: cx.new(|cx| CommandState::new(window, cx)),
            device: None,
        }
    }
}

impl<H: DawHost> DawApp<H> {
    /// Persist settings. Tests must never touch the settings of the person running them.
    pub(super) fn save_settings(&self) {
        if !cfg!(test) {
            let _ = self.settings.save_default();
        }
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings_tab(self.settings_window.tab, cx);
    }

    pub fn open_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        self.commit_edit_transport_without_window(cx);
        self.close_command_palette(cx);
        self.open_menus.close(cx);
        self.settings_window.hardware = AudioHardware::list();
        self.settings_window.selects_dirty = true;
        self.settings_window.tab = tab;
        self.settings_window.open = true;
        // From the browser, which would keep the Escape key to itself.
        self.restore_focus_pending = true;
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_window.open = false;
        cx.notify();
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.palette.open {
            self.close_command_palette(cx);
        } else {
            self.open_command_palette(cx);
        }
    }

    pub fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.pending_unsaved_action.is_some() {
            return;
        }
        self.commit_rename_track_without_window(cx);
        self.commit_edit_transport_without_window(cx);
        self.open_menus.close(cx);
        self.settings_window.open = false;
        self.palette.device = None;
        self.palette.open = true;
        self.palette.focus_pending = true;
        self.restore_focus_pending = false;
        cx.notify();
    }

    /// Open the palette with the parameters of a device, to pick its controls from.
    pub fn pick_controls(&mut self, device_id: DeviceId, cx: &mut Context<Self>) {
        if self.refresh_plugin_params(device_id).is_empty() {
            self.status_message = Some("This plugin has no parameters to control".to_string());
            cx.notify();
            return;
        }
        self.open_command_palette(cx);
        self.palette.device = Some(device_id);
    }

    pub fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        if !self.palette.open {
            return;
        }
        self.palette.open = false;
        self.palette.focus_pending = false;
        self.restore_focus_pending = true;
        cx.notify();
    }

    pub fn close_command_palette_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette.open = false;
        self.palette.focus_pending = false;
        self.restore_focus_pending = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn toggle_load_last_project(&mut self, cx: &mut Context<Self>) {
        self.settings.general.load_last_project = !self.settings.general.load_last_project;
        self.save_settings();
        cx.notify();
    }

    pub fn refresh_audio_devices(&mut self, cx: &mut Context<Self>) {
        self.settings_window.hardware.refresh_audio();
        self.settings_window.selects_dirty = true;
        cx.notify();
    }

    pub(super) fn sync_audio_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_window.selects_dirty = false;
        let audio = &self.settings.audio;
        let device = |d: &AudioDeviceInfo| {
            let default = if d.is_default { " · Default" } else { "" };
            let label = format!(
                "{} ({} ch · {} Hz{default})",
                d.name, d.channels, d.default_sample_rate
            );
            (d.name.clone(), label)
        };
        self.settings_window.selects.output_device.show(
            "System Default Output",
            self.settings_window.hardware.outputs.iter().map(device),
            &audio.output_device_name,
            window,
            cx,
        );
        self.settings_window.selects.input_device.show(
            "System Default Input",
            self.settings_window.hardware.inputs.iter().map(device),
            &audio.input_device_name,
            window,
            cx,
        );

        let active_rate = self.transport.sample_rate.max(1);
        let output = self.settings_window.hardware.outputs.iter().find(|d| match &audio.output_device_name {
            Some(name) => d.name == *name,
            None => d.is_default,
        });
        let rates = output
            .map(|d| d.supported_sample_rates.as_slice())
            .filter(|rates| !rates.is_empty())
            .unwrap_or(STANDARD_SAMPLE_RATES);
        self.settings_window.selects.sample_rate.show(
            format!("Device Default ({active_rate} Hz)"),
            rates.iter().map(|&rate| (rate, format!("{rate} Hz"))),
            &audio.sample_rate,
            window,
            cx,
        );
        self.settings_window.selects.buffer_size.show(
            "Device Default",
            STANDARD_BUFFER_SIZES.iter().map(|&frames| {
                let ms = latency_ms(frames, active_rate);
                (frames, format!("{frames} frames ({ms:.1} ms)"))
            }),
            &audio.buffer_size,
            window,
            cx,
        );
    }

    pub fn refresh_midi_ports(&mut self, cx: &mut Context<Self>) {
        self.settings_window.hardware.refresh_midi();
        if let Some(ref mut eng) = self.engine {
            eng.reconfigure_midi(&self.settings.midi, &self.project);
        }
        cx.notify();
    }

    pub fn toggle_midi_input_port(&mut self, port_name: String, cx: &mut Context<Self>) {
        let currently_enabled = self.settings.midi.is_input_enabled(&port_name);
        self.settings
            .midi
            .set_input_enabled(&port_name, !currently_enabled);
        self.save_settings();
        if let Some(ref mut eng) = self.engine {
            eng.reconfigure_midi(&self.settings.midi, &self.project);
        }
        cx.notify();
    }

    pub fn toggle_midi_output_port(&mut self, port_name: String, cx: &mut Context<Self>) {
        let currently_enabled = self.settings.midi.is_output_enabled(&port_name);
        self.settings
            .midi
            .set_output_enabled(&port_name, !currently_enabled);
        self.save_settings();
        if let Some(ref mut eng) = self.engine {
            eng.reconfigure_midi(&self.settings.midi, &self.project);
        }
        cx.notify();
    }

    pub fn add_plugin_path_dialog(&mut self, format: PluginFormat, cx: &mut Context<Self>) {
        self.choose_files(
            |dialog| dialog.pick_folder(),
            move |app, dir, cx| {
                let Some(list) = app.settings.plugins.folders_mut(format) else {
                    return;
                };
                if !list.contains(&dir) {
                    list.push(dir);
                    app.save_settings();
                    app.rescan_plugins(cx);
                }
                cx.notify();
            },
            cx,
        );
    }

    pub fn remove_plugin_path(&mut self, format: PluginFormat, idx: usize, cx: &mut Context<Self>) {
        let Some(list) = self.settings.plugins.folders_mut(format) else {
            return;
        };
        if idx < list.len() {
            list.remove(idx);
            self.save_settings();
            self.rescan_plugins(cx);
            cx.notify();
        }
    }

    pub fn toggle_au_scanning(&mut self, cx: &mut Context<Self>) {
        self.settings.plugins.scan_au_registry = !self.settings.plugins.scan_au_registry;
        self.save_settings();
        self.rescan_plugins(cx);
        cx.notify();
    }

    pub fn reset_plugin_paths_to_defaults(&mut self, cx: &mut Context<Self>) {
        let indiv = std::mem::take(&mut self.settings.plugins.individual_plugins);
        self.settings.plugins = default_plugin_scan_config();
        self.settings.plugins.individual_plugins = indiv;
        self.save_settings();
        self.rescan_plugins(cx);
        cx.notify();
    }

    pub fn add_individual_plugin_dialog(&mut self, cx: &mut Context<Self>) {
        self.choose_files(
            |dialog| {
                let extensions: Vec<_> = PluginFormat::INSTALLABLE
                    .iter()
                    .filter_map(|format| format.bundle_extension())
                    .collect();
                dialog.add_filter("Audio Plugins", &extensions).pick_files()
            },
            |app, paths, cx| {
                let mut added = false;
                for path in paths {
                    added |= app.settings.add_individual_plugin(path);
                }
                if added {
                    app.save_settings();
                    app.rescan_plugins(cx);
                }
                cx.notify();
            },
            cx,
        );
    }

    pub fn remove_individual_plugin(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.settings.plugins.individual_plugins.len() {
            self.settings.plugins.individual_plugins.remove(idx);
            self.save_settings();
            self.rescan_plugins(cx);
            cx.notify();
        }
    }

    pub fn rescan_plugins(&mut self, cx: &mut Context<Self>) {
        if self.scanning_plugins {
            return;
        }
        self.scanning_plugins = true;
        let host = self.host.clone();
        let config = self.settings.plugins.clone();
        cx.spawn(async move |this, cx| {
            let mut found = cx
                .background_executor()
                .spawn(async move { host.scan_plugins_with_config(&config) })
                .await;
            found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            let _ = this.update(cx, |app, cx| {
                let had_unloaded = !app.unloaded_device_states.is_empty();
                app.scanned_plugins = Arc::from(found);
                app.scanning_plugins = false;
                // Load project devices that couldn't be instantiated before the catalog
                // was populated (e.g., the last arrangement reopened at launch).
                app.load_missing_devices(&HashMap::new(), cx);
                app.refresh_browser_list(cx);
                app.profile_mark_frame_demand();
                if had_unloaded {
                    app.notify_all(cx);
                } else if app.settings_window.open && app.settings_window.tab == SettingsTab::Plugins {
                    cx.notify();
                } else {
                    app.notify_devices(cx);
                }
            });
        })
        .detach();
    }

    /// Drag-and-drop VST3 / CLAP / AU plugin files/bundles from the OS directly onto
    /// the Devices panel: registers each plugin individually in Settings, adds it to
    /// the catalog, and loads/enables it on the currently selected track, or on a new one
    /// if it does not fit there.
    pub fn import_dropped_plugins(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let plugin_paths: Vec<PathBuf> = paths.into_iter().filter(|p| is_plugin_path(p)).collect();
        if plugin_paths.is_empty() {
            self.status_message =
                Some("Drop .vst3, .clap, or .component plugins onto the Devices panel".to_string());
            cx.notify();
            return;
        }

        let track_id = self.project.selected_track;
        let mut settings_changed = false;
        for p in &plugin_paths {
            if self.settings.add_individual_plugin(p.clone()) {
                settings_changed = true;
            }
        }
        if settings_changed {
            self.save_settings();
        }

        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let scanned: Vec<Result<Vec<PluginDescriptor>, String>> = cx
                .background_executor()
                .spawn(async move {
                    plugin_paths
                        .into_iter()
                        .map(|p| host.scan_single_plugin(&p).map_err(|e| e.to_string()))
                        .collect()
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let mut added_descs = Vec::new();
                let mut last_err = None;
                for res in scanned {
                    match res {
                        Ok(descs) => added_descs.extend(descs),
                        Err(err) => last_err = Some(err),
                    }
                }

                if added_descs.is_empty() {
                    app.status_message =
                        Some(last_err.unwrap_or_else(|| {
                            "No compatible plugins found in dropped file".into()
                        }));
                    cx.notify();
                    return;
                }

                // Merge into scanned_plugins catalog (deduplicated & sorted)
                let mut merged: Vec<PluginDescriptor> = app.scanned_plugins.to_vec();
                for desc in &added_descs {
                    if !merged.iter().any(|existing| existing.id == desc.id) {
                        merged.push(desc.clone());
                    }
                }
                merged.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                app.scanned_plugins = Arc::from(merged);
                app.refresh_browser_list(cx);

                for desc in added_descs {
                    if app.plugin_fits(&desc, track_id) {
                        app.insert_plugin(track_id, desc, cx);
                    } else {
                        app.insert_plugin_on_new_track(desc, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
