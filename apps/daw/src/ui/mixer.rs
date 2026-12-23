//! Middle resizable Mixer Panel: horizontally scrollable vertical channel strips
//! for Audio & MIDI tracks on the left, plus right-anchored Return, Master, and I-O toggle strips.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use daw_core::{
    AudioChannel, AudioInputSource, AudioOutputDest, DeviceSlot, MeterLevel, MidiChannelFilter,
    MidiInputSource, MidiOutputDest, MonitorMode, PluginDescriptor, PluginFormat, PluginHost,
    Track, TrackId, TrackKind, TrackTapPoint, return_track_letter,
};
use daw_host::{MeterSlot, MeterSlotKind, OverlayLayout, OverlayRect};
use daw_ui::{PeakMeter, TogglePill, WrenchIcon, format_db, track_rgb};
use gpui_kit::{
    component::{
        input::InputState,
        menu::{ContextMenuExt as _, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};

use crate::app::{
    BrowserItem, DawApp, DeviceStatus, DragState, RenameLocation, RoutingMenuKind, RoutingMenuState,
};
use crate::ui::widgets::{
    PALETTE, append_track_plugin_submenus, inline_rename_input, pan_h_slider, send_h_slider,
    volume_v_fader,
};

const MIXER_BOTTOM_ROW_PX: f32 = 4.0;
const MIXER_BOTTOM_ROW_GAP: f32 = 3.0;
const MIXER_MUTE_PILL_W: f32 = 24.0;
const MIXER_SOLO_PILL_W: f32 = 20.0;
const MIXER_ARM_PILL_W: f32 = 20.0;

pub fn render_mixer_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let selected_id = app.project.selected_track;
    let show_io = app.show_mixer_io;
    let show_devices = app.show_mixer_devices;
    let max_devices = if show_devices {
        app.max_track_devices()
    } else {
        0
    };
    let max_visible_device_rows = if show_io { 3 } else { 5 };
    let visible_device_rows = max_devices.min(max_visible_device_rows);
    let plugins = &app.scanned_plugins;
    let return_labels: Vec<(TrackId, String)> = app
        .project
        .returns
        .iter()
        .enumerate()
        .map(|(i, r)| (r.id, return_track_letter(i)))
        .collect();

    let renaming_mixer = app
        .renaming_track
        .as_ref()
        .filter(|r| r.location == RenameLocation::Mixer)
        .map(|r| (r.track_id, r.input.clone()));

    let overlay_active = app.overlay_active();
    let overlay_layout = Rc::clone(&app.overlay_layout);
    let step_w = app.mixer_strip_step_w();
    let total_tracks = app.project.tracks.len();
    let total_w = (total_tracks as f32) * step_w;
    let raw_view_w = app.mixer_viewport_w.get();
    let eff_view_w = if raw_view_w > 1.0 { raw_view_w } else { 1400.0 };
    let max_scroll_x = if raw_view_w > 1.0 {
        (total_w - raw_view_w).max(0.0)
    } else {
        total_w
    };
    let scroll_x = app.mixer_scroll_x.clamp(0.0, max_scroll_x);

    let first_idx = ((scroll_x / step_w).floor() as usize)
        .saturating_sub(1)
        .min(total_tracks);
    let vis_count = (eff_view_w / step_w).ceil() as usize + 3;
    let last_idx = (first_idx + vis_count).min(total_tracks);
    let left_spacer_w = (first_idx as f32) * step_w;
    let right_spacer_w = (total_tracks.saturating_sub(last_idx) as f32) * step_w;

    let mut track_strips = Vec::with_capacity(last_idx.saturating_sub(first_idx));
    for (idx, track) in app.project.tracks[first_idx..last_idx].iter().enumerate() {
        let abs_idx = first_idx + idx;
        let meter = app.meter_for(track.id);
        let rename_input = renaming_mixer
            .as_ref()
            .filter(|(id, _)| *id == track.id)
            .map(|(_, input)| input);
        track_strips.push(render_channel_strip(
            app,
            track,
            Some((abs_idx + 1).to_string()),
            selected_id,
            show_io,
            visible_device_rows,
            meter,
            &return_labels,
            rename_input,
            plugins,
            overlay_active,
            &overlay_layout,
            cx,
        ));
    }

    let mut return_strips = Vec::with_capacity(app.project.returns.len());
    for (ret_idx, ret) in app.project.returns.iter().enumerate() {
        let meter = app.meter_for(ret.id);
        let rename_input = renaming_mixer
            .as_ref()
            .filter(|(id, _)| *id == ret.id)
            .map(|(_, input)| input);
        return_strips.push(render_channel_strip(
            app,
            ret,
            Some(return_track_letter(ret_idx)),
            selected_id,
            show_io,
            visible_device_rows,
            meter,
            &[],
            rename_input,
            plugins,
            overlay_active,
            &overlay_layout,
            cx,
        ));
    }

    let master_meter = app.meter_for(app.project.master.id);
    let master_strip = render_channel_strip(
        app,
        &app.project.master,
        None,
        selected_id,
        show_io,
        visible_device_rows,
        master_meter,
        &[],
        None,
        plugins,
        overlay_active,
        &overlay_layout,
        cx,
    );

    let viewport_w_cell = Rc::clone(&app.mixer_viewport_w);
    let layout_reset_prepaint = Rc::clone(&overlay_layout);
    let layout_reset_paint = Rc::clone(&overlay_layout);
    let layout_scroll_clip = Rc::clone(&overlay_layout);
    let layout_pinned_clip = Rc::clone(&overlay_layout);

    let show_hscroll = raw_view_w > 1.0 && total_w > raw_view_w + 0.5;
    let hscroll_geom = if show_hscroll {
        let rail_w = raw_view_w.max(32.0);
        let thumb_w = ((raw_view_w / total_w) * rail_w).clamp(24.0, rail_w);
        let travel = (rail_w - thumb_w).max(0.0);
        let thumb_x = if max_scroll_x > 0.0 {
            (scroll_x / max_scroll_x) * travel
        } else {
            0.0
        };
        Some((rail_w, thumb_w, thumb_x, travel))
    } else {
        None
    };

    div()
        .id("daw-mixer-panel")
        .size_full()
        .bg(rgb(p.bg_panel))
        .flex()
        .flex_row()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _ev: &MouseDownEvent, _w, cx| {
                this.clear_time_selection(cx);
            }),
        )
        // Clear meter slot list before child strips register their PeakMeter bounds.
        .child(
            canvas(
                move |_, _, _| {
                    layout_reset_prepaint.borrow_mut().meter_slots.clear();
                },
                move |_, _, _, _| {
                    layout_reset_paint.borrow_mut().meter_slots.clear();
                },
            )
            .size(px(0.0)),
        )
        // Left horizontally virtualized user track channel strips
        .child(
            div()
                .id("mixer-tracks-scroll")
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(rgb(p.bg_dark))
                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
                    this.handle_mixer_scroll(ev, cx);
                }))
                .child(
                    canvas(
                        move |bounds, _w, _cx| {
                            viewport_w_cell.set(f32::from(bounds.size.width));
                            layout_scroll_clip.borrow_mut().mixer_scroll_clip = OverlayRect {
                                x: f32::from(bounds.origin.x),
                                y: f32::from(bounds.origin.y),
                                w: f32::from(bounds.size.width),
                                h: f32::from(bounds.size.height),
                            };
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    div()
                        .h_full()
                        .ml(px(-scroll_x))
                        .flex()
                        .flex_row()
                        .items_stretch()
                        .when(left_spacer_w > 0.0, |el| {
                            el.child(div().flex_none().w(px(left_spacer_w)).h_full())
                        })
                        .children(track_strips)
                        .when(right_spacer_w > 0.0, |el| {
                            el.child(div().flex_none().w(px(right_spacer_w)).h_full())
                        }),
                )
                .when_some(hscroll_geom, |el, (rail_w, thumb_w, thumb_x, travel)| {
                    el.child(
                        div()
                            .id("mixer-hscroll-rail")
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(7.0))
                            .bg(rgba(0x0D0F12AA))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                    cx.stop_propagation();
                                    let thumb_rel = (f32::from(ev.position.x)
                                        - thumb_x.clamp(0.0, rail_w))
                                    .abs();
                                    let _ = thumb_rel;
                                    this.drag_state = Some(DragState::ScrollMixerX {
                                        start_x: ev.position.x,
                                        start_scroll_x: this.mixer_scroll_x,
                                        travel_px: travel.max(1.0),
                                        max_scroll_x,
                                    });
                                    this.notify_mixer(cx);
                                }),
                            )
                            .child(
                                div()
                                    .id("mixer-hscroll-thumb")
                                    .absolute()
                                    .top(px(1.0))
                                    .bottom(px(1.0))
                                    .left(px(thumb_x))
                                    .w(px(thumb_w))
                                    .rounded(px(3.0))
                                    .bg(rgba(0x8B949E88))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                            cx.stop_propagation();
                                            this.drag_state = Some(DragState::ScrollMixerX {
                                                start_x: ev.position.x,
                                                start_scroll_x: this.mixer_scroll_x,
                                                travel_px: travel.max(1.0),
                                                max_scroll_x,
                                            });
                                        }),
                                    ),
                            ),
                    )
                }),
        )
        // Right-anchored Returns + Master + I-O toggle pinned section
        .child(
            div()
                .relative()
                .flex_none()
                .h_full()
                .border_l_2()
                .border_color(rgb(p.border_strong))
                .bg(rgb(p.bg_dark))
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(1.0))
                .child(
                    canvas(
                        move |bounds, _w, _cx| {
                            layout_pinned_clip.borrow_mut().mixer_pinned_clip = OverlayRect {
                                x: f32::from(bounds.origin.x),
                                y: f32::from(bounds.origin.y),
                                w: f32::from(bounds.size.width),
                                h: f32::from(bounds.size.height),
                            };
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .children(return_strips)
                .child(master_strip)
                // Ableton-style slim right rail with I-O section toggle
                .child(
                    div()
                        .flex_none()
                        .w(px(26.0))
                        .h_full()
                        .bg(rgb(p.bg_panel))
                        .border_l_1()
                        .border_color(rgb(p.border))
                        .py(px(6.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            TogglePill::new("mixer-toggle-io", "I-O", show_io)
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .width(20.0)
                                .height(20.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.toggle_mixer_io(cx);
                                })),
                        )
                        .child(
                            TogglePill::new("mixer-toggle-devices", "D", show_devices)
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .width(20.0)
                                .height(20.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.toggle_mixer_devices(cx);
                                })),
                        ),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_channel_strip<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    track: &Track,
    activator_label: Option<String>,
    selected_id: TrackId,
    show_io: bool,
    visible_device_rows: usize,
    meter: MeterLevel,
    return_labels: &[(TrackId, String)],
    rename_input: Option<&Entity<InputState>>,
    plugins: &Arc<[PluginDescriptor]>,
    overlay_active: bool,
    overlay_layout: &Rc<RefCell<OverlayLayout>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let track_id = track.id;
    let is_selected = track_id == selected_id;
    let is_master = track.kind == TrackKind::Master;
    let is_return = track.kind == TrackKind::Return;
    let slot_kind = match track.kind {
        TrackKind::Master => MeterSlotKind::Master,
        TrackKind::Return => MeterSlotKind::Return,
        _ => MeterSlotKind::Track,
    };
    let clipped_to_scroll = !is_master && !is_return;
    let meter_layout_rc = Rc::clone(overlay_layout);
    let strip_w = app.mixer_strip_w(is_master);
    let plugins_clone = Arc::clone(plugins);
    let app_weak = cx.entity().downgrade();

    div()
        .id(("mixer-strip", track_id.0))
        .flex_none()
        .w(px(strip_w))
        .when(clipped_to_scroll, |el| el.mr(px(1.0)))
        .h_full()
        .relative()
        .bg(if is_selected {
            rgb(p.bg_selected_soft)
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
                this.clear_time_selection(cx);
                this.select_track_in(track_id, RenameLocation::Mixer, cx);
            }),
        )
        .drag_over::<BrowserItem>(move |style, _, _, _| {
            style.border_2().border_color(rgb(p.accent))
        })
        .on_drop(cx.listener(move |this, item: &BrowserItem, _w, cx| {
            let beat = this.effective_insert_marker_beat();
            this.add_browser_item(item, Some(track_id), beat, cx);
        }))
        .context_menu(move |menu, window, cx| {
            let a_rename = app_weak.clone();
            let a1 = app_weak.clone();
            let a2 = app_weak.clone();
            let a3 = app_weak.clone();
            let a4 = app_weak.clone();
            let mut m = menu;
            if !is_master {
                let rename_label = if is_return {
                    "Rename Return Track"
                } else {
                    "Rename Track"
                };
                let dup_label = if is_return {
                    "Duplicate Return Track"
                } else {
                    "Duplicate Track"
                };
                let a_dup = app_weak.clone();
                m = m
                    .item(PopupMenuItem::new(rename_label).on_click(move |_, _w, cx| {
                        let _ = a_rename.update(cx, |this, cx| {
                            this.request_rename_track(track_id, RenameLocation::Mixer, cx);
                        });
                    }))
                    .item(PopupMenuItem::new(dup_label).on_click(move |_, _w, cx| {
                        let _ = a_dup.update(cx, |this, cx| {
                            this.duplicate_track(track_id, cx);
                        });
                    }))
                    .separator();
            }
            m = m
                .item(
                    PopupMenuItem::new("Add Audio Track").on_click(move |_, _w, cx| {
                        let _ = a1.update(cx, |this, cx| this.add_track(TrackKind::Audio, cx));
                    }),
                )
                .item(
                    PopupMenuItem::new("Add MIDI Track").on_click(move |_, _w, cx| {
                        let _ = a2.update(cx, |this, cx| this.add_track(TrackKind::Midi, cx));
                    }),
                )
                .item(
                    PopupMenuItem::new("Add Return Track").on_click(move |_, _w, cx| {
                        let _ = a3.update(cx, |this, cx| this.add_track(TrackKind::Return, cx));
                    }),
                )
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
                let delete_label = if is_return {
                    "Delete Return Track"
                } else {
                    "Delete Track"
                };
                m = m
                    .separator()
                    .item(
                        PopupMenuItem::new(delete_label).on_click(move |_, _w, cx| {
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
                        .id(("mixer-track-name", track_id.0))
                        .h(px(20.0))
                        .px(px(4.0))
                        .bg(if is_selected {
                            rgb(p.bg_selected_strong)
                        } else {
                            rgb(p.bg_panel)
                        })
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!is_master && rename_input.is_none(), |el| {
                            el.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                    if ev.click_count >= 2 {
                                        cx.stop_propagation();
                                        this.begin_rename_track(
                                            track_id,
                                            RenameLocation::Mixer,
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            )
                        })
                        .child(if let Some(input) = rename_input {
                            inline_rename_input(
                                ("mixer-rename-input", track_id.0),
                                input,
                                17.0,
                                10.0,
                                12.0,
                                true,
                                cx,
                            )
                            .into_any_element()
                        } else {
                            div()
                                .truncate()
                                .text_size(px(10.0))
                                .line_height(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text_primary))
                                .child(track.name.clone())
                                .into_any_element()
                        }),
                ),
        )
        // Device slots section (aligned across all tracks when any track has devices)
        .when(visible_device_rows > 0, |el| {
            el.child(render_devices_section(app, track, visible_device_rows, cx))
        })
        // Routing & I/O section (Audio From / MIDI From, Monitor, Audio To / MIDI To)
        .when(show_io, |el| el.child(render_io_section(app, track, cx)))
        // Sends section (only for Audio/MIDI tracks when returns exist)
        .when(
            !is_master && !is_return && !return_labels.is_empty(),
            |el| {
                let mut send_els = Vec::with_capacity(return_labels.len());
                for (ret_id, label) in return_labels {
                    let amt = track
                        .sends
                        .iter()
                        .find(|s| s.return_id == *ret_id)
                        .map(|s| s.amount)
                        .unwrap_or(0.0);
                    send_els.push(send_h_slider(
                        ("send", (track_id.0 << 32) ^ ret_id.0),
                        label,
                        track_id,
                        *ret_id,
                        amt,
                        cx,
                    ));
                }
                let max_sends_h = if show_io { 72.0 } else { 124.0 };
                let sends_overflow = (return_labels.len() as f32 * 16.0 + 6.0) > max_sends_h;
                el.child(
                    div()
                        .id(("mixer-sends-scroll", track_id.0))
                        .flex_none()
                        .w_full()
                        .when(sends_overflow, |s| {
                            s.max_h(px(max_sends_h))
                                .overflow_y_scroll()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                        })
                        .px(px(4.0))
                        .py(px(3.0))
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .children(send_els),
                )
            },
        )
        // Pan control (for non-Master tracks)
        .when(!is_master, |el| {
            el.child(
                div()
                    .flex_none()
                    .w_full()
                    .px(px(4.0))
                    .py(px(3.0))
                    .flex()
                    .items_center()
                    .child(pan_h_slider(
                        ("mixer-pan", track_id.0),
                        track_id,
                        track.pan,
                        cx,
                    )),
            )
        })
        // Middle: Vertical Volume Fader + Stereo Peak Meter (takes all available height) + dB readout
        .child(
            div()
                .flex_1()
                .min_h(px(48.0))
                .w_full()
                .px(px(4.0))
                .py(px(4.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .min_h(px(28.0))
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_stretch()
                        .justify_center()
                        .gap(px(6.0))
                        .child(volume_v_fader(
                            ("mixer-fader", track_id.0),
                            track_id,
                            track.volume,
                            cx,
                        ))
                        .child(
                            PeakMeter::new(meter)
                                .fill_height()
                                .channel_width(5.0)
                                .overlay_active(overlay_active)
                                .on_bounds(Rc::new(move |bounds| {
                                    let rect = OverlayRect {
                                        x: f32::from(bounds.origin.x),
                                        y: f32::from(bounds.origin.y),
                                        w: f32::from(bounds.size.width),
                                        h: f32::from(bounds.size.height),
                                    };
                                    let mut guard = meter_layout_rc.borrow_mut();
                                    if let Some(existing) = guard
                                        .meter_slots
                                        .iter_mut()
                                        .find(|s| s.id == track_id && s.kind == slot_kind)
                                    {
                                        existing.bounds = rect;
                                        existing.clipped_to_scroll = clipped_to_scroll;
                                    } else {
                                        guard.meter_slots.push(MeterSlot {
                                            id: track_id,
                                            kind: slot_kind,
                                            bounds: rect,
                                            clipped_to_scroll,
                                        });
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(9.0))
                        .text_color(rgb(p.text_muted))
                        .child(format!("{} dB", format_db(track.volume))),
                ),
        )
        // Bottom row: Track index / Mute + Solo + Record Arm buttons
        .child(
            div()
                .flex_none()
                .h(px(24.0))
                .px(px(MIXER_BOTTOM_ROW_PX))
                .pb(px(3.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(MIXER_BOTTOM_ROW_GAP))
                .when(!is_master, |el| {
                    let mute_label = activator_label.unwrap_or_else(|| "M".to_string());
                    el.child(
                        TogglePill::new(("mixer-mute", track_id.0), mute_label, !track.muted)
                            .active_bg(p.mute_active)
                            .inactive_bg(p.mute_off)
                            .width(MIXER_MUTE_PILL_W)
                            .height(17.0)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                cx.stop_propagation();
                                this.toggle_mute(track_id, cx);
                            })),
                    )
                    .child(
                        TogglePill::new(("mixer-solo", track_id.0), "S", track.soloed)
                            .active_bg(p.solo_active)
                            .inactive_bg(p.mute_off)
                            .width(MIXER_SOLO_PILL_W)
                            .height(17.0)
                            .on_click(cx.listener(move |this, ev: &ClickEvent, _w, cx| {
                                cx.stop_propagation();
                                this.toggle_solo(track_id, ev.modifiers().shift, cx);
                            })),
                    )
                    .when(!is_return, |el| {
                        el.child(
                            TogglePill::new(("mixer-arm", track_id.0), "●", track.armed)
                                .active_bg(p.meter_red)
                                .inactive_bg(p.mute_off)
                                .width(MIXER_ARM_PILL_W)
                                .height(17.0)
                                .on_click(cx.listener(move |this, ev: &ClickEvent, _w, cx| {
                                    cx.stop_propagation();
                                    this.toggle_armed(track_id, ev.modifiers().shift, cx);
                                })),
                        )
                    })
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
        // Selection outline as a non-layout overlay (painted last, over the
        // strip's sections) so selecting a strip never shifts its layout.
        .when(is_selected, |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .border_1()
                    .border_color(rgb(p.selected_outline)),
            )
        })
}

const MIXER_DEVICE_ROW_H: f32 = 18.0;
const MIXER_DEVICE_ROW_GAP: f32 = 2.0;
const MIXER_DEVICE_SECTION_PAD_Y: f32 = 6.0;

/// Compact vertical list of Device slots on a Mixer strip with direct on/off
/// bypass and Plugin Editor buttons (usable without selecting the track).
fn render_devices_section<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    track: &Track,
    visible_rows: usize,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let track_id = track.id;
    let section_h = (visible_rows as f32) * MIXER_DEVICE_ROW_H
        + (visible_rows.saturating_sub(1) as f32) * MIXER_DEVICE_ROW_GAP
        + MIXER_DEVICE_SECTION_PAD_Y;
    let overflows = track.devices.len() > visible_rows;

    let mut rows = Vec::with_capacity(track.devices.len());
    for slot in &track.devices {
        let status = app.device_status(slot.id);
        rows.push(render_mixer_device_slot(track_id, slot, status, cx));
    }

    div()
        .id(("mixer-devices-scroll", track_id.0))
        .flex_none()
        .w_full()
        .h(px(section_h))
        .bg(rgb(p.bg_dark))
        .border_b_1()
        .border_color(rgb(p.border))
        .px(px(3.0))
        .py(px(3.0))
        .flex()
        .flex_col()
        .gap(px(MIXER_DEVICE_ROW_GAP))
        .when(overflows, |el| {
            el.overflow_y_scroll()
                .on_scroll(|_, _, cx| cx.stop_propagation())
        })
        .when(!overflows, |el| el.overflow_hidden())
        .children(rows)
}

fn render_mixer_device_slot<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    slot: &DeviceSlot,
    status: DeviceStatus,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let device_id = slot.id;
    let bypassed = slot.bypassed;
    let is_ready = status == DeviceStatus::Ready;
    let has_editor = slot.format != PluginFormat::Native && is_ready;
    let name = slot.name.clone();
    let app_weak = cx.entity().downgrade();

    div()
        .id(("mixer-device-slot", device_id.0))
        .flex_none()
        .w_full()
        .h(px(MIXER_DEVICE_ROW_H))
        .px(px(2.0))
        .rounded(px(3.0))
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
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .context_menu(move |menu, _window, _cx| {
            let a_editor = app_weak.clone();
            let a_bypass = app_weak.clone();
            let a_remove = app_weak.clone();
            let mut m = menu;
            if has_editor {
                m = m.item(
                    PopupMenuItem::new("Open Plugin Editor").on_click(move |_, _w, cx| {
                        let _ = a_editor.update(cx, |this, cx| {
                            this.open_device_editor(track_id, device_id, cx);
                        });
                    }),
                );
            }
            let bypass_label = if bypassed {
                "Enable Device"
            } else {
                "Bypass Device"
            };
            m.item(PopupMenuItem::new(bypass_label).on_click(move |_, _w, cx| {
                let _ = a_bypass.update(cx, |this, cx| {
                    this.toggle_device_bypass(track_id, device_id, cx);
                });
            }))
            .separator()
            .item(PopupMenuItem::new("Remove Device").on_click(move |_, _w, cx| {
                let _ = a_remove.update(cx, |this, cx| {
                    this.remove_device(track_id, device_id, cx);
                });
            }))
        })
        // On/off circular indicator button (toggles bypass without selecting the track)
        .child(
            div()
                .id(("mixer-dev-bypass", device_id.0))
                .flex_none()
                .w(px(13.0))
                .h(px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _w, cx| {
                        cx.stop_propagation();
                        this.toggle_device_bypass(track_id, device_id, cx);
                    }),
                )
                .child(
                    div()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded_full()
                        .bg(rgb(match status {
                            DeviceStatus::Failed(_) => p.meter_red,
                            DeviceStatus::Ready if !bypassed => p.accent,
                            _ => p.mute_off,
                        })),
                ),
        )
        // Truncated device name
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(9.5))
                .line_height(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if bypassed || !is_ready {
                    p.text_muted
                } else {
                    p.text_primary
                }))
                .child(name),
        )
        // Plugin Editor wrench button (opens editor without selecting the track)
        .when(has_editor, |el| {
            el.child(
                div()
                    .id(("mixer-dev-editor", device_id.0))
                    .flex_none()
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded(px(3.0))
                    .bg(rgb(p.bg_dark))
                    .border_1()
                    .border_color(rgb(p.border))
                    .hover(|s| s.bg(rgb(p.bg_elevated)).border_color(rgb(p.border_strong)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _w, cx| {
                            cx.stop_propagation();
                            this.open_device_editor(track_id, device_id, cx);
                        }),
                    )
                    .child(WrenchIcon::new(
                        9.5,
                        if bypassed {
                            p.text_muted
                        } else {
                            p.text_primary
                        },
                    )),
            )
        })
}

