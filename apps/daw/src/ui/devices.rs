//! Bottom resizable Devices Panel: shows the selected track's plugin chain
//! and right-click context menu to insert VST3 / CLAP / AU plugins.

use daw_core::{DeviceSlot, TrackId};
use gpui_kit::{
    component::menu::{ContextMenuExt as _, PopupMenuItem},
    prelude::FluentBuilder,
    *,
};

use crate::app::DawApp;
use crate::ui::widgets::*;

pub fn render_devices_panel(app: &DawApp, cx: &mut Context<DawApp>) -> impl IntoElement {
    let selected_id = app.project.selected_track;
    let selected_track = app.project.track(selected_id);
    let track_name = selected_track
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "Master".to_string());
    let track_color = selected_track
        .map(|t| t.color)
        .unwrap_or(daw_core::TrackColor::MASTER);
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
        device_cards.push(render_device_card(selected_id, slot, cx));
    }

    div()
        .id("daw-devices-panel")
        .size_full()
        .bg(rgb(BG_DARK))
        .flex()
        .flex_col()
        .overflow_hidden()
        .context_menu(move |menu, window, cx| {
            let app_rescan = app_weak.clone();
            let menu = menu
                .item(PopupMenuItem::new("Rescan Plugins").on_click(
                    move |_, _w, cx| {
                        let _ = app_rescan.update(cx, |this, cx| {
                            this.rescan_plugins(cx);
                        });
                    },
                ))
                .separator();
            append_plugin_submenus(menu, selected_id, &plugins, app_weak.clone(), window, cx)
        })
        // Header strip
        .child(
            div()
                .flex_none()
                .h(px(26.0))
                .px(px(10.0))
                .bg(rgb(BG_PANEL))
                .border_b_1()
                .border_color(rgb(BORDER))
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
                                .text_color(rgb(TEXT_PRIMARY))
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
                                .text_color(rgb(TEXT_MUTED))
                                .child("Right-click to insert VST3 / CLAP / AU plugin"),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(ACCENT))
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
                            .text_color(rgb(TEXT_MUTED))
                            .child("Drop or right-click here to insert a VST3, CLAP, or AU plugin"),
                    )
                })
                .children(device_cards),
        )
}

fn render_device_card(
    track_id: TrackId,
    slot: DeviceSlot,
    cx: &mut Context<DawApp>,
) -> impl IntoElement + use<> {
    let device_id = slot.id;
    let bypassed = slot.bypassed;
    let badge = slot.format.badge();
    let name = slot.name.clone();
    let vendor = slot.descriptor.vendor.clone();

    div()
        .id(("device-card", device_id.0))
        .flex_none()
        .w(px(188.0))
        .h(px(86.0))
        .rounded(px(4.0))
        .bg(if bypassed {
            rgb(BG_PANEL)
        } else {
            rgb(BG_SURFACE)
        })
        .border_1()
        .border_color(if bypassed {
            rgb(BORDER)
        } else {
            rgb(BORDER_STRONG)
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
                .bg(rgb(BG_ELEVATED))
                .border_b_1()
                .border_color(rgb(BORDER))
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
                        // On/Off bypass toggle
                        .child(
                            div()
                                .id(("dev-bypass", device_id.0))
                                .px(px(5.0))
                                .h(px(15.0))
                                .rounded(px(2.0))
                                .bg(if bypassed {
                                    rgb(MUTE_OFF)
                                } else {
                                    rgb(ACCENT)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(9.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if bypassed {
                                    rgb(TEXT_MUTED)
                                } else {
                                    rgb(BG_DARK)
                                })
                                .on_click(cx.listener(move |this, _, _w, cx| {
                                    this.toggle_device_bypass(track_id, device_id, cx);
                                }))
                                .child(if bypassed { "Off" } else { "On" }),
                        )
                        // Format badge
                        .child(
                            div()
                                .px(px(4.0))
                                .h(px(15.0))
                                .rounded(px(2.0))
                                .bg(rgb(BG_DARK))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(9.0))
                                .text_color(rgb(TEXT_MUTED))
                                .child(badge),
                        ),
                )
                // Remove button
                .child(
                    div()
                        .id(("dev-remove", device_id.0))
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(2.0))
                        .hover(|s| s.bg(rgb(0x6B2D2D)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(rgb(TEXT_MUTED))
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.remove_device(track_id, device_id, cx);
                        }))
                        .child("×"),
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
                        .text_color(if bypassed {
                            rgb(TEXT_MUTED)
                        } else {
                            rgb(TEXT_PRIMARY)
                        })
                        .child(name),
                )
                .when(!vendor.is_empty(), |el| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(9.5))
                            .text_color(rgb(TEXT_MUTED))
                            .child(vendor),
                    )
                }),
        )
        // Footer: Open UI button
        .child(
            div()
                .px(px(8.0))
                .pb(px(6.0))
                .child(
                    div()
                        .id(("dev-open-ui", device_id.0))
                        .w_full()
                        .h(px(20.0))
                        .rounded(px(3.0))
                        .bg(rgb(BG_DARK))
                        .hover(|s| s.bg(rgb(BG_ELEVATED)))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(10.0))
                        .text_color(rgb(TEXT_PRIMARY))
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.open_device_editor(track_id, device_id, cx);
                        }))
                        .child("Open UI"),
                ),
        )
}
