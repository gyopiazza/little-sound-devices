//! Top resizable Arrangement / Tracks Panel:
//! - Time Ruler (`MM:SS.mmm` + bar ticks, click-to-seek)
//! - Vertically scrollable Audio & MIDI track rows with Left Arrangement Lanes
//!   (clips, waveform peaks, MIDI notes, drag-to-move, right-click menus)
//!   and 220px Right-Anchored Track Headers (drag-and-drop reorder, M/S, volume slider)
//! - Bottom-anchored Return tracks + Master track pinned at the bottom.

use daw_core::{
    Clip, ClipKind, PluginDescriptor, Track, TrackColor, TrackId, TrackKind, format_mm_ss_mmm,
    samples_to_beats,
};
use gpui_kit::{
    component::menu::{ContextMenuExt as _, PopupMenuItem},
    prelude::FluentBuilder,
    *,
};

use crate::app::{DawApp, DragState};
use crate::ui::widgets::*;

const TRACK_ROW_H: f32 = 58.0;
const RETURN_ROW_H: f32 = 40.0;
const MASTER_ROW_H: f32 = 44.0;
const RULER_H: f32 = 24.0;

/// Drag payload for GPUI drag-and-drop vertical track reordering.
#[derive(Clone)]
pub struct DraggedTrack {
    pub track_id: TrackId,
    pub name: String,
    pub color: TrackColor,
}

/// Visual ghost shown while dragging a track header to reorder.
pub struct DraggedTrackPreview {
    name: String,
    color: TrackColor,
}

impl Render for DraggedTrackPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(HEADER_WIDTH))
            .h(px(30.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .bg(rgb(BG_ELEVATED))
            .border_1()
            .border_color(rgb(ACCENT))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .w(px(6.0))
                    .h(px(16.0))
                    .rounded(px(2.0))
                    .bg(track_rgb(self.color)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TEXT_PRIMARY))
                    .child(self.name.clone()),
            )
    }
}

pub fn render_arrangement_panel(app: &DawApp, cx: &mut Context<DawApp>) -> impl IntoElement {
    let sr = app.transport.sample_rate.max(1) as f64;
    let bpm = app.project.bpm.max(1.0);
    let bpb = app.project.beats_per_bar.max(1);
    let px_per_beat = app.px_per_beat;
    let scroll_x = app.timeline_scroll_x;
    let current_beat = samples_to_beats(app.transport.sample_position, sr, bpm);
    let playhead_x = (current_beat as f32) * px_per_beat - scroll_x;

    let selected_id = app.project.selected_track;
    let plugins = app.scanned_plugins.clone();
    let tracks = app.project.tracks.clone();
    let returns = app.project.returns.clone();
    let master = app.project.master.clone();

    let mut track_rows = Vec::with_capacity(tracks.len());
    for (idx, track) in tracks.into_iter().enumerate() {
        track_rows.push(render_user_track_row(
            track,
            idx + 1,
            selected_id,
            bpb,
            px_per_beat,
            scroll_x,
            playhead_x,
            &plugins,
            cx,
        ));
    }

    let mut return_rows = Vec::with_capacity(returns.len());
    for ret in returns {
        return_rows.push(render_bus_track_row(
            ret,
            RETURN_ROW_H,
            selected_id,
            playhead_x,
            &plugins,
            cx,
        ));
    }

    let master_row = render_bus_track_row(
        master,
        MASTER_ROW_H,
        selected_id,
        playhead_x,
        &plugins,
        cx,
    );

    div()
        .id("daw-arrangement-panel")
        .size_full()
        .bg(rgb(BG_PANEL))
        .flex()
        .flex_col()
        .overflow_hidden()
        // Horizontal timeline scroll via horizontal wheel or Shift+wheel
        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
            let delta = ev.delta.pixel_delta(px(20.0));
            let dx: f32 = if ev.modifiers.shift {
                -f32::from(delta.y) - f32::from(delta.x)
            } else {
                -f32::from(delta.x)
            };
            if dx.abs() > 0.1 {
                this.timeline_scroll_x = (this.timeline_scroll_x + dx).max(0.0);
                cx.notify();
            }
        }))
        // 1. Time Ruler Row
        .child(render_time_ruler(bpm, bpb, px_per_beat, scroll_x, playhead_x, cx))
        // 2. Scrollable User Tracks (Audio & MIDI)
        .child(
            div()
                .id("arrangement-tracks-scroll")
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(track_rows),
        )
        // 3. Bottom-Anchored Returns + Master Section (pinned, never scrolled out)
        .child(
            div()
                .flex_none()
                .w_full()
                .border_t_2()
                .border_color(rgb(BORDER_STRONG))
                .bg(rgb(BG_DARK))
                .flex()
                .flex_col()
                .children(return_rows)
                .child(master_row),
        )
}

