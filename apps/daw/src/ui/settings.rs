//! Settings Panel Modal:
//! - General tab: Startup preferences (Load last arrangement on startup) and agent control.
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
    let active_tab = app.settings_tab;
    let app_dismiss = cx.entity().downgrade();
    let p = PALETTE;

    let tab_buttons = div()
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
            .on_click(cx.listener(|this, _, _w, cx| {
                this.settings_tab = SettingsTab::General;
                cx.notify();
            })),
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
        );

    let done_button = Button::new("settings-close-btn")
        .secondary()
        .small()
        .label("Done")
        .on_click(cx.listener(|this, _, _w, cx| {
            this.close_settings(cx);
        }));

    let body = match active_tab {
        SettingsTab::General => render_general_settings_tab(app, cx).into_any_element(),
        SettingsTab::Audio => render_audio_settings_tab(app, cx).into_any_element(),
        SettingsTab::Midi => render_midi_settings_tab(app, cx).into_any_element(),
        SettingsTab::Plugins => render_plugins_settings_tab(app, cx).into_any_element(),
    };

    render_settings_modal_shell(
        tab_buttons.into_any_element(),
        done_button.into_any_element(),
        body,
        move |_w, cx| {
            let _ = app_dismiss.update(cx, |this, cx| {
                this.close_settings(cx);
            });
        },
    )
}

fn render_settings_modal_shell(
    tab_buttons: AnyElement,
    done_button: AnyElement,
    body: AnyElement,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = PALETTE;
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
                        .child(tab_buttons),
                )
                .child(done_button),
        )
        // Scrollable body
        .child(
            div()
                .id("settings-body-scroll")
                .flex()
                .flex_col()
                .min_h_0()
                .min_w_0()
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .p(px(18.0))
                .child(body),
        );

    ModalBackdrop::new("settings-modal-backdrop", card).on_dismiss(on_dismiss)
}

fn render_general_settings_tab<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let load_last = app.settings.general.load_last_project;
    let desc = match &app.settings.general.last_project_path {
        Some(path) => format!(
            "Automatically reopen the last project on launch ({}).",
            path.display()
        ),
        None => "Automatically reopen the most recently opened or saved project on launch."
            .to_string(),
    };

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(render_general_settings_content(
            desc,
            load_last,
            cx.listener(|this, _, _w, cx| {
                this.toggle_load_last_project(cx);
            }),
        ))
        .child(render_agent_settings(app.settings.control.enabled, cx))
}

fn render_agent_settings<H: PluginHost + Send + Sync + 'static>(
    enabled: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(SectionHeader::new("AI Agents"))
        .child(
            SettingRow::new("Allow agent control")
                .description(
                    "Let AI agents on this computer read and edit the open project. \
                     Every change they make can be undone.",
                )
                .control(
                    Switch::new("setting-agent-control")
                        .small()
                        .checked(enabled)
                        .accessibility_label("Allow agent control")
                        .on_change(cx.listener(|this, _, _w, cx| this.toggle_agent_control(cx))),
                ),
        )
        .when(enabled, |section| {
            section.child(
                SettingRow::new("Connect an agent")
                    .description("Add this entry to your agent's MCP server configuration.")
                    .control(
                        Button::new("copy-agent-config")
                            .secondary()
                            .small()
                            .label("Copy Configuration")
                            .on_click(|_, _w, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    daw_control::bridge::client_config(),
                                ));
                            }),
                    ),
            )
        })
}

