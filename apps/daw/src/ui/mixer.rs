//! Middle resizable Mixer Panel: horizontally scrollable vertical channel strips
//! for Audio & MIDI tracks on the left, plus right-anchored Return & Master strips.

use daw_core::{MeterLevel, PluginDescriptor, Track, TrackId, TrackKind};
use gpui_kit::{
    component::menu::{ContextMenuExt as _, PopupMenuItem},
    prelude::FluentBuilder,
    *,
};

use crate::app::DawApp;
use crate::ui::widgets::*;

pub fn render_mixer_panel(app: &DawApp, cx: &mut Context<DawApp>) -> impl IntoElement {
    let selected_id = app.project.selected_track;
    let plugins = app.scanned_plugins.clone();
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

    let tracks = app.project.tracks.clone();
    let returns = app.project.returns.clone();
    let master = app.project.master.clone();

    let mut track_strips = Vec::with_capacity(tracks.len());
    for (idx, track) in tracks.into_iter().enumerate() {
        let meter = app.meter_for(track.id);
        track_strips.push(render_channel_strip(
            track,
            Some(idx + 1),
            selected_id,
            meter,
            &return_labels,
            &plugins,
            cx,
        ));
    }

    let mut return_strips = Vec::with_capacity(returns.len());
    for ret in returns {
        let meter = app.meter_for(ret.id);
        return_strips.push(render_channel_strip(
            ret,
            None,
            selected_id,
            meter,
            &[],
            &plugins,
            cx,
        ));
    }

    let master_meter = app.meter_for(master.id);
    let master_strip = render_channel_strip(
        master,
        None,
        selected_id,
        master_meter,
        &[],
        &plugins,
        cx,
    );

    div()
        .id("daw-mixer-panel")
        .size_full()
        .bg(rgb(BG_PANEL))
        .flex()
        .flex_row()
        .overflow_hidden()
        // Left scrollable user track channel strips
        .child(
            div()
                .id("mixer-tracks-scroll")
                .flex_1()
                .h_full()
                .overflow_x_scroll()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(1.0))
                .bg(rgb(BG_DARK))
                .children(track_strips),
        )
        // Right-anchored Returns + Master pinned section
        .child(
            div()
                .flex_none()
                .h_full()
                .border_l_2()
                .border_color(rgb(BORDER_STRONG))
                .bg(rgb(BG_DARK))
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(1.0))
                .children(return_strips)
                .child(master_strip),
        )
}

fn render_channel_strip(
    track: Track,
    track_index: Option<usize>,
    selected_id: TrackId,
    meter: MeterLevel,
    return_labels: &[(TrackId, String)],
    plugins: &[PluginDescriptor],
    cx: &mut Context<DawApp>,
) -> impl IntoElement + use<> {
    let track_id = track.id;
    let is_selected = track_id == selected_id;
    let is_master = track.kind == TrackKind::Master;
    let is_return = track.kind == TrackKind::Return;
    let strip_w = if is_master { 88.0 } else { 82.0 };
    let plugins_clone = plugins.to_vec();
    let app_weak = cx.entity().downgrade();

    div()
        .id(("mixer-strip", track_id.0))
        .flex_none()
        .w(px(strip_w))
        .h_full()
        .bg(if is_selected {
            rgb(BG_SELECTED)
        } else {
            rgb(BG_SURFACE)
        })
        .border_r_1()
        .border_color(rgb(BORDER))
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

            m = append_plugin_submenus(m, track_id, &plugins_clone, app_weak.clone(), window, cx);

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
                            rgb(BG_ELEVATED)
                        } else {
                            rgb(BG_PANEL)
                        })
                        .border_b_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(TEXT_PRIMARY))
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
                send_els.push(render_send_slider(
                    ("send", track_id.0 * 1000 + ret_id.0),
                    label.clone(),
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
                    .border_color(rgb(BORDER))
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
                    .child(render_pan_slider(
                        ("mixer-pan", track_id.0),
                        track_id,
                        track.pan,
                        cx,
                    )),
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
                        .child(render_v_fader(
                            ("mixer-fader", track_id.0),
                            track_id,
                            track.volume,
                            78.0,
                            cx,
                        ))
                        .child(render_stereo_meter(meter, 78.0)),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(rgb(TEXT_MUTED))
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
                    let is_active = !track.muted;
                    el.child(
                        div()
                            .id(("mixer-mute", track_id.0))
                            .w(px(26.0))
                            .h(px(18.0))
                            .rounded(px(2.0))
                            .bg(if is_active {
                                rgb(MUTE_ACTIVE)
                            } else {
                                rgb(MUTE_OFF)
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_active {
                                rgb(BG_DARK)
                            } else {
                                rgb(TEXT_MUTED)
                            })
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                cx.stop_propagation();
                                this.toggle_mute(track_id, cx);
                            }))
                            .child(mute_label),
                    )
                    .child(
                        div()
                            .id(("mixer-solo", track_id.0))
                            .w(px(22.0))
                            .h(px(18.0))
                            .rounded(px(2.0))
                            .bg(if track.soloed {
                                rgb(SOLO_ACTIVE)
                            } else {
                                rgb(MUTE_OFF)
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if track.soloed {
                                rgb(BG_DARK)
                            } else {
                                rgb(TEXT_MUTED)
                            })
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                cx.stop_propagation();
                                this.toggle_solo(track_id, cx);
                            }))
                            .child("S"),
                    )
                })
                .when(is_master, |el| {
                    el.child(
                        div()
                            .text_size(px(9.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT_MUTED))
                            .child("MASTER"),
                    )
                }),
        )
}
