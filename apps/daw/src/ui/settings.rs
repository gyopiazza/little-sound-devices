//! Settings Panel Modal:
//! - Audio tab: Output Interface, Sample Rate, Buffer Size & live Latency (ms), Refresh.
//! - Plugins tab: VST3, CLAP, and AU search paths (with OS defaults), Individual Plugins
//!   picker, Reset to Defaults, and Rescan.

use std::path::PathBuf;

use daw_core::{PluginHost, STANDARD_BUFFER_SIZES, STANDARD_SAMPLE_RATES, latency_ms};
use daw_ui::TogglePill;
use gpui_kit::{prelude::FluentBuilder, *};

use crate::app::{DawApp, PluginPathKind, SettingsTab};
use crate::ui::widgets::PALETTE;

pub fn render_settings_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let active_tab = app.settings_tab;

    div()
        .id("settings-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(rgba(0x00000099))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _w, cx| {
                cx.stop_propagation();
                this.close_settings(cx);
            }),
        )
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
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
                                                "settings-tab-audio",
                                                "Audio",
                                                active_tab == SettingsTab::Audio,
                                            )
                                            .active_bg(p.accent)
                                            .inactive_bg(p.bg_surface)
                                            .width(68.0)
                                            .height(24.0)
                                            .on_click(cx.listener(|this, _, _w, cx| {
                                                this.settings_tab = SettingsTab::Audio;
                                                this.refresh_audio_devices(cx);
                                            })),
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
                                            .on_click(cx.listener(|this, _, _w, cx| {
                                                this.settings_tab = SettingsTab::Midi;
                                                this.refresh_midi_ports(cx);
                                            })),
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
                                            .on_click(cx.listener(|this, _, _w, cx| {
                                                this.settings_tab = SettingsTab::Plugins;
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("settings-close-btn")
                                .px(px(10.0))
                                .h(px(24.0))
                                .rounded(px(4.0))
                                .bg(rgb(p.bg_surface))
                                .hover(|s| s.bg(rgb(p.bg_panel)))
                                .border_1()
                                .border_color(rgb(p.border))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(rgb(p.text_primary))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.close_settings(cx);
                                }))
                                .child("Done"),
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
                            SettingsTab::Audio => {
                                render_audio_settings_tab(app, cx).into_any_element()
                            }
                            SettingsTab::Midi => {
                                render_midi_settings_tab(app, cx).into_any_element()
                            }
                            SettingsTab::Plugins => {
                                render_plugins_settings_tab(app, cx).into_any_element()
                            }
                        }),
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

    let selected_device = app.settings.audio.device_name.clone();
    let selected_input_device = app.settings.audio.input_device_name.clone();
    let selected_sr = app.settings.audio.sample_rate;
    let selected_buf = app.settings.audio.buffer_size;

    // Determine supported sample rates for the selected device (or standard set)
    let available_rates: Vec<u32> = app
        .audio_devices
        .iter()
        .find(|d| match &selected_device {
            Some(name) => &d.name == name,
            None => d.is_default,
        })
        .map(|d| d.supported_sample_rates.clone())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| STANDARD_SAMPLE_RATES.to_vec());

    let mut device_rows = Vec::new();
    // "System Default" row
    let is_sys_default = selected_device.is_none();
    device_rows.push(
        div()
            .id("audio-dev-system-default")
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(4.0))
            .bg(if is_sys_default {
                rgb(p.bg_selected)
            } else {
                rgb(p.bg_panel)
            })
            .hover(|s| s.bg(rgb(p.bg_surface)))
            .border_1()
            .border_color(if is_sys_default {
                rgb(p.accent)
            } else {
                rgb(p.border)
            })
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _w, cx| {
                this.set_audio_device(None, cx);
            }))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text_primary))
                    .child("System Default Output"),
            )
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(rgb(p.text_muted))
                    .child("Auto"),
            ),
    );

    for (idx, dev) in app.audio_devices.iter().enumerate() {
        let dev_name = dev.name.clone();
        let is_selected = selected_device.as_deref() == Some(dev_name.as_str());
        let subtitle = format!(
            "{} · {} ch · {} Hz{}",
            dev.host_name,
            dev.channels,
            dev.default_sample_rate,
            if dev.is_default { " · Default" } else { "" }
        );
        device_rows.push(
            div()
                .id(("audio-dev-row", idx))
                .w_full()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(4.0))
                .bg(if is_selected {
                    rgb(p.bg_selected)
                } else {
                    rgb(p.bg_panel)
                })
                .hover(|s| s.bg(rgb(p.bg_surface)))
                .border_1()
                .border_color(if is_selected {
                    rgb(p.accent)
                } else {
                    rgb(p.border)
                })
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _w, cx| {
                    this.set_audio_device(Some(dev_name.clone()), cx);
                }))
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text_primary))
                        .child(dev.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.0))
                        .text_color(rgb(p.text_muted))
                        .child(subtitle),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(18.0))
        // Live status summary banner
        .child(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(5.0))
                .bg(rgb(p.bg_dark))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(p.text_muted))
                                .child("ACTIVE AUDIO ENGINE"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.accent))
                                .child(format!(
                                    "Out: {} · {} Hz · {}",
                                    app.device_name, active_sr, latency_label
                                )),
                        )
                        .child({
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
                            let has_err = app
                                .engine
                                .as_ref()
                                .and_then(|e| e.input_error())
                                .is_some();
                            div()
                                .text_size(px(10.5))
                                .text_color(if has_err {
                                    rgb(0xE07A5F)
                                } else {
                                    rgb(p.text_muted)
                                })
                                .child(input_summary)
                        }),
                )
                .child(
                    TogglePill::new("btn-refresh-audio-devs", "Refresh Devices", false)
                        .inactive_bg(p.bg_surface)
                        .height(22.0)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.refresh_audio_devices(cx);
                        })),
                ),
        )
        // Output Interface section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(section_title("Audio Output Interface"))
                .child(div().flex().flex_col().gap(px(4.0)).children(device_rows)),
        )
        // Input Interface section
        .child({
            let mut input_rows = Vec::new();
            let is_in_default = selected_input_device.is_none();
            input_rows.push(
                div()
                    .id("audio-in-dev-system-default")
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(4.0))
                    .bg(if is_in_default {
                        rgb(p.bg_selected)
                    } else {
                        rgb(p.bg_panel)
                    })
                    .hover(|s| s.bg(rgb(p.bg_surface)))
                    .border_1()
                    .border_color(if is_in_default {
                        rgb(p.accent)
                    } else {
                        rgb(p.border)
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _w, cx| {
                        this.set_audio_input_device(None, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text_primary))
                            .child("System Default Input"),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(p.text_muted))
                            .child("Auto"),
                    ),
            );
            for (idx, dev) in app.audio_input_devices.iter().enumerate() {
                let dev_name = dev.name.clone();
                let is_selected = selected_input_device.as_deref() == Some(dev_name.as_str());
                let subtitle = format!(
                    "{} · {} ch · {} Hz{}",
                    dev.host_name,
                    dev.channels,
                    dev.default_sample_rate,
                    if dev.is_default { " · Default" } else { "" }
                );
                input_rows.push(
                    div()
                        .id(("audio-in-dev-row", idx))
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(4.0))
                        .bg(if is_selected {
                            rgb(p.bg_selected)
                        } else {
                            rgb(p.bg_panel)
                        })
                        .hover(|s| s.bg(rgb(p.bg_surface)))
                        .border_1()
                        .border_color(if is_selected {
                            rgb(p.accent)
                        } else {
                            rgb(p.border)
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.set_audio_input_device(Some(dev_name.clone()), cx);
                        }))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text_primary))
                                .child(dev.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.0))
                                .text_color(rgb(p.text_muted))
                                .child(subtitle),
                        ),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(section_title("Audio Input Interface"))
                .child(div().flex().flex_col().gap(px(4.0)).children(input_rows))
        })
        // Sample Rate section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(section_title("Sample Rate"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            TogglePill::new("sr-default", "Device Default", selected_sr.is_none())
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .height(24.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_audio_sample_rate(None, cx);
                                })),
                        )
                        .children(available_rates.into_iter().map(|sr| {
                            let is_active = selected_sr == Some(sr);
                            TogglePill::new(
                                ("sr-opt", sr as usize),
                                format!("{sr} Hz"),
                                is_active,
                            )
                            .active_bg(p.accent)
                            .inactive_bg(p.bg_surface)
                            .height(24.0)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.set_audio_sample_rate(Some(sr), cx);
                            }))
                        })),
                ),
        )
        // Buffer Size / Latency section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(section_title("Buffer Size & Output Latency"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            TogglePill::new("buf-default", "Default", selected_buf.is_none())
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .height(24.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_audio_buffer_size(None, cx);
                                })),
                        )
                        .children(STANDARD_BUFFER_SIZES.iter().copied().map(|frames| {
                            let is_active = selected_buf == Some(frames);
                            let ms = latency_ms(frames, active_sr);
                            TogglePill::new(
                                ("buf-opt", frames as usize),
                                format!("{frames} ({ms:.1} ms)"),
                                is_active,
                            )
                            .active_bg(p.accent)
                            .inactive_bg(p.bg_surface)
                            .height(24.0)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.set_audio_buffer_size(Some(frames), cx);
                            }))
                        })),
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
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(5.0))
                .bg(rgb(p.bg_dark))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(p.text_muted))
                                .child("MIDI PORTS"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.accent))
                                .child(format!(
                                    "{enabled_in}/{} inputs active · {enabled_out}/{} outputs active",
                                    app.midi_input_ports.len(),
                                    app.midi_output_ports.len()
                                )),
                        ),
                )
                .child(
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
                .child(section_title("MIDI Inputs (Track)"))
                .when(app.midi_input_ports.is_empty(), |el| {
                    el.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(4.0))
                            .bg(rgb(p.bg_panel))
                            .border_1()
                            .border_color(rgb(p.border))
                            .text_size(px(11.0))
                            .text_color(rgb(p.text_muted))
                            .child("No MIDI input devices detected. Connect a MIDI controller and click Refresh."),
                    )
                })
                .children(app.midi_input_ports.iter().enumerate().map(|(idx, port_name)| {
                    let enabled = app.settings.midi.is_input_enabled(port_name);
                    let name_clone = port_name.clone();
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(4.0))
                        .bg(rgb(p.bg_panel))
                        .border_1()
                        .border_color(if enabled {
                            rgb(p.border_strong)
                        } else {
                            rgb(p.border)
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if enabled {
                                    rgb(p.text_primary)
                                } else {
                                    rgb(p.text_muted)
                                })
                                .child(port_name.clone()),
                        )
                        .child(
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
                .child(section_title("MIDI Outputs (Track)"))
                .when(app.midi_output_ports.is_empty(), |el| {
                    el.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(4.0))
                            .bg(rgb(p.bg_panel))
                            .border_1()
                            .border_color(rgb(p.border))
                            .text_size(px(11.0))
                            .text_color(rgb(p.text_muted))
                            .child("No MIDI output ports detected."),
                    )
                })
                .children(app.midi_output_ports.iter().enumerate().map(|(idx, port_name)| {
                    let enabled = app.settings.midi.is_output_enabled(port_name);
                    let name_clone = port_name.clone();
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(4.0))
                        .bg(rgb(p.bg_panel))
                        .border_1()
                        .border_color(if enabled {
                            rgb(p.border_strong)
                        } else {
                            rgb(p.border)
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if enabled {
                                    rgb(p.text_primary)
                                } else {
                                    rgb(p.text_muted)
                                })
                                .child(port_name.clone()),
                        )
                        .child(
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
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(5.0))
                .bg(rgb(p.bg_dark))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(p.text_muted))
                                .child("PLUGIN CATALOG"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.accent))
                                .child(if app.scanning_plugins {
                                    "Scanning plugins...".to_string()
                                } else {
                                    format!("{} plugins indexed", app.scanned_plugins.len())
                                }),
                        ),
                )
                .child(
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
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(section_title("AudioUnit (AU) — macOS"))
                        .when(cfg!(target_os = "macos"), |el| {
                            el.child(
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
                        }),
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
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(p.text_muted))
                            .child("AudioUnit (.component) plugins are supported on macOS only."),
                    )
                }),
        )
        // Individual Plugins section
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(section_title("Individual Plugins (.vst3 / .clap / .component)"))
                        .child(
                            TogglePill::new("btn-add-individual-plugin", "+ Add Plugin...", false)
                                .inactive_bg(p.bg_surface)
                                .height(20.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.add_individual_plugin_dialog(cx);
                                })),
                        ),
                )
                .when(cfg.individual_plugins.is_empty(), |el| {
                    el.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(4.0))
                            .bg(rgb(p.bg_panel))
                            .border_1()
                            .border_color(rgb(p.border))
                            .text_size(px(11.0))
                            .text_color(rgb(p.text_muted))
                            .child("No individual plugins added yet. Click \"+ Add Plugin...\" or drag a plugin onto the Devices panel."),
                    )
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
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(section_title(title))
                .child(
                    TogglePill::new(("btn-add-path", kind as usize), "+ Add Folder...", false)
                        .inactive_bg(p.bg_surface)
                        .height(20.0)
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.add_plugin_path_dialog(kind, cx);
                        })),
                ),
        )
        .when(paths.is_empty(), |el| {
            el.child(
                div()
                    .p(px(8.0))
                    .rounded(px(4.0))
                    .bg(rgb(p.bg_panel))
                    .border_1()
                    .border_color(rgb(p.border))
                    .text_size(px(11.0))
                    .text_color(rgb(p.text_muted))
                    .child("No folders configured."),
            )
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
    let p = PALETTE;
    let exists = path.exists();
    div()
        .w_full()
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(4.0))
        .bg(rgb(p.bg_panel))
        .border_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .truncate()
                .text_size(px(11.0))
                .text_color(if exists {
                    rgb(p.text_primary)
                } else {
                    rgb(p.text_muted)
                })
                .child(path.display().to_string()),
        )
        .child(
            div()
                .id(id)
                .flex_none()
                .px(px(6.0))
                .h(px(18.0))
                .rounded(px(3.0))
                .bg(rgb(p.bg_surface))
                .hover(|s| s.bg(rgb(0x6B2D2D)))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(10.5))
                .text_color(rgb(p.text_muted))
                .on_click(on_remove)
                .child("×"),
        )
}

fn section_title(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(PALETTE.text_primary))
        .child(text)
}