/// Compact Ableton-inspired I/O routing block inside a mixer channel strip.
fn render_io_section<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    track: &Track,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let track_id = track.id;
    let routing = &track.routing;
    let has_input = routing.has_input(track.kind);

    let container = div()
        .flex_none()
        .w_full()
        .px(px(4.0))
        .py(px(3.0))
        .bg(rgb(p.bg_panel))
        .border_b_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_col()
        .gap(px(2.0));

    match track.kind {
        TrackKind::Audio => {
            let in_type_label = audio_in_source_label(app, &routing.audio_in);
            let is_hw_in = matches!(
                routing.audio_in,
                AudioInputSource::ExtIn | AudioInputSource::Device(_)
            );
            let is_track_in = matches!(routing.audio_in, AudioInputSource::Track(_));
            let in_ch_enabled = is_hw_in || is_track_in;
            let in_ch_label = if is_hw_in {
                format!(
                    "{} {}",
                    if routing.audio_in_channel.is_stereo() {
                        "‖"
                    } else {
                        "|"
                    },
                    routing.audio_in_channel.label()
                )
            } else if is_track_in {
                routing.audio_in_tap.label().to_string()
            } else {
                String::new()
            };

            let out_type_label = audio_out_dest_label(app, &routing.audio_out);
            let out_ch_enabled = routing.audio_out == AudioOutputDest::ExtOut;
            let out_ch_label = if out_ch_enabled {
                routing.audio_out_channel.label()
            } else {
                String::new()
            };

            container
                .child(io_label("Audio From"))
                .child(io_chooser(
                    ("io-ain-type", track_id.0),
                    in_type_label,
                    true,
                    track_id,
                    RoutingMenuKind::AudioInType,
                    cx,
                ))
                .child(io_chooser(
                    ("io-ain-ch", track_id.0),
                    in_ch_label,
                    in_ch_enabled,
                    track_id,
                    RoutingMenuKind::AudioInChannel,
                    cx,
                ))
                .child(render_monitor_row(track_id, routing.monitor, has_input, cx))
                .child(io_label("Audio To"))
                .child(io_chooser(
                    ("io-aout-type", track_id.0),
                    out_type_label,
                    true,
                    track_id,
                    RoutingMenuKind::AudioOutType,
                    cx,
                ))
                .child(io_chooser(
                    ("io-aout-ch", track_id.0),
                    out_ch_label,
                    out_ch_enabled,
                    track_id,
                    RoutingMenuKind::AudioOutChannel,
                    cx,
                ))
        }
        TrackKind::Midi => {
            let in_type_label = midi_in_source_label(app, &routing.midi_in);
            let in_ch_enabled = has_input;
            let in_ch_label = if in_ch_enabled {
                routing.midi_in_channel.label()
            } else {
                String::new()
            };

            // Matches Ableton Live: MIDI tracks with an instrument/device route Audio To;
            // MIDI tracks without devices route MIDI To.
            let routes_audio = !track.devices.is_empty();
            let (
                out_heading,
                out_type_label,
                out_type_kind,
                out_ch_label,
                out_ch_enabled,
                out_ch_kind,
            ) = if routes_audio {
                let ch_en = routing.audio_out == AudioOutputDest::ExtOut;
                (
                    "Audio To",
                    audio_out_dest_label(app, &routing.audio_out),
                    RoutingMenuKind::AudioOutType,
                    if ch_en {
                        routing.audio_out_channel.label()
                    } else {
                        String::new()
                    },
                    ch_en,
                    RoutingMenuKind::AudioOutChannel,
                )
            } else {
                let ch_en = routing.midi_out != MidiOutputDest::NoOutput;
                (
                    "MIDI To",
                    midi_out_dest_label(app, &routing.midi_out),
                    RoutingMenuKind::MidiOutType,
                    if ch_en {
                        format!("Ch. {}", routing.midi_out_channel.clamp(1, 16))
                    } else {
                        String::new()
                    },
                    ch_en,
                    RoutingMenuKind::MidiOutChannel,
                )
            };

            container
                .child(io_label("MIDI From"))
                .child(io_chooser(
                    ("io-min-type", track_id.0),
                    in_type_label,
                    true,
                    track_id,
                    RoutingMenuKind::MidiInType,
                    cx,
                ))
                .child(io_chooser(
                    ("io-min-ch", track_id.0),
                    in_ch_label,
                    in_ch_enabled,
                    track_id,
                    RoutingMenuKind::MidiInChannel,
                    cx,
                ))
                .child(render_monitor_row(track_id, routing.monitor, has_input, cx))
                .child(io_label(out_heading))
                .child(io_chooser(
                    ("io-mout-type", track_id.0),
                    out_type_label,
                    true,
                    track_id,
                    out_type_kind,
                    cx,
                ))
                .child(io_chooser(
                    ("io-mout-ch", track_id.0),
                    out_ch_label,
                    out_ch_enabled,
                    track_id,
                    out_ch_kind,
                    cx,
                ))
        }
        TrackKind::Return => {
            let out_type_label = audio_out_dest_label(app, &routing.audio_out);
            let out_ch_enabled = routing.audio_out == AudioOutputDest::ExtOut;
            let out_ch_label = if out_ch_enabled {
                routing.audio_out_channel.label()
            } else {
                String::new()
            };

            container
                // Spacer matching From + Monitor height so Audio To aligns across strips
                .child(div().h(px(74.0)))
                .child(io_label("Audio To"))
                .child(io_chooser(
                    ("io-ret-out-type", track_id.0),
                    out_type_label,
                    true,
                    track_id,
                    RoutingMenuKind::AudioOutType,
                    cx,
                ))
                .child(io_chooser(
                    ("io-ret-out-ch", track_id.0),
                    out_ch_label,
                    out_ch_enabled,
                    track_id,
                    RoutingMenuKind::AudioOutChannel,
                    cx,
                ))
        }
        TrackKind::Master => {
            let out_ch_label = routing.audio_out_channel.label();
            container
                .child(div().h(px(74.0)))
                .child(io_label("Master Out"))
                .child(io_chooser(
                    ("io-master-out-ch", track_id.0),
                    out_ch_label,
                    true,
                    track_id,
                    RoutingMenuKind::AudioOutChannel,
                    cx,
                ))
                .child(div().h(px(16.0)))
        }
    }
}

