//! Settings Panel Modal:
//! - General tab: Startup preferences (Load last arrangement on startup).
//! - Audio tab: Output Interface, Input Interface, Sample Rate, and Buffer Size (`gpui-kit` `Select`).
//! - MIDI tab: MIDI input/output port track toggles.
//! - Plugins tab: VST3, CLAP, and AU search paths (with OS defaults), Individual Plugins
//!   picker, Reset to Defaults, and Rescan.

use std::path::PathBuf;

use daw_core::{PluginHost, latency_ms};
use daw_ui::{EmptyStateCard, ModalBackdrop, SectionHeader, SettingRow, StatusBanner, TogglePill};
use gpui_kit::{
    component::{
        Sizable as _,
        button::{Button, ButtonVariants as _},
        select::Select,
        switch::Switch,
    },
    prelude::FluentBuilder,
    *,
};

use crate::app::{DawApp, PluginPathKind, SettingsTab};
use crate::ui::widgets::PALETTE;

pub fn render_settings_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let active_tab = app.settings_tab;
    let app_dismiss = cx.entity().downgrade();

    let card = div()
        .id("settings-modal-card")
        .w(px(680.0))
        .h(px(540.0))
        .rounded(px(8.0))
        .bg(rgb(p.bg_elevated))
        .border_1()
        .border_color(rgb(p.border_strong))
        .shadow_lg()
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        // Header bar with tabs + close button
        .child(
            div()
                .flex_none()
                .h(px(44.0))
                .px(px(16.0))
                .bg(rgb(p.bg_dark))
                .border_b_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(14.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text_primary))
                                .child("Settings"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(4.0))
                                .child(
                                    TogglePill::new(
                                        "settings-tab-general",
                                        "General",
                                        active_tab == SettingsTab::General,
                                    )
                                    .active_bg(p.accent)
                                    .inactive_bg(p.bg_surface)
                                    .width(74.0)
                                    .height(24.0)
                                    .on_click(cx.listener(
                                        |this, _, _w, cx| {
                                            this.settings_tab = SettingsTab::General;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    TogglePill::new(
                                        "settings-tab-audio",
                                        "Audio",
                                        active_tab == SettingsTab::Audio,
                                    )
                                    .active_bg(p.accent)
                                    .inactive_bg(p.bg_surface)
                                    .width(68.0)
                                    .height(24.0)
                                    .on_click(cx.listener(
                                        |this, _, _w, cx| {
                                            this.settings_tab = SettingsTab::Audio;
                                            this.refresh_audio_devices(cx);
                                        },
                                    )),
                                )
                                .child(
                                    TogglePill::new(
                                        "settings-tab-midi",
                                        "MIDI",
                                        active_tab == SettingsTab::Midi,
                                    )
                                    .active_bg(p.accent)
                                    .inactive_bg(p.bg_surface)
                                    .width(64.0)
                                    .height(24.0)
                                    .on_click(cx.listener(
                                        |this, _, _w, cx| {
                                            this.settings_tab = SettingsTab::Midi;
                                            this.refresh_midi_ports(cx);
                                        },
                                    )),
                                )
                                .child(
                                    TogglePill::new(
                                        "settings-tab-plugins",
                                        "Plugins",
                                        active_tab == SettingsTab::Plugins,
                                    )
                                    .active_bg(p.accent)
                                    .inactive_bg(p.bg_surface)
                                    .width(74.0)
                                    .height(24.0)
                                    .on_click(cx.listener(
                                        |this, _, _w, cx| {
                                            this.settings_tab = SettingsTab::Plugins;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                )
                .child(
                    Button::new("settings-close-btn")
                        .secondary()
                        .small()
                        .label("Done")
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.close_settings(cx);
                        })),
                ),
        )
        // Scrollable body
        .child(
            div()
                .id("settings-body-scroll")
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .p(px(18.0))
                .child(match active_tab {
                    SettingsTab::General => render_general_settings_tab(app, cx).into_any_element(),
                    SettingsTab::Audio => render_audio_settings_tab(app, cx).into_any_element(),
                    SettingsTab::Midi => render_midi_settings_tab(app, cx).into_any_element(),
                    SettingsTab::Plugins => render_plugins_settings_tab(app, cx).into_any_element(),
                }),
        );

    ModalBackdrop::new("settings-modal-backdrop", card).on_dismiss(move |_w, cx| {
        let _ = app_dismiss.update(cx, |this, cx| {
            this.close_settings(cx);
        });
    })
}

fn render_general_settings_tab<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let load_last = app.settings.general.load_last_arrangement;
    let desc = match &app.settings.general.last_arrangement_path {
        Some(path) => format!(
            "Automatically reopen the last arrangement on launch ({}).",
            path.display()
        ),
        None => "Automatically reopen the most recently opened or saved arrangement on launch."
            .to_string(),
    };

    div().flex().flex_col().gap(px(16.0)).child(
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(SectionHeader::new("Startup & Session"))
            .child(
                SettingRow::new("Load last arrangement")
                    .description(desc)
                    .control(
                        Switch::new("setting-load-last-arrangement")
                            .small()
                            .checked(load_last)
                            .accessibility_label("Load last arrangement")
                            .on_change(cx.listener(|this, _, _w, cx| {
                                this.toggle_load_last_arrangement(cx);
                            })),
                    ),
            ),
    )
}