fn render_time_ruler(
    bpm: f64,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    playhead_x: f32,
    cx: &mut Context<DawApp>,
) -> impl IntoElement {
    let bpb = beats_per_bar as f32;
    let px_per_bar = px_per_beat * bpb;
    // Choose bar step so MM:SS.mmm labels never collide (~95px minimum spacing)
    let mut bar_step = 1usize;
    while (bar_step as f32) * px_per_bar < 95.0 {
        bar_step *= 2;
    }

    let first_bar = ((scroll_x / px_per_bar).floor().max(0.0) as usize / bar_step) * bar_step;
    let visible_bars = (2200.0 / px_per_bar).ceil() as usize + bar_step * 2;
    let end_bar = first_bar + visible_bars;

    let mut ticks = Vec::new();
    let mut bar = first_bar;
    while bar <= end_bar {
        let beat = (bar * beats_per_bar as usize) as f64;
        let x = (beat as f32) * px_per_beat - scroll_x;
        let secs = beat * 60.0 / bpm;
        ticks.push((bar + 1, x, format_mm_ss_mmm(secs)));
        bar += bar_step;
    }

    div()
        .flex_none()
        .h(px(RULER_H))
        .w_full()
        .bg(rgb(BG_DARK))
        .border_b_1()
        .border_color(rgb(BORDER))
        .flex()
        .flex_row()
        // Left Time Ruler area (click to seek)
        .child(
            div()
                .id("arrangement-time-ruler")
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                        let x: f32 = ev.position.x.into();
                        let beat = ((x + this.timeline_scroll_x) / this.px_per_beat).max(0.0) as f64;
                        this.seek_to_beat(beat, cx);
                    }),
                )
                .children(ticks.into_iter().map(|(bar_num, x, time_str)| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(x))
                        .pl(px(4.0))
                        .border_l_1()
                        .border_color(rgb(BORDER_STRONG))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT_PRIMARY))
                                .child(format!("{bar_num}")),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(rgb(TEXT_MUTED))
                                .child(time_str),
                        )
                }))
                // Playhead triangle/marker on ruler
                .when(playhead_x >= -4.0, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(playhead_x))
                            .w(px(2.0))
                            .bg(rgb(ACCENT)),
                    )
                }),
        )
        // Right 220px header column cap
        .child(
            div()
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .px(px(8.0))
                .bg(rgb(BG_DARK))
                .border_l_1()
                .border_color(rgb(BORDER_STRONG))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_MUTED))
                        .child("TRACKS"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .child(
                            div()
                                .id("btn-quick-add-audio")
                                .px(px(5.0))
                                .h(px(16.0))
                                .rounded(px(2.0))
                                .bg(rgb(BG_SURFACE))
                                .hover(|s| s.bg(rgb(BG_ELEVATED)))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(9.0))
                                .text_color(rgb(TEXT_PRIMARY))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.add_track(TrackKind::Audio, cx);
                                }))
                                .child("+Audio"),
                        )
                        .child(
                            div()
                                .id("btn-quick-add-midi")
                                .px(px(5.0))
                                .h(px(16.0))
                                .rounded(px(2.0))
                                .bg(rgb(BG_SURFACE))
                                .hover(|s| s.bg(rgb(BG_ELEVATED)))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(9.0))
                                .text_color(rgb(TEXT_PRIMARY))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.add_track(TrackKind::Midi, cx);
                                }))
                                .child("+MIDI"),
                        ),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_user_track_row(
    track: Track,
    track_number: usize,
    selected_id: TrackId,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    playhead_x: f32,
    plugins: &[PluginDescriptor],
    cx: &mut Context<DawApp>,
) -> impl IntoElement + use<> {
    let track_id = track.id;
    let track_kind = track.kind;
    let is_selected = track_id == selected_id;
    let clips = track.clips.clone();
    let plugins_hdr = plugins.to_vec();
    let app_lane = cx.entity().downgrade();
    let app_hdr = cx.entity().downgrade();

    // Compute visible bar grid lines for the lane
    let px_per_bar = px_per_beat * beats_per_bar as f32;
    let first_bar = (scroll_x / px_per_bar).floor().max(0.0) as usize;
    let visible_bars = (2200.0 / px_per_bar).ceil() as usize + 2;
    let grid_xs: Vec<f32> = (first_bar..=(first_bar + visible_bars))
        .map(|b| (b as f32) * px_per_bar - scroll_x)
        .collect();

    let mut clip_els = Vec::with_capacity(clips.len());
    for clip in clips {
        clip_els.push(render_clip(track_id, clip, px_per_beat, scroll_x, cx));
    }

    div()
        .id(("arr-track-row", track_id.0))
        .flex_none()
        .h(px(TRACK_ROW_H))
        .w_full()
        .border_b_1()
        .border_color(rgb(BORDER))
        .flex()
        .flex_row()
        // Left Arrangement Lane
        .child(
            div()
                .id(("arr-lane", track_id.0))
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(if is_selected {
                    rgb(0x262930)
                } else {
                    rgb(BG_PANEL)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _w, cx| {
                        this.select_track(track_id, cx);
                    }),
                )
                .context_menu(move |menu, _window, _cx| {
                    let a_clip = app_lane.clone();
                    let a_audio = app_lane.clone();
                    let a_midi = app_lane.clone();
                    let a_ret = app_lane.clone();
                    let a_del = app_lane.clone();

                    let m = match track_kind {
                        TrackKind::Audio => menu.item(
                            PopupMenuItem::new("Add Audio Clip (Load File...)").on_click(
                                move |_, _w, cx| {
                                    let _ = a_clip.update(cx, |this, cx| {
                                        this.add_audio_clip_dialog(track_id, 0.0, cx);
                                    });
                                },
                            ),
                        ),
                        TrackKind::Midi => menu.item(
                            PopupMenuItem::new("Add MIDI Clip (4 Bars)").on_click(
                                move |_, _w, cx| {
                                    let _ = a_clip.update(cx, |this, cx| {
                                        this.add_midi_clip(track_id, 0.0, cx);
                                    });
                                },
                            ),
                        ),
                        _ => menu,
                    };

                    m.separator()
                        .item(PopupMenuItem::new("Add Audio Track").on_click(
                            move |_, _w, cx| {
                                let _ =
                                    a_audio.update(cx, |this, cx| this.add_track(TrackKind::Audio, cx));
                            },
                        ))
                        .item(PopupMenuItem::new("Add MIDI Track").on_click(
                            move |_, _w, cx| {
                                let _ =
                                    a_midi.update(cx, |this, cx| this.add_track(TrackKind::Midi, cx));
                            },
                        ))
                        .item(PopupMenuItem::new("Add Return Track").on_click(
                            move |_, _w, cx| {
                                let _ =
                                    a_ret.update(cx, |this, cx| this.add_track(TrackKind::Return, cx));
                            },
                        ))
                        .separator()
                        .item(
                            PopupMenuItem::new("Delete Track").on_click(move |_, _w, cx| {
                                let _ = a_del.update(cx, |this, cx| {
                                    this.delete_track(track_id, cx);
                                });
                            }),
                        )
                })
                // Subtle bar grid lines
                .children(grid_xs.into_iter().map(|gx| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(gx))
                        .w(px(1.0))
                        .bg(rgb(0x2E3138))
                }))
                // Clips on this lane
                .children(clip_els)
                // Playhead vertical line
                .when(playhead_x >= -2.0, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(playhead_x))
                            .w(px(1.5))
                            .bg(rgb(ACCENT)),
                    )
                }),
        )
        // Right-Anchored Track Header (220px, draggable to reorder!)
        .child(
            div()
                .id(("arr-header", track_id.0))
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .bg(if is_selected {
                    rgb(BG_SELECTED)
                } else {
                    rgb(BG_SURFACE)
                })
                .border_l_1()
                .border_color(rgb(BORDER_STRONG))
                .flex()
                .flex_row()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _w, cx| {
                        this.select_track(track_id, cx);
                    }),
                )
                // Drag-and-drop vertical track reordering
                .on_drag(
                    DraggedTrack {
                        track_id,
                        name: track.name.clone(),
                        color: track.color,
                    },
                    |dragged, _pos, _window, cx| {
                        cx.new(|_| DraggedTrackPreview {
                            name: dragged.name.clone(),
                            color: dragged.color,
                        })
                    },
                )
                .drag_over::<DraggedTrack>(|style, _, _, _| {
                    style.border_t_2().border_color(rgb(ACCENT))
                })
                .on_drop(cx.listener(move |this, dragged: &DraggedTrack, _w, cx| {
                    this.reorder_track_by_id(dragged.track_id, track_id, cx);
                }))
                .context_menu(move |menu, window, cx| {
                    let a1 = app_hdr.clone();
                    let a2 = app_hdr.clone();
                    let a3 = app_hdr.clone();
                    let a4 = app_hdr.clone();
                    let m = menu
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
                    let m =
                        append_plugin_submenus(m, track_id, &plugins_hdr, app_hdr.clone(), window, cx);
                    m.separator().item(
                        PopupMenuItem::new("Delete Track").on_click(move |_, _w, cx| {
                            let _ = a4.update(cx, |this, cx| this.delete_track(track_id, cx));
                        }),
                    )
                })
                // Left colored strip
                .child(div().flex_none().w(px(5.0)).h_full().bg(track_rgb(track.color)))
                // Header body: top row (name + kind badge), bottom row (M / S + horizontal volume slider)
                .child(
                    div()
                        .flex_1()
                        .px(px(7.0))
                        .py(px(5.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(TEXT_PRIMARY))
                                        .child(track.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(4.0))
                                        .rounded(px(2.0))
                                        .bg(rgb(BG_DARK))
                                        .text_size(px(9.0))
                                        .text_color(rgb(TEXT_MUTED))
                                        .child(match track.kind {
                                            TrackKind::Audio => "AUDIO",
                                            TrackKind::Midi => "MIDI",
                                            _ => "",
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(3.0))
                                        // Mute (Ableton-style track number active when unmuted)
                                        .child(
                                            div()
                                                .id(("arr-mute", track_id.0))
                                                .w(px(22.0))
                                                .h(px(16.0))
                                                .rounded(px(2.0))
                                                .bg(if !track.muted {
                                                    rgb(MUTE_ACTIVE)
                                                } else {
                                                    rgb(MUTE_OFF)
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .text_size(px(9.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if !track.muted {
                                                    rgb(BG_DARK)
                                                } else {
                                                    rgb(TEXT_MUTED)
                                                })
                                                .on_click(cx.listener(move |this, _, _w, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_mute(track_id, cx);
                                                }))
                                                .child(track_number.to_string()),
                                        )
                                        // Solo
                                        .child(
                                            div()
                                                .id(("arr-solo", track_id.0))
                                                .w(px(18.0))
                                                .h(px(16.0))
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
                                                .text_size(px(9.5))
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
                                        ),
                                )
                                // Horizontal volume slider
                                .child(render_h_volume_slider(
                                    ("arr-vol", track_id.0),
                                    track_id,
                                    track.volume,
                                    146.0,
                                    cx,
                                )),
                        ),
                ),
        )
}