fn io_label(text: &'static str) -> impl IntoElement {
    div()
        .h(px(11.0))
        .text_size(px(8.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(PALETTE.text_muted))
        .child(text)
}

fn io_chooser<H: PluginHost + Send + Sync + 'static>(
    id: (&'static str, u64),
    label: String,
    enabled: bool,
    track_id: TrackId,
    kind: RoutingMenuKind,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    if !enabled {
        return div()
            .id(id)
            .w_full()
            .h(px(16.0))
            .px(px(4.0))
            .rounded(px(2.0))
            .bg(rgb(p.bg_dark))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .items_center()
            .child(
                div()
                    .truncate()
                    .text_size(px(8.5))
                    .text_color(rgb(p.text_muted))
                    .child(label),
            );
    }

    div()
        .id(id)
        .w_full()
        .h(px(16.0))
        .px(px(4.0))
        .rounded(px(2.0))
        .bg(rgb(p.bg_elevated))
        .hover(|s| s.bg(rgb(p.bg_selected)))
        .border_1()
        .border_color(rgb(p.border_strong))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(2.0))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.clear_time_selection(cx);
                this.select_track_in(track_id, RenameLocation::Mixer, cx);
                this.open_routing_dropdown(track_id, kind, ev.position, cx);
            }),
        )
        .child(
            div()
                .flex_1()
                .truncate()
                .text_size(px(9.0))
                .text_color(rgb(p.text_primary))
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(8.0))
                .text_color(rgb(p.text_muted))
                .child("▾"),
        )
}