fn render_audio_settings_tab<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let active_sr = app.transport.sample_rate.max(1);
    let active_buf = app
        .engine
        .as_ref()
        .and_then(|e| e.buffer_size())
        .or(app.settings.audio.buffer_size);
    let latency_label = match active_buf {
        Some(frames) => format!("{frames} frames ({:.1} ms)", latency_ms(frames, active_sr)),
        None => "Device Default".to_string(),
    };

    let input_summary = match app.engine.as_ref() {
        Some(eng) => match eng.input_device_name() {
            Some(name) => format!(
                "In: {} · {} ch · {} Hz",
                name,
                eng.input_channels(),
                eng.input_sample_rate()
            ),
            None => match eng.input_error() {
                Some(err) => format!("In: Unavailable ({err})"),
                None => "In: None".to_string(),
            },
        },
        None => "In: None".to_string(),
    };
    let has_in_err = app.engine.as_ref().and_then(|e| e.input_error()).is_some();

    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        // Live status summary banner
        .child(
            StatusBanner::new(
                "ACTIVE AUDIO ENGINE",
                format!(
                    "Out: {} · {} Hz · {}",
                    app.device_name, active_sr, latency_label
                ),
            )
            .subtitle(input_summary, has_in_err)
            .trailing(
                TogglePill::new("btn-refresh-audio-devs", "Refresh Devices", false)
                    .inactive_bg(p.bg_surface)
                    .height(22.0)
                    .on_click(cx.listener(|this, _, _w, cx| {
                        this.refresh_audio_devices(cx);
                    })),
            ),
        )
        // Audio I/O & Engine select options (native gpui-kit Select components)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(SectionHeader::new("Audio Interface & Engine"))
                .child(
                    SettingRow::new("Audio Output Interface")
                        .description("Primary playback device for the master bus.")
                        .control(
                            Select::new(&app.audio_selects.output_device)
                                .small()
                                .w(px(280.0)),
                        ),
                )
                .child(
                    SettingRow::new("Audio Input Interface")
                        .description("Default hardware capture device for audio tracks.")
                        .control(
                            Select::new(&app.audio_selects.input_device)
                                .small()
                                .w(px(280.0)),
                        ),
                )
                .child(
                    SettingRow::new("Sample Rate")
                        .description("Audio engine sample rate in Hz.")
                        .control(
                            Select::new(&app.audio_selects.sample_rate)
                                .small()
                                .w(px(280.0)),
                        ),
                )
                .child(
                    SettingRow::new("Buffer Size & Output Latency")
                        .description("Smaller buffers reduce latency at higher CPU cost.")
                        .control(
                            Select::new(&app.audio_selects.buffer_size)
                                .small()
                                .w(px(280.0)),
                        ),
                ),
        )
}