/// Bottom-anchored Return or Master track row.
fn render_bus_track_row(
    track: Track,
    row_height: f32,
    selected_id: TrackId,
    playhead_x: f32,
    plugins: &[PluginDescriptor],
    cx: &mut Context<DawApp>,
) -> impl IntoElement + use<> {
    let track_id = track.id;
    let is_selected = track_id == selected_id;
    let is_master = track.kind == TrackKind::Master;
    let plugins_hdr = plugins.to_vec();
    let app_hdr = cx.entity().downgrade();

    div()
        .id(("arr-bus-row", track_id.0))
        .flex_none()
        .h(px(row_height))
        .w_full()
        .border_b_1()
        .border_color(rgb(BORDER))
        .flex()
        .flex_row()
        // Dimmed left lane with playhead line
        .child(
            div()
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(if is_master {
                    rgb(0x16181B)
                } else {
                    rgb(0x1C1E22)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _w, cx| {
                        this.select_track(track_id, cx);
                    }),
                )
                .when(playhead_x >= -2.0, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(playhead_x))
                            .w(px(1.5))
                            .bg(rgb(ACCENT_DIM)),
                    )
                }),
        )
        // Right-Anchored 220px Header
        .child(
            div()
                .id(("arr-bus-header", track_id.0))
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .bg(if is_selected {
                    rgb(BG_SELECTED)
                } else if is_master {
                    rgb(0x25282D)
                } else {
                    rgb(BG_SURFACE)
                })
                .border_l_1()
                .border_color(rgb(BORDER_STRONG))
                .flex()
                .flex_row()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _w, cx| {
                        this.select_track(track_id, cx);
                    }),
                )
                .context_menu(move |menu, window, cx| {
                    let a_ret = app_hdr.clone();
                    let a_del = app_hdr.clone();
                    let m = menu
                        .item(PopupMenuItem::new("Add Return Track").on_click(
                            move |_, _w, cx| {
                                let _ = a_ret.update(cx, |this, cx| {
                                    this.add_track(TrackKind::Return, cx);
                                });
                            },
                        ))
                        .separator();
                    let m =
                        append_plugin_submenus(m, track_id, &plugins_hdr, app_hdr.clone(), window, cx);
                    if !is_master {
                        m.separator().item(
                            PopupMenuItem::new("Delete Return Track").on_click(
                                move |_, _w, cx| {
                                    let _ = a_del.update(cx, |this, cx| {
                                        this.delete_track(track_id, cx);
                                    });
                                },
                            ),
                        )
                    } else {
                        m
                    }
                })
                .child(div().flex_none().w(px(5.0)).h_full().bg(track_rgb(track.color)))
                .child(
                    div()
                        .flex_1()
                        .px(px(7.0))
                        .py(px(3.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .font_weight(if is_master {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(rgb(TEXT_PRIMARY))
                                        .child(track.name.clone()),
                                )
                                .when(!is_master, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(3.0))
                                            .child(
                                                div()
                                                    .id(("arr-ret-mute", track_id.0))
                                                    .w(px(18.0))
                                                    .h(px(14.0))
                                                    .rounded(px(2.0))
                                                    .bg(if !track.muted {
                                                        rgb(MUTE_ACTIVE)
                                                    } else {
                                                        rgb(MUTE_OFF)
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .text_size(px(9.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if !track.muted {
                                                        rgb(BG_DARK)
                                                    } else {
                                                        rgb(TEXT_MUTED)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, _w, cx| {
                                                            cx.stop_propagation();
                                                            this.toggle_mute(track_id, cx);
                                                        },
                                                    ))
                                                    .child("M"),
                                            )
                                            .child(
                                                div()
                                                    .id(("arr-ret-solo", track_id.0))
                                                    .w(px(18.0))
                                                    .h(px(14.0))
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
                                                    .text_size(px(9.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if track.soloed {
                                                        rgb(BG_DARK)
                                                    } else {
                                                        rgb(TEXT_MUTED)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, _w, cx| {
                                                            cx.stop_propagation();
                                                            this.toggle_solo(track_id, cx);
                                                        },
                                                    ))
                                                    .child("S"),
                                            ),
                                    )
                                }),
                        )
                        .child(render_h_volume_slider(
                            ("arr-bus-vol", track_id.0),
                            track_id,
                            track.volume,
                            196.0,
                            cx,
                        )),
                ),
        )
}

/// Render an Audio or MIDI clip on a track's arrangement lane.
fn render_clip(
    track_id: TrackId,
    clip: Clip,
    px_per_beat: f32,
    scroll_x: f32,
    cx: &mut Context<DawApp>,
) -> impl IntoElement + use<> {
    let clip_id = clip.id;
    let start_beat = clip.start_beat;
    let clip_x = (start_beat as f32) * px_per_beat - scroll_x;
    let clip_w = ((clip.length_beats as f32) * px_per_beat).max(20.0);
    let body_h = TRACK_ROW_H - 20.0;
    let app_weak = cx.entity().downgrade();

    div()
        .id(("clip", clip_id.0))
        .absolute()
        .top(px(2.0))
        .bottom(px(2.0))
        .left(px(clip_x))
        .w(px(clip_w))
        .rounded(px(3.0))
        .bg(rgb(0x2D3139))
        .border_1()
        .border_color(track_rgb(clip.color))
        .overflow_hidden()
        .cursor_grab()
        .flex()
        .flex_col()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.select_track(track_id, cx);
                this.drag_state = Some(DragState::MoveClip {
                    track_id,
                    clip_id,
                    start_beat,
                    start_x: ev.position.x,
                });
            }),
        )
        .context_menu(move |menu, _w, _cx| {
            let app_del = app_weak.clone();
            menu.item(
                PopupMenuItem::new("Delete Clip").on_click(move |_, _w, cx| {
                    let _ = app_del.update(cx, |this, cx| {
                        this.remove_clip(track_id, clip_id, cx);
                    });
                }),
            )
        })
        // Clip title bar
        .child(
            div()
                .flex_none()
                .h(px(15.0))
                .px(px(4.0))
                .bg(track_rgb(clip.color))
                .flex()
                .items_center()
                .child(
                    div()
                        .truncate()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(BG_DARK))
                        .child(clip.name.clone()),
                ),
        )
        // Clip content: lightweight waveform bars (Audio) or note bars (MIDI)
        .child(match clip.kind {
            ClipKind::Audio(audio) => {
                let peaks = &audio.buffer.peaks;
                // Cap bar count to keep rendering lightweight (~96 bars max per clip)
                let max_bars = ((clip_w / 3.0).floor() as usize).clamp(1, 96);
                let mut bars = Vec::with_capacity(max_bars);
                if !peaks.is_empty() {
                    let step = peaks.len() as f32 / max_bars as f32;
                    for i in 0..max_bars {
                        let start = (i as f32 * step) as usize;
                        let end = (((i + 1) as f32 * step).ceil() as usize).min(peaks.len());
                        let mut amp = 0.0f32;
                        for &(mn, mx) in &peaks[start..end.max(start + 1).min(peaks.len())] {
                            amp = amp.max(mn.abs()).max(mx.abs());
                        }
                        bars.push(amp.clamp(0.05, 1.0));
                    }
                }
                div()
                    .flex_1()
                    .w_full()
                    .px(px(2.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(1.0))
                    .children(bars.into_iter().map(|amp| {
                        div()
                            .flex_1()
                            .h(px((amp * (body_h - 4.0)).max(2.0)))
                            .rounded(px(1.0))
                            .bg(track_rgb(clip.color))
                    }))
                    .into_any_element()
            }
            ClipKind::Midi(midi) => {
                let len_beats = clip.length_beats.max(0.25);
                let (min_p, max_p) = midi
                    .notes
                    .iter()
                    .fold((127u8, 0u8), |(lo, hi), n| (lo.min(n.pitch), hi.max(n.pitch)));
                let span = (max_p.saturating_sub(min_p)).max(12) as f32;
                let usable_h = (body_h - 6.0).max(10.0);

                div()
                    .relative()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .children(midi.notes.into_iter().map(|note| {
                        let x = ((note.start_beat / len_beats) as f32) * clip_w;
                        let w = (((note.duration_beats / len_beats) as f32) * clip_w).max(3.0);
                        let norm_y = 1.0 - ((note.pitch.saturating_sub(min_p) as f32) / span);
                        let y = 2.0 + norm_y * (usable_h - 4.0);
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .w(px(w))
                            .h(px(3.5))
                            .rounded(px(1.0))
                            .bg(track_rgb(clip.color))
                    }))
                    .into_any_element()
            }
        })
}