fn render_monitor_row<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    current: MonitorMode,
    visible: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    if !visible {
        // Reserve identical height so "Audio To" stays horizontally aligned across strips
        // (matching the 4th track in Ableton Live's I/O view).
        return div().h(px(28.0)).w_full();
    }
    let p = PALETTE;
    let modes = [
        ("In", MonitorMode::In, 0u64),
        ("Auto", MonitorMode::Auto, 1u64),
        ("Off", MonitorMode::Off, 2u64),
    ];

    div()
        .h(px(28.0))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(io_label("Monitor"))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(2.0))
                .children(modes.into_iter().map(move |(label, mode, idx)| {
                    let active = current == mode;
                    div()
                        .id(("io-mon", track_id.0 * 10 + idx))
                        .flex_1()
                        .h(px(15.0))
                        .rounded(px(2.0))
                        .bg(if active {
                            rgb(p.accent)
                        } else {
                            rgb(p.bg_surface)
                        })
                        .hover(|s| if active { s } else { s.bg(rgb(p.bg_elevated)) })
                        .border_1()
                        .border_color(if active { rgb(p.accent) } else { rgb(p.border) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(8.5))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            rgb(p.bg_dark)
                        } else {
                            rgb(p.text_primary)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _w, cx| {
                                cx.stop_propagation();
                                this.set_monitor_mode(track_id, mode, cx);
                            }),
                        )
                        .child(label)
                })),
        )
}

