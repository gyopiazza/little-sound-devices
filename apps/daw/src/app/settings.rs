//! The settings window: devices, ports and plugin folders.

use std::sync::Arc;
use std::collections::HashMap;
use std::path::PathBuf;

use daw_core::{
    DawHost, PluginDescriptor, PluginFormat, STANDARD_BUFFER_SIZES, STANDARD_SAMPLE_RATES,
    default_plugin_scan_config, is_plugin_path, latency_ms,
};
use daw_engine::AudioEngine;
use gpui_kit::component::select::{SearchableVec, SelectItem, SelectState};
use gpui_kit::*;

use super::DawApp;

/// Active tab inside the Settings modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Audio,
    Midi,
    Plugins,
}

/// Generic option item for `gpui_kit::component::select::Select`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSelectOption<T: Clone + PartialEq> {
    pub value: T,
    pub label: SharedString,
}

impl<T: Clone + PartialEq> SelectItem for AudioSelectOption<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

/// `gpui-kit` `SelectState` entities backing the Audio Settings tab dropdowns.
pub struct AudioSettingsSelects {
    pub output_device: Entity<SelectState<SearchableVec<AudioSelectOption<Option<String>>>>>,
    pub input_device: Entity<SelectState<SearchableVec<AudioSelectOption<Option<String>>>>>,
    pub sample_rate: Entity<SelectState<SearchableVec<AudioSelectOption<Option<u32>>>>>,
    pub buffer_size: Entity<SelectState<SearchableVec<AudioSelectOption<Option<u32>>>>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl<H: DawHost> DawApp<H> {
    /// Persist settings. Tests must never touch the settings of the person running them.
    pub(super) fn save_settings(&self) {
        if !cfg!(test) {
            let _ = self.settings.save_default();
        }
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings_tab(self.settings_tab, cx);
    }

    pub fn open_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        self.commit_edit_transport_without_window(cx);
        self.close_command_palette(cx);
        self.audio_devices = AudioEngine::list_output_devices();
        self.audio_input_devices = AudioEngine::list_input_devices();
        self.midi_input_ports = AudioEngine::list_midi_input_ports();
        self.midi_output_ports = AudioEngine::list_midi_output_ports();
        self.open_routing_menu = None;
        self.audio_selects_dirty = true;
        self.settings_tab = tab;
        self.settings_open = true;
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        cx.notify();
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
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
        self.open_routing_menu = None;
        self.open_automation_menu = None;
        self.open_warp_mode_menu = None;
        self.settings_open = false;
        self.command_palette_open = true;
        self.command_palette_focus_pending = true;
        self.restore_focus_pending = false;
        cx.notify();
    }

    pub fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        if !self.command_palette_open {
            return;
        }
        self.command_palette_open = false;
        self.command_palette_focus_pending = false;
        self.restore_focus_pending = true;
        cx.notify();
    }

    pub fn close_command_palette_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.command_palette_open = false;
        self.command_palette_focus_pending = false;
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
        self.audio_devices = AudioEngine::list_output_devices();
        self.audio_input_devices = AudioEngine::list_input_devices();
        self.audio_selects_dirty = true;
        cx.notify();
    }

    pub(super) fn sync_audio_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.audio_selects_dirty = false;
        let active_sr = self.transport.sample_rate.max(1);
        let selected_out = self.settings.audio.output_device_name.clone();
        let selected_in = self.settings.audio.input_device_name.clone();
        let selected_sr = self.settings.audio.sample_rate;
        let selected_buf = self.settings.audio.buffer_size;

        let mut out_items = vec![AudioSelectOption {
            value: None,
            label: "System Default Output".into(),
        }];
        for dev in &self.audio_devices {
            let label = format!(
                "{} ({} ch · {} Hz{})",
                dev.name,
                dev.channels,
                dev.default_sample_rate,
                if dev.is_default { " · Default" } else { "" }
            );
            out_items.push(AudioSelectOption {
                value: Some(dev.name.clone()),
                label: label.into(),
            });
        }
        self.audio_selects.output_device.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(out_items), window, cx);
            state.set_selected_value(&selected_out, window, cx);
        });

        let mut in_items = vec![AudioSelectOption {
            value: None,
            label: "System Default Input".into(),
        }];
        for dev in &self.audio_input_devices {
            let label = format!(
                "{} ({} ch · {} Hz{})",
                dev.name,
                dev.channels,
                dev.default_sample_rate,
                if dev.is_default { " · Default" } else { "" }
            );
            in_items.push(AudioSelectOption {
                value: Some(dev.name.clone()),
                label: label.into(),
            });
        }
        self.audio_selects.input_device.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(in_items), window, cx);
            state.set_selected_value(&selected_in, window, cx);
        });

        let available_rates: Vec<u32> = self
            .audio_devices
            .iter()
            .find(|d| match &selected_out {
                Some(name) => &d.name == name,
                None => d.is_default,
            })
            .map(|d| d.supported_sample_rates.clone())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| STANDARD_SAMPLE_RATES.to_vec());

        let mut sr_items = vec![AudioSelectOption {
            value: None,
            label: format!("Device Default ({active_sr} Hz)").into(),
        }];
        for sr in available_rates {
            sr_items.push(AudioSelectOption {
                value: Some(sr),
                label: format!("{sr} Hz").into(),
            });
        }
        self.audio_selects.sample_rate.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(sr_items), window, cx);
            state.set_selected_value(&selected_sr, window, cx);
        });

        let mut buf_items = vec![AudioSelectOption {
            value: None,
            label: "Device Default".into(),
        }];
        for &frames in STANDARD_BUFFER_SIZES {
            let ms = latency_ms(frames, active_sr);
            buf_items.push(AudioSelectOption {
                value: Some(frames),
                label: format!("{frames} frames ({ms:.1} ms)").into(),
            });
        }
        self.audio_selects.buffer_size.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(buf_items), window, cx);
            state.set_selected_value(&selected_buf, window, cx);
        });
    }

    pub fn refresh_midi_ports(&mut self, cx: &mut Context<Self>) {
        self.midi_input_ports = AudioEngine::list_midi_input_ports();
        self.midi_output_ports = AudioEngine::list_midi_output_ports();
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
        cx.spawn(async move |this, cx| {
            let folder = cx
                .background_executor()
                .spawn(async move { rfd::FileDialog::new().pick_folder() })
                .await;
            if let Some(dir) = folder {
                let _ = this.update(cx, |app, cx| {
                    let Some(list) = app.settings.plugins.folders_mut(format) else {
                        return;
                    };
                    if !list.contains(&dir) {
                        list.push(dir);
                        app.save_settings();
                        app.rescan_plugins(cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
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
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let extensions: Vec<_> = PluginFormat::INSTALLABLE
                        .iter()
                        .filter_map(|format| format.bundle_extension())
                        .collect();
                    rfd::FileDialog::new()
                        .add_filter("Audio Plugins", &extensions)
                        .pick_files()
                })
                .await;

            if let Some(paths) = picked {
                let _ = this.update(cx, |app, cx| {
                    let mut added = false;
                    for p in paths {
                        if app.settings.add_individual_plugin(p) {
                            added = true;
                        }
                    }
                    if added {
                        app.save_settings();
                        app.rescan_plugins(cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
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
                } else if app.settings_open && app.settings_tab == SettingsTab::Plugins {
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