fn render_midi_settings_tab<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let enabled_in = app
        .midi_input_ports
        .iter()
        .filter(|name| app.settings.midi.is_input_enabled(name))
        .count();
    let enabled_out = app
        .midi_output_ports
        .iter()
        .filter(|name| app.settings.midi.is_output_enabled(name))
        .count();

    div()
        .flex()
        .flex_col()
        .gap(px(18.0))
        // Summary banner
        .child(
            StatusBanner::new(
                "MIDI PORTS",
                format!(
                    "{enabled_in}/{} inputs active · {enabled_out}/{} outputs active",
                    app.midi_input_ports.len(),
                    app.midi_output_ports.len()
                ),
            )
            .trailing(
                TogglePill::new("btn-refresh-midi-ports", "Refresh MIDI Ports", false)
                    .inactive_bg(p.bg_surface)
                    .height(22.0)
                    .on_click(cx.listener(|this, _, _w, cx| {
                        this.refresh_midi_ports(cx);
                    })),
            ),
        )
        // MIDI Inputs section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(SectionHeader::new("MIDI Inputs (Track)"))
                .when(app.midi_input_ports.is_empty(), |el| {
                    el.child(EmptyStateCard::new(
                        "No MIDI input devices detected. Connect a MIDI controller and click Refresh.",
                    ))
                })
                .children(app.midi_input_ports.iter().enumerate().map(|(idx, port_name)| {
                    let enabled = app.settings.midi.is_input_enabled(port_name);
                    let name_clone = port_name.clone();
                    SettingRow::new(port_name.clone())
                        .muted_title(!enabled)
                        .control(
                            TogglePill::new(
                                ("midi-in-track-toggle", idx),
                                if enabled { "Track: On" } else { "Track: Off" },
                                enabled,
                            )
                            .active_bg(p.accent)
                            .inactive_bg(p.bg_surface)
                            .width(74.0)
                            .height(22.0)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.toggle_midi_input_port(name_clone.clone(), cx);
                            })),
                        )
                })),
        )
        // MIDI Outputs section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(SectionHeader::new("MIDI Outputs (Track)"))
                .when(app.midi_output_ports.is_empty(), |el| {
                    el.child(EmptyStateCard::new("No MIDI output ports detected."))
                })
                .children(app.midi_output_ports.iter().enumerate().map(|(idx, port_name)| {
                    let enabled = app.settings.midi.is_output_enabled(port_name);
                    let name_clone = port_name.clone();
                    SettingRow::new(port_name.clone())
                        .muted_title(!enabled)
                        .control(
                            TogglePill::new(
                                ("midi-out-track-toggle", idx),
                                if enabled { "Track: On" } else { "Track: Off" },
                                enabled,
                            )
                            .active_bg(p.accent)
                            .inactive_bg(p.bg_surface)
                            .width(74.0)
                            .height(22.0)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.toggle_midi_output_port(name_clone.clone(), cx);
                            })),
                        )
                })),
        )
}