fn audio_in_source_label<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    src: &AudioInputSource,
) -> String {
    match src {
        AudioInputSource::NoInput => "No Input".to_string(),
        AudioInputSource::ExtIn => "Ext. In".to_string(),
        AudioInputSource::Device(name) => name.clone(),
        AudioInputSource::Track(id) => app
            .project
            .track(*id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "No Input".to_string()),
    }
}

fn audio_out_dest_label<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    dest: &AudioOutputDest,
) -> String {
    match dest {
        AudioOutputDest::Master => "Master".to_string(),
        AudioOutputDest::SendsOnly => "Sends Only".to_string(),
        AudioOutputDest::ExtOut => "Ext. Out".to_string(),
        AudioOutputDest::Track(id) => app
            .project
            .track(*id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "Master".to_string()),
    }
}

fn midi_in_source_label<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    src: &MidiInputSource,
) -> String {
    match src {
        MidiInputSource::NoInput => "No Input".to_string(),
        MidiInputSource::AllIns => "All Ins".to_string(),
        MidiInputSource::Device(name) => name.clone(),
        MidiInputSource::Track(id) => app
            .project
            .track(*id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "No Input".to_string()),
    }
}

fn midi_out_dest_label<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    dest: &MidiOutputDest,
) -> String {
    match dest {
        MidiOutputDest::NoOutput => "No Output".to_string(),
        MidiOutputDest::Device(name) => name.clone(),
        MidiOutputDest::Track(id) => app
            .project
            .track(*id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "No Output".to_string()),
    }
}

