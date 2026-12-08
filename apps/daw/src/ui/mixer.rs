//! Middle resizable Mixer Panel: horizontally scrollable vertical channel strips
//! for Audio & MIDI tracks on the left, plus right-anchored Return & Master strips.

use std::sync::Arc;

use daw_core::{MeterLevel, PluginDescriptor, PluginHost, Track, TrackId, TrackKind};
use daw_ui::{PeakMeter, TogglePill, format_db, track_rgb};
use gpui_kit::{
    component::menu::{ContextMenuExt as _, PopupMenuItem},
    prelude::FluentBuilder,
    *,
};

use crate::app::DawApp;
use crate::ui::widgets::{
    PALETTE, append_track_plugin_submenus, pan_h_slider, send_h_slider, volume_v_fader,
};

pub fn render_mixer_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let selected_id = app.project.selected_track;
    let plugins = &app.scanned_plugins;
    let return_labels: Vec<(TrackId, String)> = app
        .project
        .returns
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let letter = (b'A' + (i % 26) as u8) as char;
            (r.id, format!("{letter}"))
        })
        .collect();

    let mut track_strips = Vec::with_capacity(app.project.tracks.len());
    for (idx, track) in app.project.tracks.iter().enumerate() {
        let meter = app.meter_for(track.id);
        track_strips.push(render_channel_strip(
            track,
            Some(idx + 1),
            selected_id,
            meter,
            &return_labels,
            plugins,
            cx,
        ));
    }

    let mut return_strips = Vec::with_capacity(app.project.returns.len());
    for ret in &app.project.returns {
        let meter = app.meter_for(ret.id);
        return_strips.push(render_channel_strip(
            ret,
            None,
            selected_id,
            meter,
            &[],
            plugins,
            cx,
        ));
    }

    let master_meter = app.meter_for(app.project.master.id);
    let master_strip = render_channel_strip(
        &app.project.master,
        None,
        selected_id,
        master_meter,
        &[],
        plugins,
        cx,
    );

    div()
        .id("daw-mixer-panel")
        .size_full()
        .bg(rgb(p.bg_panel))
        .flex()
        .flex_row()
        .overflow_hidden()
        // Left scrollable user track channel strips
        .child(
            div()
                .id("mixer-tracks-scroll")
                .track_scroll(&app.mixer_hscroll)
                .flex_1()
                .h_full()
                .overflow_x_scroll()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(1.0))
                .bg(rgb(p.bg_dark))
                .children(track_strips),
        )
        // Right-anchored Returns + Master pinned section
        .child(
            div()
                .flex_none()
                .h_full()
                .border_l_2()
                .border_color(rgb(p.border_strong))
                .bg(rgb(p.bg_dark))
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(1.0))
                .children(return_strips)
                .child(master_strip),
        )
}