fn render_plugins_settings_tab<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let cfg = &app.settings.plugins;

    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        // Summary + Rescan / Reset actions
        .child(
            StatusBanner::new(
                "PLUGIN CATALOG",
                if app.scanning_plugins {
                    "Scanning plugins...".to_string()
                } else {
                    format!("{} plugins indexed", app.scanned_plugins.len())
                },
            )
            .trailing(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(
                        TogglePill::new("btn-reset-plugin-paths", "Reset Defaults", false)
                            .inactive_bg(p.bg_surface)
                            .height(24.0)
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.reset_plugin_paths_to_defaults(cx);
                            })),
                    )
                    .child(
                        TogglePill::new("btn-settings-rescan", "Rescan Plugins", true)
                            .active_bg(p.accent)
                            .height(24.0)
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.rescan_plugins(cx);
                            })),
                    ),
            ),
        )
        // VST3 paths
        .child(render_path_list_section(
            "VST3 Search Folders",
            "vst3",
            &cfg.vst3_paths,
            PluginPathKind::Vst3,
            cx,
        ))
        // CLAP paths
        .child(render_path_list_section(
            "CLAP Search Folders",
            "clap",
            &cfg.clap_paths,
            PluginPathKind::Clap,
            cx,
        ))
        // AudioUnit (AU) section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    SectionHeader::new("AudioUnit (AU) — macOS").when(
                        cfg!(target_os = "macos"),
                        |el| {
                            el.trailing(
                                TogglePill::new(
                                    "toggle-au-registry",
                                    if cfg.scan_au_registry {
                                        "AU Scanning: On"
                                    } else {
                                        "AU Scanning: Off"
                                    },
                                    cfg.scan_au_registry,
                                )
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .height(20.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.toggle_au_scanning(cx);
                                })),
                            )
                        },
                    ),
                )
                .when(cfg!(target_os = "macos"), |el| {
                    el.child(render_path_list_section(
                        "AU Component Folders (macOS AudioComponent Registry)",
                        "au",
                        &cfg.au_paths,
                        PluginPathKind::Au,
                        cx,
                    ))
                })
                .when(!cfg!(target_os = "macos"), |el| {
                    el.child(EmptyStateCard::new(
                        "AudioUnit (.component) plugins are supported on macOS only.",
                    ))
                }),
        )
        // Individual Plugins section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    SectionHeader::new("Individual Plugins (.vst3 / .clap / .component)").trailing(
                        TogglePill::new("btn-add-individual-plugin", "+ Add Plugin...", false)
                            .inactive_bg(p.bg_surface)
                            .height(20.0)
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.add_individual_plugin_dialog(cx);
                            })),
                    ),
                )
                .when(cfg.individual_plugins.is_empty(), |el| {
                    el.child(EmptyStateCard::new(
                        "No individual plugins added yet. Click \"+ Add Plugin...\" or drag a plugin onto the Devices panel.",
                    ))
                })
                .children(cfg.individual_plugins.iter().enumerate().map(|(i, path)| {
                    render_path_row(
                        ("indiv-plugin", i),
                        path,
                        cx.listener(move |this, _, _w, cx| {
                            this.remove_individual_plugin(i, cx);
                        }),
                    )
                })),
        )
}

fn render_path_list_section<H: PluginHost + Send + Sync + 'static>(
    title: &'static str,
    id_prefix: &'static str,
    paths: &[PathBuf],
    kind: PluginPathKind,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            SectionHeader::new(title).trailing(
                TogglePill::new(("btn-add-path", kind as usize), "+ Add Folder...", false)
                    .inactive_bg(p.bg_surface)
                    .height(20.0)
                    .on_click(cx.listener(move |this, _, _w, cx| {
                        this.add_plugin_path_dialog(kind, cx);
                    })),
            ),
        )
        .when(paths.is_empty(), |el| {
            el.child(EmptyStateCard::new("No folders configured."))
        })
        .children(paths.iter().enumerate().map(|(idx, path)| {
            render_path_row(
                (id_prefix, idx),
                path,
                cx.listener(move |this, _, _w, cx| {
                    this.remove_plugin_path(kind, idx, cx);
                }),
            )
        }))
}

fn render_path_row(
    id: (&'static str, usize),
    path: &PathBuf,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let exists = path.exists();
    SettingRow::new(path.display().to_string())
        .muted_title(!exists)
        .control(
            Button::new(id)
                .danger()
                .xsmall()
                .label("×")
                .on_click(on_remove),
        )
}