/// Root-level anchored dropdown menu overlay for any mixer routing chooser.
pub fn render_routing_dropdown_overlay<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    menu: RoutingMenuState,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let Some(track) = app.project.track(menu.track_id) else {
        return div().id("routing-menu-empty").into_any_element();
    };
    let track_id = menu.track_id;
    let routing = track.routing.clone();
    let is_return = track.kind == TrackKind::Return;

    let mut items: Vec<AnyElement> = Vec::new();
    let mut item_idx = 0usize;

    let mut push_item =
        |items: &mut Vec<AnyElement>,
         label: String,
         selected: bool,
         on_pick: Box<dyn Fn(&mut DawApp<H>, &mut Context<DawApp<H>>) + 'static>| {
            let idx = item_idx;
            item_idx += 1;
            items.push(
                div()
                    .id(("routing-menu-item", idx))
                    .w_full()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(3.0))
                    .bg(if selected {
                        rgb(p.bg_selected)
                    } else {
                        rgb(p.bg_elevated)
                    })
                    .hover(|s| s.bg(rgb(p.bg_selected)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _w, cx| {
                            cx.stop_propagation();
                            on_pick(this, cx);
                        }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(if selected {
                                rgb(p.accent)
                            } else {
                                rgb(p.text_primary)
                            })
                            .child(label),
                    )
                    .when(selected, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .text_size(px(10.0))
                                .text_color(rgb(p.accent))
                                .child("✓"),
                        )
                    })
                    .into_any_element(),
            );
        };

    let push_sep = |items: &mut Vec<AnyElement>| {
        items.push(
            div()
                .w_full()
                .h(px(1.0))
                .my(px(2.0))
                .bg(rgb(p.border))
                .into_any_element(),
        );
    };

    match menu.kind {
        RoutingMenuKind::AudioInType => {
            let ext_in_label = match app.engine.as_ref().and_then(|e| e.input_device_name()) {
                Some(dev) => format!("Ext. In ({dev})"),
                None => "Ext. In".to_string(),
            };
            push_item(
                &mut items,
                ext_in_label,
                routing.audio_in == AudioInputSource::ExtIn,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set Audio Input",
                        |r| r.audio_in = AudioInputSource::ExtIn,
                        cx,
                    );
                }),
            );
            push_item(
                &mut items,
                "No Input".to_string(),
                routing.audio_in == AudioInputSource::NoInput,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set Audio Input",
                        |r| r.audio_in = AudioInputSource::NoInput,
                        cx,
                    );
                }),
            );
            // Individual system audio input devices (allows recording different devices per track!)
            if !app.audio_input_devices.is_empty() {
                push_sep(&mut items);
                for dev in &app.audio_input_devices {
                    let dev_name = dev.name.clone();
                    let dev_label = format!("{} ({} ch)", dev.name, dev.channels);
                    let is_sel = routing.audio_in == AudioInputSource::Device(dev_name.clone());
                    push_item(
                        &mut items,
                        dev_label,
                        is_sel,
                        Box::new(move |app, cx| {
                            let name = dev_name.clone();
                            app.update_track_routing(
                                track_id,
                                "Set Audio Input Device",
                                move |r| r.audio_in = AudioInputSource::Device(name),
                                cx,
                            );
                        }),
                    );
                }
            }
            let other_tracks: Vec<(TrackId, String)> = app
                .project
                .tracks
                .iter()
                .filter(|t| t.id != track_id)
                .map(|t| (t.id, t.name.clone()))
                .collect();
            if !other_tracks.is_empty() {
                push_sep(&mut items);
                for (other_id, other_name) in other_tracks {
                    push_item(
                        &mut items,
                        other_name,
                        routing.audio_in == AudioInputSource::Track(other_id),
                        Box::new(move |app, cx| {
                            app.update_track_routing(
                                track_id,
                                "Set Audio Input",
                                |r| r.audio_in = AudioInputSource::Track(other_id),
                                cx,
                            );
                        }),
                    );
                }
            }
            push_sep(&mut items);
            push_item(
                &mut items,
                "Audio Input Settings...".to_string(),
                false,
                Box::new(move |app, cx| {
                    app.settings_tab = crate::app::SettingsTab::Audio;
                    app.open_settings(cx);
                }),
            );
        }
        RoutingMenuKind::AudioInChannel => {
            if matches!(routing.audio_in, AudioInputSource::Track(_)) {
                for tap in [
                    TrackTapPoint::PreFx,
                    TrackTapPoint::PostFx,
                    TrackTapPoint::PostMixer,
                ] {
                    push_item(
                        &mut items,
                        tap.label().to_string(),
                        routing.audio_in_tap == tap,
                        Box::new(move |app, cx| {
                            app.update_track_routing(
                                track_id,
                                "Set Audio Tap Point",
                                move |r| r.audio_in_tap = tap,
                                cx,
                            );
                        }),
                    );
                }
            } else {
                let max_ch = app
                    .engine
                    .as_ref()
                    .map(|e| e.input_channels_for_source(&routing.audio_in))
                    .unwrap_or(2)
                    .max(1)
                    .min(16) as u16;
                // Stereo pairs (1/2, 3/4, ...) when device has >= 2 channels
                if max_ch >= 2 {
                    let mut ch = 1u16;
                    while ch + 1 <= max_ch {
                        let chan = AudioChannel::Stereo(ch);
                        push_item(
                            &mut items,
                            format!("‖ {}", chan.label()),
                            routing.audio_in_channel == chan,
                            Box::new(move |app, cx| {
                                app.update_track_routing(
                                    track_id,
                                    "Set Audio Input Channel",
                                    |r| r.audio_in_channel = chan,
                                    cx,
                                );
                            }),
                        );
                        ch += 2;
                    }
                    push_sep(&mut items);
                }
                // Mono channels (1, 2, ...)
                for m in 1..=max_ch {
                    let chan = AudioChannel::Mono(m);
                    push_item(
                        &mut items,
                        format!("| {}", chan.label()),
                        routing.audio_in_channel == chan,
                        Box::new(move |app, cx| {
                            app.update_track_routing(
                                track_id,
                                "Set Audio Input Channel",
                                |r| r.audio_in_channel = chan,
                                cx,
                            );
                        }),
                    );
                }
            }
        }
        RoutingMenuKind::AudioOutType => {
            push_item(
                &mut items,
                "Master".to_string(),
                routing.audio_out == AudioOutputDest::Master,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set Audio Output",
                        |r| r.audio_out = AudioOutputDest::Master,
                        cx,
                    );
                }),
            );
            push_item(
                &mut items,
                "Ext. Out".to_string(),
                routing.audio_out == AudioOutputDest::ExtOut,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set Audio Output",
                        |r| r.audio_out = AudioOutputDest::ExtOut,
                        cx,
                    );
                }),
            );
            push_item(
                &mut items,
                "Sends Only".to_string(),
                routing.audio_out == AudioOutputDest::SendsOnly,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set Audio Output",
                        |r| r.audio_out = AudioOutputDest::SendsOnly,
                        cx,
                    );
                }),
            );
            if !is_return {
                let audio_targets: Vec<(TrackId, String)> = app
                    .project
                    .tracks
                    .iter()
                    .filter(|t| t.id != track_id && t.kind == TrackKind::Audio)
                    .map(|t| (t.id, t.name.clone()))
                    .collect();
                if !audio_targets.is_empty() {
                    push_sep(&mut items);
                    for (dst_id, dst_name) in audio_targets {
                        push_item(
                            &mut items,
                            dst_name,
                            routing.audio_out == AudioOutputDest::Track(dst_id),
                            Box::new(move |app, cx| {
                                app.update_track_routing(
                                    track_id,
                                    "Set Audio Output",
                                    |r| r.audio_out = AudioOutputDest::Track(dst_id),
                                    cx,
                                );
                            }),
                        );
                    }
                }
            }
        }
        RoutingMenuKind::AudioOutChannel => {
            let max_ch = app
                .engine
                .as_ref()
                .map(|e| e.output_channels())
                .unwrap_or(2)
                .max(2)
                .min(16) as u16;
            let mut ch = 1u16;
            while ch + 1 <= max_ch {
                let chan = AudioChannel::Stereo(ch);
                push_item(
                    &mut items,
                    chan.label(),
                    routing.audio_out_channel == chan,
                    Box::new(move |app, cx| {
                        app.update_track_routing(
                            track_id,
                            "Set Audio Output Channel",
                            |r| r.audio_out_channel = chan,
                            cx,
                        );
                    }),
                );
                ch += 2;
            }
        }
        RoutingMenuKind::MidiInType => {
            push_item(
                &mut items,
                "All Ins".to_string(),
                routing.midi_in == MidiInputSource::AllIns,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set MIDI Input",
                        |r| r.midi_in = MidiInputSource::AllIns,
                        cx,
                    );
                }),
            );
            push_item(
                &mut items,
                "No Input".to_string(),
                routing.midi_in == MidiInputSource::NoInput,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set MIDI Input",
                        |r| r.midi_in = MidiInputSource::NoInput,
                        cx,
                    );
                }),
            );
            let active_ports: Vec<String> = app
                .midi_input_ports
                .iter()
                .filter(|name| app.settings.midi.is_input_enabled(name))
                .cloned()
                .collect();
            if !active_ports.is_empty() {
                push_sep(&mut items);
                for port in active_ports {
                    let selected = routing.midi_in == MidiInputSource::Device(port.clone());
                    let port_clone = port.clone();
                    push_item(
                        &mut items,
                        port,
                        selected,
                        Box::new(move |app, cx| {
                            let name = port_clone.clone();
                            app.update_track_routing(
                                track_id,
                                "Set MIDI Input",
                                move |r| r.midi_in = MidiInputSource::Device(name),
                                cx,
                            );
                        }),
                    );
                }
            }
            let midi_tracks: Vec<(TrackId, String)> = app
                .project
                .tracks
                .iter()
                .filter(|t| t.id != track_id && t.kind == TrackKind::Midi)
                .map(|t| (t.id, t.name.clone()))
                .collect();
            if !midi_tracks.is_empty() {
                push_sep(&mut items);
                for (src_id, src_name) in midi_tracks {
                    push_item(
                        &mut items,
                        src_name,
                        routing.midi_in == MidiInputSource::Track(src_id),
                        Box::new(move |app, cx| {
                            app.update_track_routing(
                                track_id,
                                "Set MIDI Input",
                                |r| r.midi_in = MidiInputSource::Track(src_id),
                                cx,
                            );
                        }),
                    );
                }
            }
        }
        RoutingMenuKind::MidiInChannel => {
            push_item(
                &mut items,
                "All Ch.".to_string(),
                routing.midi_in_channel == MidiChannelFilter::All,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set MIDI Input Channel",
                        |r| r.midi_in_channel = MidiChannelFilter::All,
                        cx,
                    );
                }),
            );
            push_sep(&mut items);
            for ch in 1..=16u8 {
                let filt = MidiChannelFilter::Channel(ch);
                push_item(
                    &mut items,
                    filt.label(),
                    routing.midi_in_channel == filt,
                    Box::new(move |app, cx| {
                        app.update_track_routing(
                            track_id,
                            "Set MIDI Input Channel",
                            |r| r.midi_in_channel = filt,
                            cx,
                        );
                    }),
                );
            }
        }
        RoutingMenuKind::MidiOutType => {
            push_item(
                &mut items,
                "No Output".to_string(),
                routing.midi_out == MidiOutputDest::NoOutput,
                Box::new(move |app, cx| {
                    app.update_track_routing(
                        track_id,
                        "Set MIDI Output",
                        |r| r.midi_out = MidiOutputDest::NoOutput,
                        cx,
                    );
                }),
            );
            let active_ports: Vec<String> = app
                .midi_output_ports
                .iter()
                .filter(|name| app.settings.midi.is_output_enabled(name))
                .cloned()
                .collect();
            if !active_ports.is_empty() {
                push_sep(&mut items);
                for port in active_ports {
                    let selected = routing.midi_out == MidiOutputDest::Device(port.clone());
                    let port_clone = port.clone();
                    push_item(
                        &mut items,
                        port,
                        selected,
                        Box::new(move |app, cx| {
                            let name = port_clone.clone();
                            app.update_track_routing(
                                track_id,
                                "Set MIDI Output",
                                move |r| r.midi_out = MidiOutputDest::Device(name),
                                cx,
                            );
                        }),
                    );
                }
            }
            let midi_tracks: Vec<(TrackId, String)> = app
                .project
                .tracks
                .iter()
                .filter(|t| t.id != track_id && t.kind == TrackKind::Midi)
                .map(|t| (t.id, t.name.clone()))
                .collect();
            if !midi_tracks.is_empty() {
                push_sep(&mut items);
                for (dst_id, dst_name) in midi_tracks {
                    push_item(
                        &mut items,
                        dst_name,
                        routing.midi_out == MidiOutputDest::Track(dst_id),
                        Box::new(move |app, cx| {
                            app.update_track_routing(
                                track_id,
                                "Set MIDI Output",
                                |r| r.midi_out = MidiOutputDest::Track(dst_id),
                                cx,
                            );
                        }),
                    );
                }
            }
        }
        RoutingMenuKind::MidiOutChannel => {
            for ch in 1..=16u8 {
                push_item(
                    &mut items,
                    format!("Ch. {ch}"),
                    routing.midi_out_channel == ch,
                    Box::new(move |app, cx| {
                        app.update_track_routing(
                            track_id,
                            "Set MIDI Output Channel",
                            |r| r.midi_out_channel = ch,
                            cx,
                        );
                    }),
                );
            }
        }
    }

    let menu_x = menu.anchor.x;
    let menu_y = menu.anchor.y + px(8.0);

    div()
        .id("routing-dropdown-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _w, cx| {
                cx.stop_propagation();
                this.close_routing_dropdown(cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, _, _w, cx| {
                cx.stop_propagation();
                this.close_routing_dropdown(cx);
            }),
        )
        .child(
            div()
                .id("routing-dropdown-card")
                .absolute()
                .left(menu_x)
                .top(menu_y)
                .w(px(164.0))
                .max_h(px(260.0))
                .overflow_y_scroll()
                .p(px(4.0))
                .rounded(px(5.0))
                .bg(rgb(p.bg_elevated))
                .border_1()
                .border_color(rgb(p.border_strong))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .children(items),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIXER_STRIP_OUTER_W: f32 = 82.0;
    const MIXER_STRIP_BORDER_W: f32 = 1.0;

    #[::core::prelude::v1::test]
    fn mixer_bottom_control_row_fits_within_strip_inner_width() {
        let inner_w = MIXER_STRIP_OUTER_W - 2.0 * MIXER_STRIP_BORDER_W;
        let row_w = 2.0 * MIXER_BOTTOM_ROW_PX
            + MIXER_MUTE_PILL_W
            + MIXER_SOLO_PILL_W
            + MIXER_ARM_PILL_W
            + 2.0 * MIXER_BOTTOM_ROW_GAP;
        assert!(
            row_w <= inner_w,
            "Mixer bottom row ({row_w}px) overflows strip inner width ({inner_w}px)"
        );
    }
}