fn render_channel_strip<H: PluginHost + Send + Sync + 'static>(
    track: &Track,
    track_index: Option<usize>,
    selected_id: TrackId,
    meter: MeterLevel,
    return_labels: &[(TrackId, String)],
    plugins: &Arc<[PluginDescriptor]>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let track_id = track.id;
    let is_selected = track_id == selected_id;
    let is_master = track.kind == TrackKind::Master;
    let is_return = track.kind == TrackKind::Return;
    let strip_w = if is_master { 88.0 } else { 82.0 };
    let plugins_clone = Arc::clone(plugins);
    let app_weak = cx.entity().downgrade();

    div()
        .id(("mixer-strip", track_id.0))
        .flex_none()
        .w(px(strip_w))
        .h_full()
        .bg(if is_selected {
            rgb(p.bg_selected)
        } else {
            rgb(p.bg_surface)
        })
        .border_r_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_col()
        .justify_between()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _w, cx| {
                this.select_track(track_id, cx);
            }),
        )
        .context_menu(move |menu, window, cx| {
            let a1 = app_weak.clone();
            let a2 = app_weak.clone();
            let a3 = app_weak.clone();
            let a4 = app_weak.clone();
            let mut m = menu
                .item(PopupMenuItem::new("Add Audio Track").on_click(
                    move |_, _w, cx| {
                        let _ = a1.update(cx, |this, cx| this.add_track(TrackKind::Audio, cx));
                    },
                ))
                .item(PopupMenuItem::new("Add MIDI Track").on_click(
                    move |_, _w, cx| {
                        let _ = a2.update(cx, |this, cx| this.add_track(TrackKind::Midi, cx));
                    },
                ))
                .item(PopupMenuItem::new("Add Return Track").on_click(
                    move |_, _w, cx| {
                        let _ = a3.update(cx, |this, cx| this.add_track(TrackKind::Return, cx));
                    },
                ))
                .separator();

            m = append_track_plugin_submenus(
                m,
                track_id,
                &plugins_clone,
                app_weak.clone(),
                window,
                cx,
            );

            if !is_master {
                m = m.separator().item(
                    PopupMenuItem::new("Delete Track").on_click(move |_, _w, cx| {
                        let _ = a4.update(cx, |this, cx| this.delete_track(track_id, cx));
                    }),
                );
            }
            m
        })
        // Top colored header + track name
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .child(div().h(px(4.0)).w_full().bg(track_rgb(track.color)))
                .child(
                    div()
                        .h(px(22.0))
                        .px(px(4.0))
                        .bg(if is_selected {
                            rgb(p.bg_elevated)
                        } else {
                            rgb(p.bg_panel)
                        })
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text_primary))
                                .child(track.name.clone()),
                        ),
                ),
        )
        // Sends section (only for Audio/MIDI tracks when returns exist)
        .when(!is_master && !is_return && !return_labels.is_empty(), |el| {
            let mut send_els = Vec::new();
            for (ret_id, label) in return_labels.iter().take(4) {
                let amt = track
                    .sends
                    .iter()
                    .find(|s| s.return_id == *ret_id)
                    .map(|s| s.amount)
                    .unwrap_or(0.0);
                send_els.push(send_h_slider(
                    ("send", track_id.0 * 1000 + ret_id.0),
                    label,
                    track_id,
                    *ret_id,
                    amt,
                    cx,
                ));
            }
            el.child(
                div()
                    .flex_none()
                    .px(px(6.0))
                    .py(px(4.0))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(3.0))
                    .children(send_els),
            )
        })
        // Pan control (for non-Master tracks)
        .when(!is_master, |el| {
            el.child(
                div()
                    .flex_none()
                    .px(px(6.0))
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(pan_h_slider(("mixer-pan", track_id.0), track_id, track.pan, cx)),
            )
        })
        // Middle: Vertical Volume Fader + Stereo Peak Meter + dB readout
        .child(
            div()
                .flex_1()
                .px(px(6.0))
                .py(px(4.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(volume_v_fader(
                            ("mixer-fader", track_id.0),
                            track_id,
                            track.volume,
                            78.0,
                            cx,
                        ))
                        .child(PeakMeter::new(meter).height(78.0).channel_width(5.0)),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(rgb(p.text_muted))
                        .child(format!("{} dB", format_db(track.volume))),
                ),
        )
        // Bottom row: Track index / Mute + Solo buttons
        .child(
            div()
                .flex_none()
                .h(px(26.0))
                .px(px(6.0))
                .pb(px(4.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .when(!is_master, |el| {
                    let mute_label = track_index
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "M".to_string());
                    el.child(
                        TogglePill::new(("mixer-mute", track_id.0), mute_label, !track.muted)
                            .active_bg(p.mute_active)
                            .inactive_bg(p.mute_off)
                            .width(26.0)
                            .height(18.0)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                cx.stop_propagation();
                                this.toggle_mute(track_id, cx);
                            })),
                    )
                    .child(
                        TogglePill::new(("mixer-solo", track_id.0), "S", track.soloed)
                            .active_bg(p.solo_active)
                            .inactive_bg(p.mute_off)
                            .width(22.0)
                            .height(18.0)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                cx.stop_propagation();
                                this.toggle_solo(track_id, cx);
                            })),
                    )
                })
                .when(is_master, |el| {
                    el.child(
                        div()
                            .text_size(px(9.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text_muted))
                            .child("MASTER"),
                    )
                }),
        )
}
