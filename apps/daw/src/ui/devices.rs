//! Bottom resizable Devices Panel: shows the selected track's plugin chain
//! and right-click context menu to insert VST3 / CLAP / AU plugins.

use daw_core::{DeviceSlot, PluginHost, TrackColor, TrackId};
use daw_ui::{FormatBadge, TogglePill, track_rgb};
use gpui_kit::{
    component::{
        Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::{ContextMenuExt as _, PopupMenuItem},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
    *,
};

use crate::app::{BrowserItem, DawApp, DeviceStatus};
use crate::ui::widgets::{PALETTE, append_track_plugin_submenus};

pub fn render_devices_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let selected_id = app.project.selected_track;
    let selected_track = app.project.track(selected_id);
    let track_name = selected_track
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "Master".to_string());
    let track_color = selected_track
        .map(|t| t.color)
        .unwrap_or(TrackColor::MASTER);
    let devices: Vec<DeviceSlot> = selected_track
        .map(|t| t.devices.clone())
        .unwrap_or_default();

    let plugins = app.scanned_plugins.clone();
    let app_weak = cx.entity().downgrade();
    let scan_label = if app.scanning_plugins {
        "Scanning plugins...".to_string()
    } else {
        format!("{} plugins available", app.scanned_plugins.len())
    };

    let is_empty = devices.is_empty();
    let mut device_cards = Vec::with_capacity(devices.len());
    for slot in devices {
        device_cards.push(render_device_card(selected_id, app.device_status(slot.id), slot, cx));
    }

    div()
        .id("daw-devices-panel")
        .size_full()
        .bg(rgb(p.bg_dark))
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _ev: &MouseDownEvent, _w, cx| {
                this.clear_time_selection(cx);
            }),
        )
        // OS drag-and-drop for VST3 / CLAP / AU plugins directly onto the selected track
        .drag_over::<ExternalPaths>(move |style, _, _, _| {
            style
                .border_2()
                .border_color(rgb(p.accent))
                .bg(rgb(0x232833))
        })
        .on_drop(cx.listener(|this, paths: &ExternalPaths, _w, cx| {
            this.import_dropped_plugins(paths.paths().to_vec(), cx);
        }))
        .drag_over::<BrowserItem>(move |style, _, _, _| {
            style
                .border_2()
                .border_color(rgb(p.accent))
                .bg(rgb(0x232833))
        })
        .on_drop(cx.listener(move |this, item: &BrowserItem, _w, cx| {
            let beat = this.effective_insert_marker_beat();
            this.add_browser_item(item, Some(selected_id), beat, cx);
        }))
        .context_menu(move |menu, window, cx| {
            let app_rescan = app_weak.clone();
            let menu = menu
                .item(
                    PopupMenuItem::new("Rescan Plugins").on_click(move |_, _w, cx| {
                        let _ = app_rescan.update(cx, |this, cx| {
                            this.rescan_plugins(cx);
                        });
                    }),
                )
                .separator();
            append_track_plugin_submenus(menu, selected_id, &plugins, app_weak.clone(), window, cx)
        })
        // Header strip
        .child(
            div()
                .flex_none()
                .h(px(26.0))
                .px(px(10.0))
                .bg(rgb(p.bg_panel))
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
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded(px(2.0))
                                .bg(track_rgb(track_color)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text_primary))
                                .child(format!("Devices — {track_name}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(p.text_muted))
                                .child("Right-click to insert VST3 / CLAP / AU plugin"),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(p.accent))
                                .child(scan_label),
                        ),
                ),
        )
        // Horizontal scrollable device chain
        .child(
            div()
                .id("devices-chain-scroll")
                .flex_1()
                .w_full()
                .overflow_x_scroll()
                .px(px(10.0))
                .py(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .when(is_empty, |el| {
                    el.justify_center().child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(p.text_muted))
                            .child("Drop or right-click here to insert a VST3, CLAP, or AU plugin"),
                    )
                })
                .children(device_cards),
        )
}

fn render_device_card<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    status: DeviceStatus,
    slot: DeviceSlot,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let device_id = slot.id;
    let bypassed = slot.bypassed;
    let name = slot.name.clone();
    let vendor = slot.descriptor.vendor.clone();

    div()
        .id(("device-card", device_id.0))
        .flex_none()
        .w(px(188.0))
        .h(px(86.0))
        .rounded(px(4.0))
        .bg(if bypassed {
            rgb(p.bg_panel)
        } else {
            rgb(p.bg_surface)
        })
        .border_1()
        .border_color(if bypassed {
            rgb(p.border)
        } else {
            rgb(p.border_strong)
        })
        .flex()
        .flex_col()
        .justify_between()
        .overflow_hidden()
        // Top title bar: Bypass toggle + Format badge + Remove button
        .child(
            div()
                .h(px(24.0))
                .px(px(6.0))
                .bg(rgb(p.bg_elevated))
                .border_b_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            TogglePill::new(
                                ("dev-bypass", device_id.0),
                                if bypassed { "Off" } else { "On" },
                                !bypassed,
                            )
                            .active_bg(p.accent)
                            .inactive_bg(p.mute_off)
                            .height(15.0)
                            .on_click(cx.listener(
                                move |this, _, _w, cx| {
                                    this.toggle_device_bypass(track_id, device_id, cx);
                                },
                            )),
                        )
                        .child(FormatBadge::new(slot.format)),
                )
                .child(
                    Button::new(("dev-remove", device_id.0))
                        .ghost()
                        .xsmall()
                        .label("×")
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.remove_device(track_id, device_id, cx);
                        })),
                ),
        )
        // Body: Plugin Name + Vendor
        .child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if bypassed || status != DeviceStatus::Ready {
                            rgb(p.text_muted)
                        } else {
                            rgb(p.text_primary)
                        })
                        .child(name),
                )
                .when(!vendor.is_empty(), |el| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(9.5))
                            .text_color(rgb(p.text_muted))
                            .child(vendor),
                    )
                }),
        )
        // Footer: Open UI button, or why there is none
        .child(div().px(px(8.0)).pb(px(6.0)).map(|el| match status {
            DeviceStatus::Failed(reason) => el.child(
                div()
                    .id(("dev-failed", device_id.0))
                    .truncate()
                    .text_size(px(9.5))
                    .text_color(rgb(p.meter_red))
                    .child("Failed to load")
                    .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx)),
            ),
            status => {
                let is_loading = status == DeviceStatus::Loading;
                el.child(
                    Button::new(("dev-open-ui", device_id.0))
                        .secondary()
                        .xsmall()
                        .w_full()
                        .disabled(is_loading)
                        .label(if is_loading { "Loading…" } else { "Open UI" })
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.open_device_editor(track_id, device_id, cx);
                        })),
                )
            }
        }))
}