fn render_general_settings_content(
    desc: String,
    load_last: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(SectionHeader::new("Startup & Project"))
            .child(
                SettingRow::new("Load last project")
                    .description(desc)
                    .control(
                        Switch::new("setting-load-last-project")
                            .small()
                            .checked(load_last)
                            .accessibility_label("Load last project")
                            .on_change(on_change),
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
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(16.0))
        // Live status summary banner
        .child(
            StatusBanner::new(
                "ACTIVE AUDIO ENGINE",
                format!(
                    "Out: {} · {} Hz · {}",
                    app.output_device_name, active_sr, latency_label
                ),
            )
            .subtitle(input_summary, has_in_err)
            .trailing(
                TogglePill::new("btn-refresh-audio-devs", "Refresh Interfaces", false)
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
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(SectionHeader::new("Audio Interface & Engine"))
                .child(
                    SettingRow::new("Audio Output Interface")
                        .description("Primary playback interface for the Master track.")
                        .control(
                            Select::new(&app.audio_selects.output_device)
                                .small()
                                .w(px(280.0)),
                        ),
                )
                .child(
                    SettingRow::new("Audio Input Interface")
                        .description("Default hardware capture interface for audio tracks.")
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
        .w_full()
        .min_w_0()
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
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(SectionHeader::new("MIDI Inputs (Track)"))
                .when(app.midi_input_ports.is_empty(), |el| {
                    el.child(EmptyStateCard::new(
                        "No MIDI input ports detected. Connect a MIDI controller and click Refresh.",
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
                .w_full()
                .min_w_0()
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
        .w_full()
        .min_w_0()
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
                .w_full()
                .min_w_0()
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
                .w_full()
                .min_w_0()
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
        .w_full()
        .min_w_0()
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

#[cfg(test)]
mod tests {
    use super::{render_general_settings_content, render_settings_modal_shell};
    use gpui_kit::{
        AnyElement, App, AppContext as _, Bounds, Context, Element, ElementId, Entity,
        FontWeight, GlobalElementId, InspectorElementId, LayoutId, Pixels, Point, Render,
        SharedString, StyleRefinement, StyledText, TestAppContext, TextLayout, WeakEntity, Window,
        WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
        component::{
            Sizable as _, Theme, ThemeMode,
            switch::Switch,
        },
        test::TestWindowExt as _,
    };
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    /// Zero-style pass-through element that records the laid-out bounds of its child
    /// without inserting any extra `div` or modifying Taffy layout behavior.
    struct MeasureBounds {
        child: AnyElement,
        out: Rc<Cell<Bounds<Pixels>>>,
    }

    impl Element for MeasureBounds {
        type RequestLayoutState = ();
        type PrepaintState = ();

        fn id(&self) -> Option<ElementId> {
            None
        }

        fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
            None
        }

        fn request_layout(
            &mut self,
            _id: Option<&GlobalElementId>,
            _inspector_id: Option<&InspectorElementId>,
            window: &mut Window,
            cx: &mut App,
        ) -> (LayoutId, Self::RequestLayoutState) {
            let layout_id = self.child.request_layout(window, cx);
            (layout_id, ())
        }

        fn prepaint(
            &mut self,
            _id: Option<&GlobalElementId>,
            _inspector_id: Option<&InspectorElementId>,
            bounds: Bounds<Pixels>,
            _req: &mut Self::RequestLayoutState,
            window: &mut Window,
            cx: &mut App,
        ) {
            self.out.set(bounds);
            self.child.prepaint(window, cx);
        }

        fn paint(
            &mut self,
            _id: Option<&GlobalElementId>,
            _inspector_id: Option<&InspectorElementId>,
            _bounds: Bounds<Pixels>,
            _req: &mut Self::RequestLayoutState,
            _pre: &mut Self::PrepaintState,
            window: &mut Window,
            cx: &mut App,
        ) {
            self.child.paint(window, cx);
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ProbeTab {
        General,
        Audio,
    }

    struct SettingsHarness {
        inner: Option<Entity<SettingsInnerView>>,
    }

    struct SettingsInnerView {
        parent: WeakEntity<SettingsHarness>,
        settings_open: bool,
        tab: ProbeTab,
        load_last: bool,
        desc: String,
        body_bounds: Rc<Cell<Bounds<Pixels>>>,
        probe_text_layout: Rc<RefCell<Option<TextLayout>>>,
        probe_desc_bounds: Rc<Cell<Bounds<Pixels>>>,
        select_row_desc_bounds: Rc<Cell<Bounds<Pixels>>>,
        select_ctrl_bounds: Rc<Cell<Bounds<Pixels>>>,
    }

    impl Render for SettingsInnerView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            if !self.settings_open {
                return div().size_full().into_any_element();
            }

            let parent = self.parent.clone();
            let content = match self.tab {
                ProbeTab::General => {
                    let on_change = {
                        let parent = parent.clone();
                        move |next: &bool, _w: &mut Window, cx: &mut App| {
                            let next = *next;
                            let _ = parent.update(cx, |p, cx| {
                                if let Some(ref inner) = p.inner {
                                    inner.update(cx, |i, cx| {
                                        i.load_last = next;
                                        cx.notify();
                                    });
                                }
                            });
                        }
                    };
                    let probe_styled = StyledText::new(SharedString::from(self.desc.clone()));
                    *self.probe_text_layout.borrow_mut() = Some(probe_styled.layout().clone());
                    let probe_row = div()
                        .w_full()
                        .min_w_0()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(4.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_auto()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child("Load last arrangement (probe)"),
                                )
                                .child(MeasureBounds {
                                    child: div()
                                        .w_full()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(px(10.0))
                                        .text_color(rgb(0x9BA3B0))
                                        .child(probe_styled)
                                        .into_any_element(),
                                    out: Rc::clone(&self.probe_desc_bounds),
                                }),
                        )
                        .child(
                            div().flex_none().child(
                                Switch::new("probe-switch")
                                    .small()
                                    .checked(self.load_last),
                            ),
                        );

                    // Also test a wide fixed control + long unbroken title (`SettingRow` equivalent
                    // using real `SettingRow` wrapping a measured fixed-width `w(280)` control).
                    let fixed_ctrl = MeasureBounds {
                        child: div().w(px(280.0)).h(px(24.0)).into_any_element(),
                        out: Rc::clone(&self.select_ctrl_bounds),
                    };
                    let fixed_row = MeasureBounds {
                        child: daw_ui::SettingRow::new(
                            "/Users/example/Library/Audio/Plug-Ins/VST3/VeryLongPluginFolderNameWithoutSpaces.vst3",
                        )
                        .description(self.desc.clone())
                        .control(fixed_ctrl)
                        .into_any_element(),
                        out: Rc::clone(&self.select_row_desc_bounds),
                    };

                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(16.0))
                        .child(render_general_settings_content(
                            self.desc.clone(),
                            self.load_last,
                            on_change,
                        ))
                        .child(probe_row)
                        .child(fixed_row)
                        .into_any_element()
                }
                ProbeTab::Audio => div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child("Audio tab")
                    .into_any_element(),
            };

            let body = MeasureBounds {
                child: content,
                out: Rc::clone(&self.body_bounds),
            };

            div()
                .id("daw-root")
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(render_settings_modal_shell(
                    div().into_any_element(),
                    div().into_any_element(),
                    body.into_any_element(),
                    |_, _| {},
                ))
                .into_any_element()
        }
    }

    impl Render for SettingsHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            if let Some(ref inner) = self.inner {
                return inner
                    .clone()
                    .cached(StyleRefinement::default().size_full())
                    .into_any_element();
            }
            div().size_full().into_any_element()
        }
    }

    #[gpui_kit::test]
    fn settings_general_paragraph_layout_does_not_collapse_to_one_char_per_line(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| Theme::change(ThemeMode::Dark, None, cx));

        let body_bounds = Rc::new(Cell::new(Bounds::default()));
        let desc_bounds = Rc::new(Cell::new(Bounds::default()));
        let text_layout = Rc::new(RefCell::new(None));
        let select_row_bounds = Rc::new(Cell::new(Bounds::default()));
        let select_ctrl_bounds = Rc::new(Cell::new(Bounds::default()));

        let bb_setup = Rc::clone(&body_bounds);
        let db_setup = Rc::clone(&desc_bounds);
        let tl_setup = Rc::clone(&text_layout);
        let sr_setup = Rc::clone(&select_row_bounds);
        let sc_setup = Rc::clone(&select_ctrl_bounds);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Point::default(),
                size(px(1360.0), px(840.0)),
            ))),
            ..Default::default()
        };
        let (handle, harness) = cx
            .update(|cx| {
                gpui_kit::open_window(options, cx, move |_window, cx| {
                    let harness = cx.new(|_| SettingsHarness { inner: None });
                    let weak = harness.downgrade();
                    let inner = cx.new(|_| SettingsInnerView {
                        parent: weak,
                        settings_open: false,
                        tab: ProbeTab::General,
                        load_last: true,
                        desc: "Automatically reopen the last arrangement on launch (/Users/example/Projects/music/my-very-long-arrangement.daw).".to_string(),
                        body_bounds: bb_setup,
                        probe_text_layout: tl_setup,
                        probe_desc_bounds: db_setup,
                        select_row_desc_bounds: sr_setup,
                        select_ctrl_bounds: sc_setup,
                    });
                    harness.update(cx, |h, _| {
                        h.inner = Some(inner);
                    });
                    harness
                })
            })
            .unwrap();

        let switch_width = |window: &Window| {
            f32::from(window.find("setting-load-last-project").bounds().size.width)
        };

        // 1. Closed -> open transition under retained `window.draw`
        let (bb0, db0, lines0, sw_w0, sr0, sc0) = cx
            .update_window(handle, |_, window, cx| {
                window.draw(cx).clear(cx);
                harness.update(cx, |h, cx| {
                    if let Some(ref inner) = h.inner {
                        inner.update(cx, |i, cx| {
                            i.settings_open = true;
                            cx.notify();
                        });
                    }
                    cx.notify();
                });
                window.draw(cx).clear(cx);
                let lines = text_layout
                    .borrow()
                    .as_ref()
                    .map(|tl| tl.wrapped_text().lines().count())
                    .unwrap_or(0);
                (
                    body_bounds.get(),
                    desc_bounds.get(),
                    lines,
                    switch_width(window),
                    select_row_bounds.get(),
                    select_ctrl_bounds.get(),
                )
            })
            .unwrap();

        assert!(f32::from(bb0.size.width) > 600.0, "body width: {bb0:?}");
        assert!(f32::from(db0.size.width) > 500.0, "desc width: {db0:?}");
        assert!(f32::from(db0.size.height) < 60.0, "desc height: {db0:?}");
        assert!(lines0 <= 3, "unexpected wrapped line count: {lines0}");
        assert!(sw_w0 >= 26.0, "switch shrunk unexpectedly: {sw_w0}");
        assert!(
            (f32::from(sc0.size.width) - 280.0).abs() < 1.0,
            "fixed 280px control shrunk: {sc0:?}"
        );
        assert!(
            f32::from(sr0.size.height) < 100.0,
            "fixed-control row wrapped badly: {sr0:?}"
        );

        // 2. Click Switch and advance clock without forcing `inner.notify()` every frame
        cx.update_window(handle, |_, window, cx| {
            window.click("setting-load-last-project", cx);
        })
        .unwrap();
        for _ in 0..25 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update_window(handle, |_, window, cx| {
                window.draw(cx).clear(cx);
                let db = desc_bounds.get();
                let lines = text_layout
                    .borrow()
                    .as_ref()
                    .map(|tl| tl.wrapped_text().lines().count())
                    .unwrap_or(0);
                assert!(f32::from(db.size.width) > 500.0, "anim desc width: {db:?}");
                assert!(f32::from(db.size.height) < 60.0, "anim desc height: {db:?}");
                assert!(lines <= 3, "anim lines={lines}");
                assert!(switch_width(window) >= 26.0);
            })
            .unwrap();
        }

        // 3. Switch Audio -> General with short description
        cx.update_window(handle, |_, window, cx| {
            harness.update(cx, |h, cx| {
                if let Some(ref inner) = h.inner {
                    inner.update(cx, |i, cx| {
                        i.tab = ProbeTab::Audio;
                        cx.notify();
                    });
                }
            });
            window.draw(cx).clear(cx);
            harness.update(cx, |h, cx| {
                if let Some(ref inner) = h.inner {
                    inner.update(cx, |i, cx| {
                        i.tab = ProbeTab::General;
                        i.desc = "Automatically reopen the most recently opened or saved arrangement on launch.".to_string();
                        cx.notify();
                    });
                }
            });
            window.draw(cx).clear(cx);
            let db = desc_bounds.get();
            let lines = text_layout
                .borrow()
                .as_ref()
                .map(|tl| tl.wrapped_text().lines().count())
                .unwrap_or(0);
            assert!(f32::from(db.size.width) > 500.0, "tab desc width: {db:?}");
            assert!(f32::from(db.size.height) < 40.0, "tab desc height: {db:?}");
            assert!(lines <= 2, "short desc lines={lines}");
        })
        .unwrap();
    }
}
