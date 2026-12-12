//! Top resizable Arrangement / Tracks Panel:
//! - Time Ruler (`MM:SS.mmm` + bar ticks, click-to-seek)
//! - Vertically scrollable Audio & MIDI track rows with Left Arrangement Lanes
//!   (clips, waveform peaks, MIDI notes, drag-to-move, right-click menus)
//!   and 220px Right-Anchored Track Headers (drag-and-drop reorder, M/S, volume slider)
//! - Bottom-anchored Return tracks + Master track pinned at the bottom.

use std::collections::BTreeSet;
use std::sync::Arc;

use daw_core::{
    Clip, ClipId, ClipKind, PEAK_BLOCK_SIZE, PluginDescriptor, PluginHost, Track, TrackColor,
    TrackId, TrackKind, format_mm_ss_mmm,
};
use daw_ui::{
    GridSelect, GridSettings, TogglePill, is_pan_mod, paint_timeline_grid, paint_waveform_segment,
    track_rgb,
};
use gpui_kit::{
    component::{
        input::InputState,
        menu::{ContextMenuExt as _, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};

use crate::app::{
    ActivePanel, ActiveTrackRecording, DawApp, DragState, RenameLocation, TimeSelection,
};
use crate::ui::automation::{LaneView, render_automation_lane, render_track_automation_choosers};
use crate::ui::widgets::{
    HEADER_WIDTH, PALETTE, append_track_plugin_submenus, inline_rename_input, volume_h_slider,
};

pub const TRACK_ROW_H: f32 = 58.0;
/// Main row height of an unfolded track (room for the automation choosers in the header).
pub const EXPANDED_TRACK_ROW_H: f32 = 108.0;
/// Space between the name row (18px) and the controls row (16px) inside the 58px header,
/// placing the controls at the bottom of a collapsed row and keeping them fixed when unfolded.
const HEADER_CONTROLS_GAP: f32 = TRACK_ROW_H - 10.0 - 18.0 - 16.0;
/// Height of one automation lane below an unfolded track.
pub const AUTOMATION_LANE_H: f32 = 64.0;

/// Height of a user track's main (clip) row.
#[inline]
pub fn track_main_height(track: &Track) -> f32 {
    if track.automation_expanded {
        EXPANDED_TRACK_ROW_H
    } else {
        TRACK_ROW_H
    }
}

/// Total vertical space of a user track: main row plus visible automation lanes.
#[inline]
pub fn track_total_height(track: &Track) -> f32 {
    if track.automation_expanded {
        EXPANDED_TRACK_ROW_H + track.automation.len() as f32 * AUTOMATION_LANE_H
    } else {
        TRACK_ROW_H
    }
}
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
        let p = PALETTE;
        div()
            .w(px(HEADER_WIDTH))
            .h(px(30.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .bg(rgb(p.bg_elevated))
            .border_1()
            .border_color(rgb(p.accent))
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
                    .text_color(rgb(p.text_primary))
                    .child(self.name.clone()),
            )
    }
}

pub fn render_arrangement_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let bpm = app.project.bpm.max(1.0);
    let bpb = app.project.beats_per_bar.max(1);
    let px_per_beat = app.arrangement_view.px_per_beat;
    let scroll_x = app.arrangement_view.scroll_x;
    let view_w = app.arrangement_view.width();
    let current_beat = app.current_playhead_beat();
    let playhead_x = app.arrangement_view.beat_to_local_x(current_beat);

    let selected_id = app.project.selected_track;
    let selected_clip = app.project.selected_clip;
    let selected_clips = &app.selected_clips;
    let time_selection = app.time_selection;
    let grid = app.arrangement_grid;
    let grid_step = app.arrangement_grid_step();
    let grid_line_step = grid.line_step_beats(px_per_beat, bpb);
    let plugins = &app.scanned_plugins;

    let renaming_arr = app
        .renaming_track
        .as_ref()
        .filter(|r| r.location == RenameLocation::Arrangement)
        .map(|r| (r.track_id, r.input.clone()));

    let lane_view = LaneView {
        bpm,
        beats_per_bar: bpb,
        grid_line_step,
        px_per_beat,
        scroll_x,
        view_w,
        current_beat,
    };
    let mut track_rows: Vec<AnyElement> = Vec::with_capacity(app.project.tracks.len());
    for (idx, track) in app.project.tracks.iter().enumerate() {
        let rename_input = renaming_arr
            .as_ref()
            .filter(|(id, _)| *id == track.id)
            .map(|(_, input)| input);
        let active_rec = app.recording.as_ref().and_then(|s| s.tracks.get(&track.id));
        let choosers = track
            .automation_expanded
            .then(|| render_track_automation_choosers(app, track, cx));
        track_rows.push(render_user_track_row(
            track,
            idx + 1,
            selected_id,
            selected_clip,
            selected_clips,
            time_selection,
            active_rec,
            current_beat,
            bpm,
            bpb,
            grid_line_step,
            px_per_beat,
            scroll_x,
            view_w,
            rename_input,
            plugins,
            choosers,
            cx,
        ).into_any_element());
        if track.automation_expanded {
            for lane in &track.automation {
                track_rows.push(render_automation_lane(app, track, lane, lane_view, cx));
            }
        }
    }

    let mut return_rows = Vec::with_capacity(app.project.returns.len());
    for ret in &app.project.returns {
        let rename_input = renaming_arr
            .as_ref()
            .filter(|(id, _)| *id == ret.id)
            .map(|(_, input)| input);
        return_rows.push(render_bus_track_row(
            ret,
            RETURN_ROW_H,
            selected_id,
            rename_input,
            plugins,
            cx,
        ));
    }

    let master_row = render_bus_track_row(
        &app.project.master,
        MASTER_ROW_H,
        selected_id,
        None,
        plugins,
        cx,
    );

    let is_panning = matches!(
        app.drag_state,
        Some(DragState::PanViewport {
            panel: ActivePanel::Arrangement,
            ..
        })
    );
    let is_scrubbing = matches!(
        app.drag_state,
        Some(DragState::ScrubPlayhead {
            panel: ActivePanel::Arrangement,
            ..
        })
    );
    let lane_bounds_cell = app.arrangement_view.bounds.clone();
    let tracks_bounds_cell = app.arrangement_tracks_bounds.clone();
    let marquee_rect = match app.drag_state {
        Some(DragState::MarqueeSelectClips {
            start_content_x,
            start_content_y,
            current_window_x,
            current_window_y,
            has_dragged: true,
            ..
        }) => {
            let tracks_b = app.arrangement_tracks_bounds.get();
            let tracks_h = f32::from(tracks_b.size.height);
            let scroll_y = app.arrangement_scroll_y();
            let x0 = start_content_x - scroll_x;
            let x1 = app.arrangement_view.local_x(current_window_x);
            let y0 = start_content_y - scroll_y;
            let y1 = f32::from(current_window_y - tracks_b.origin.y);
            let left = x0.min(x1).clamp(0.0, view_w);
            let right = x0.max(x1).clamp(0.0, view_w);
            let top = y0.min(y1).clamp(0.0, tracks_h.max(0.0));
            let bottom = y0.max(y1).clamp(0.0, tracks_h.max(0.0));
            let w = right - left;
            let h = bottom - top;
            if w > 0.5 && h > 0.5 {
                Some((left, top, w, h))
            } else {
                None
            }
        }
        _ => None,
    };

    div()
        .id("daw-arrangement-panel")
        .size_full()
        .bg(rgb(p.bg_panel))
        .flex()
        .flex_col()
        .overflow_hidden()
        .when(is_panning, |el| el.cursor_grabbing())
        .when(is_scrubbing, |el| el.cursor_ew_resize())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                this.active_panel = ActivePanel::Arrangement;
                if is_pan_mod(&ev.modifiers) {
                    cx.stop_propagation();
                    this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                }
            }),
        )
        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
            this.handle_viewport_scroll(ActivePanel::Arrangement, ev, cx);
        }))
        // 0. Arrangement Toolbar (reusable Snap Grid selector)
        .child(render_arrangement_toolbar(grid, grid_step, bpb, cx))
        // 1–3. Time Ruler + Scrollable Tracks + Returns & Master, overlaid with one continuous playhead line
        .child(
            div()
                .relative()
                .flex_1()
                .w_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                // 1. Time Ruler Row
                .child(render_time_ruler(
                    bpm,
                    bpb,
                    px_per_beat,
                    scroll_x,
                    view_w,
                    is_scrubbing,
                    lane_bounds_cell,
                    cx,
                ))
                // 2. Scrollable User Tracks (Audio & MIDI) + Marquee Selection Overlay
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .w_full()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(
                            canvas(
                                move |bounds, _w, _cx| {
                                    tracks_bounds_cell.set(bounds);
                                },
                                |_bounds, _, _w, _cx| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            div()
                                .id("arrangement-tracks-scroll")
                                .relative()
                                .track_scroll(&app.arrangement_view.vscroll)
                                .flex_1()
                                .w_full()
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                                        this.active_panel = ActivePanel::Arrangement;
                                        if is_pan_mod(&ev.modifiers) {
                                            cx.stop_propagation();
                                            this.start_pan(
                                                ActivePanel::Arrangement,
                                                ev.position,
                                                true,
                                                cx,
                                            );
                                            return;
                                        }
                                        let lx = this.arrangement_view.local_x(ev.position.x);
                                        if lx >= 0.0 && lx <= this.arrangement_view.width() {
                                            cx.stop_propagation();
                                            this.start_marquee_select_clips(
                                                None,
                                                ev.position,
                                                ev.modifiers.shift,
                                                cx,
                                            );
                                        } else {
                                            this.clear_time_selection(cx);
                                        }
                                    }),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
                                            this.handle_viewport_scroll(
                                                ActivePanel::Arrangement,
                                                ev,
                                                cx,
                                            );
                                        }))
                                        .children(track_rows),
                                ),
                        )
                        .when_some(marquee_rect, |el, (mx, my, mw, mh)| {
                            el.child(
                                div()
                                    .absolute()
                                    .left(px(mx))
                                    .top(px(my))
                                    .w(px(mw))
                                    .h(px(mh))
                                    .bg(rgba(0x7CB8FF33))
                                    .border_1()
                                    .border_color(rgb(0x7CB8FF)),
                            )
                        }),
                )
                // 3. Bottom-Anchored Returns + Master Section (pinned, never scrolled out)
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .border_t_2()
                        .border_color(rgb(p.border_strong))
                        .bg(rgb(p.bg_dark))
                        .flex()
                        .flex_col()
                        .children(return_rows)
                        .child(master_row),
                )
                // 4. Single continuous playhead line spanning Time Ruler -> Tracks -> Empty area -> Returns -> Master
                .when(playhead_x >= -2.0, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .right(px(HEADER_WIDTH))
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(px(playhead_x))
                                    .w(px(1.5))
                                    .bg(rgb(p.accent)),
                            ),
                    )
                }),
        )
}

fn render_arrangement_toolbar<H: PluginHost + Send + Sync + 'static>(
    grid: GridSettings,
    grid_step: f64,
    beats_per_bar: u32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let app_snap = cx.entity().downgrade();
    div()
        .flex_none()
        .h(px(24.0))
        .w_full()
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
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text_primary))
                .child("Arrangement"),
        )
        .child(
            GridSelect::new("arr-grid", grid, grid_step, beats_per_bar).on_change(
                move |next, _w, cx| {
                    let _ = app_snap.update(cx, |this, cx| {
                        this.active_panel = ActivePanel::Arrangement;
                        this.set_arrangement_grid(next, cx);
                    });
                },
            ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_time_ruler<H: PluginHost + Send + Sync + 'static>(
    bpm: f64,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    is_scrubbing: bool,
    lane_bounds_cell: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let bpb = beats_per_bar as f32;
    let px_per_bar = px_per_beat * bpb;
    // Choose bar step so MM:SS.mmm labels never collide (~95px minimum spacing)
    let mut bar_step = 1usize;
    while (bar_step as f32) * px_per_bar < 95.0 {
        bar_step *= 2;
    }

    let first_bar = ((scroll_x / px_per_bar).floor().max(0.0) as usize / bar_step) * bar_step;
    let visible_bars = ((view_w + 160.0) / px_per_bar).ceil() as usize + bar_step;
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
        .bg(rgb(p.bg_dark))
        .border_b_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        // Left Time Ruler area (click & drag to scrub playhead)
        .child(
            div()
                .id("arrangement-time-ruler")
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .cursor_pointer()
                .when(is_scrubbing, |el| el.cursor_ew_resize())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            cx.stop_propagation();
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        cx.stop_propagation();
                        this.clear_time_selection(cx);
                        this.start_scrub(ActivePanel::Arrangement, 0.0, ev.position.x, cx);
                    }),
                )
                .child(
                    canvas(
                        move |bounds, _w, _cx| {
                            lane_bounds_cell.set(bounds);
                        },
                        |_bounds, _, _w, _cx| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .children(ticks.into_iter().map(|(bar_num, x, time_str)| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(x))
                        .pl(px(4.0))
                        .border_l_1()
                        .border_color(rgb(p.border_strong))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text_primary))
                                .child(format!("{bar_num}")),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(rgb(p.text_muted))
                                .child(time_str),
                        )
                })),
        )
        // Right 220px header column cap
        .child(
            div()
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .px(px(8.0))
                .bg(rgb(p.bg_dark))
                .border_l_1()
                .border_color(rgb(p.border_strong))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text_muted))
                        .child("TRACKS"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .child(
                            TogglePill::new("btn-quick-add-audio", "+Audio", false)
                                .inactive_bg(p.bg_surface)
                                .height(16.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.add_track(TrackKind::Audio, cx);
                                })),
                        )
                        .child(
                            TogglePill::new("btn-quick-add-midi", "+MIDI", false)
                                .inactive_bg(p.bg_surface)
                                .height(16.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.add_track(TrackKind::Midi, cx);
                                })),
                        ),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_user_track_row<H: PluginHost + Send + Sync + 'static>(
    track: &Track,
    track_number: usize,
    selected_id: TrackId,
    selected_clip: Option<(TrackId, ClipId)>,
    selected_clips: &BTreeSet<(TrackId, ClipId)>,
    time_selection: Option<TimeSelection>,
    active_recording: Option<&ActiveTrackRecording>,
    current_beat: f64,
    bpm: f64,
    beats_per_bar: u32,
    grid_line_step: f64,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    rename_input: Option<&Entity<InputState>>,
    plugins: &Arc<[PluginDescriptor]>,
    automation_choosers: Option<AnyElement>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let track_id = track.id;
    let track_kind = track.kind;
    let row_h = track_main_height(track);
    let expanded = track.automation_expanded;
    let has_lanes = !track.automation.is_empty();
    let is_selected = track_id == selected_id;
    let plugins_hdr = Arc::clone(plugins);
    let app_lane = cx.entity().downgrade();
    let app_hdr = cx.entity().downgrade();

    let mut clip_els = Vec::with_capacity(track.clips.len());
    for clip in &track.clips {
        // Horizontal viewport culling: skip offscreen clips before constructing GPUI elements.
        let clip_x = (clip.start_beat as f32) * px_per_beat - scroll_x;
        let clip_w = ((clip.length_beats.max(0.01) as f32) * px_per_beat).max(4.0);
        if clip_x + clip_w < -24.0 || clip_x > view_w + 24.0 {
            continue;
        }
        let is_clip_selected = selected_clips.contains(&(track_id, clip.id))
            || selected_clip == Some((track_id, clip.id));
        clip_els.push(render_clip(
            track_id,
            clip.clone(),
            is_clip_selected,
            row_h,
            bpm,
            px_per_beat,
            scroll_x,
            view_w,
            cx,
        ));
    }

    let track_time_sel = time_selection.filter(|s| s.track_id == track_id && s.lane.is_none());
    let live_rec_el = active_recording.and_then(|rec| {
        render_live_recording_clip(
            rec,
            &track.name,
            current_beat,
            bpm,
            px_per_beat,
            scroll_x,
            view_w,
        )
    });

    div()
        .id(("arr-track-row", track_id.0))
        .flex_none()
        .h(px(row_h))
        .w_full()
        .border_b_1()
        .border_color(rgb(p.border))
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
                    rgb(p.bg_selected_lane)
                } else {
                    rgb(p.bg_lane)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::Arrangement;
                        this.last_rename_location = RenameLocation::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.start_marquee_select_clips(
                            Some(track_id),
                            ev.position,
                            ev.modifiers.shift,
                            cx,
                        );
                    }),
                )
                // Cross-platform OS file drag-and-drop (macOS, Windows, Linux)
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style
                        .border_2()
                        .border_color(rgb(p.accent))
                        .bg(rgb(0x2D333E))
                })
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    let lx = this.arrangement_view.local_x(window.mouse_position().x);
                    let raw_beat = this.arrangement_view.beat_at_local_x(lx);
                    let snapped_beat =
                        DawApp::<H>::snap_beat(raw_beat, this.arrangement_snap_beats());
                    this.import_dropped_files(track_id, paths.paths().to_vec(), snapped_beat, cx);
                }))
                .context_menu(move |menu, _window, cx| {
                    let has_clip_automation = app_lane
                        .upgrade()
                        .is_some_and(|app| app.read(cx).clipboard_has_clip_automation());
                    let a_paste_bare = app_lane.clone();
                    let a_split = app_lane.clone();
                    let a_join = app_lane.clone();
                    let a_copy = app_lane.clone();
                    let a_paste = app_lane.clone();
                    let a_dup = app_lane.clone();
                    let a_del_sel = app_lane.clone();
                    let a_clip = app_lane.clone();
                    let a_midi_file = app_lane.clone();
                    let a_audio = app_lane.clone();
                    let a_midi = app_lane.clone();
                    let a_ret = app_lane.clone();
                    let a_rename = app_lane.clone();
                    let a_del = app_lane.clone();

                    let menu = menu
                        .item(PopupMenuItem::new("Split Clip").on_click(move |_, _w, cx| {
                            let _ = a_split.update(cx, |this, cx| this.split_at_selection(cx));
                        }))
                        .item(PopupMenuItem::new("Join Clips").on_click(move |_, _w, cx| {
                            let _ = a_join.update(cx, |this, cx| this.join_selection(cx));
                        }))
                        .separator()
                        .item(PopupMenuItem::new("Copy").on_click(move |_, _w, cx| {
                            let _ = a_copy.update(cx, |this, cx| this.copy_selection(cx));
                        }))
                        .item(PopupMenuItem::new("Paste").on_click(move |_, _w, cx| {
                            let _ = a_paste.update(cx, |this, cx| this.paste_selection(cx));
                        }))
                        .when(has_clip_automation, |menu| {
                            menu.item(PopupMenuItem::new("Paste Without Automation").on_click(
                                move |_, _w, cx| {
                                    let _ = a_paste_bare.update(cx, |this, cx| {
                                        this.paste_selection_without_automation(cx)
                                    });
                                },
                            ))
                        })
                        .item(PopupMenuItem::new("Duplicate").on_click(move |_, _w, cx| {
                            let _ = a_dup.update(cx, |this, cx| this.duplicate_selection(cx));
                        }))
                        .item(PopupMenuItem::new("Delete").on_click(move |_, _w, cx| {
                            let _ = a_del_sel.update(cx, |this, cx| this.delete_selection(cx));
                        }))
                        .separator();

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
                        TrackKind::Midi => menu
                            .item(PopupMenuItem::new("Add MIDI Clip (4 Bars)").on_click(
                                move |_, _w, cx| {
                                    let _ = a_clip.update(cx, |this, cx| {
                                        this.add_midi_clip(track_id, 0.0, cx);
                                    });
                                },
                            ))
                            .item(PopupMenuItem::new("Import MIDI File...").on_click(
                                move |_, _w, cx| {
                                    let _ = a_midi_file.update(cx, |this, cx| {
                                        this.add_midi_clip_dialog(track_id, 0.0, cx);
                                    });
                                },
                            )),
                        _ => menu,
                    };

                    m.separator()
                        .item(
                            PopupMenuItem::new("Add Audio Track").on_click(move |_, _w, cx| {
                                let _ = a_audio
                                    .update(cx, |this, cx| this.add_track(TrackKind::Audio, cx));
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Add MIDI Track").on_click(move |_, _w, cx| {
                                let _ = a_midi
                                    .update(cx, |this, cx| this.add_track(TrackKind::Midi, cx));
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Add Return Track").on_click(move |_, _w, cx| {
                                let _ = a_ret
                                    .update(cx, |this, cx| this.add_track(TrackKind::Return, cx));
                            }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new("Rename Track").on_click(move |_, _w, cx| {
                                let _ = a_rename.update(cx, |this, cx| {
                                    this.request_rename_track(
                                        track_id,
                                        RenameLocation::Arrangement,
                                        cx,
                                    );
                                });
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Delete Track").on_click(move |_, _w, cx| {
                                let _ = a_del.update(cx, |this, cx| {
                                    this.delete_track(track_id, cx);
                                });
                            }),
                        )
                })
                // Zebra bar columns + bar/beat/sub grid lines (shared timeline painter;
                // the lane's own bg is the base so drag-over styling still applies)
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            paint_timeline_grid(
                                window,
                                bounds,
                                None,
                                px_per_beat,
                                beats_per_bar,
                                scroll_x,
                                grid_line_step,
                                &p,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                // Clips on this lane
                .children(clip_els)
                // Live red recording clip overlay (Ableton Live style)
                .when_some(live_rec_el, |el, rec_el| el.child(rec_el))
                // Active time-range selection or thin snapped highlight line
                .when_some(track_time_sel, |el, sel| {
                    if sel.is_range() {
                        let x0 = (sel.start() as f32) * px_per_beat - scroll_x;
                        let x1 = (sel.end() as f32) * px_per_beat - scroll_x;
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px(x0))
                                .w(px((x1 - x0).max(2.0)))
                                .bg(rgba(0x7CB8FF40))
                                .border_l_1()
                                .border_r_1()
                                .border_color(rgb(0xA8D4FF)),
                        )
                    } else {
                        let hx = (sel.start() as f32) * px_per_beat - scroll_x;
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px(hx))
                                .w(px(1.5))
                                .bg(rgb(0xFFFFFF)),
                        )
                    }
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
                    rgb(p.bg_selected)
                } else {
                    rgb(p.bg_surface)
                })
                .border_l_1()
                .border_color(rgb(p.border_strong))
                .flex()
                .flex_row()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            cx.stop_propagation();
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.clear_time_selection(cx);
                        this.select_track_in(track_id, RenameLocation::Arrangement, cx);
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
                .drag_over::<DraggedTrack>(move |style, _, _, _| {
                    style.border_t_2().border_color(rgb(p.accent))
                })
                .on_drop(cx.listener(move |this, dragged: &DraggedTrack, _w, cx| {
                    this.reorder_track_by_id(dragged.track_id, track_id, cx);
                }))
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.border_2().border_color(rgb(p.accent))
                })
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, _w, cx| {
                    this.import_dropped_files(track_id, paths.paths().to_vec(), 0.0, cx);
                }))
                .context_menu(move |menu, window, cx| {
                    let a1 = app_hdr.clone();
                    let a2 = app_hdr.clone();
                    let a3 = app_hdr.clone();
                    let a_rename = app_hdr.clone();
                    let a_dup = app_hdr.clone();
                    let a4 = app_hdr.clone();
                    let m = menu
                        .item(
                            PopupMenuItem::new("Rename Track").on_click(move |_, _w, cx| {
                                let _ = a_rename.update(cx, |this, cx| {
                                    this.request_rename_track(
                                        track_id,
                                        RenameLocation::Arrangement,
                                        cx,
                                    );
                                });
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Duplicate Track").on_click(move |_, _w, cx| {
                                let _ = a_dup.update(cx, |this, cx| {
                                    this.duplicate_track(track_id, cx);
                                });
                            }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new("Add Audio Track").on_click(move |_, _w, cx| {
                                let _ =
                                    a1.update(cx, |this, cx| this.add_track(TrackKind::Audio, cx));
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Add MIDI Track").on_click(move |_, _w, cx| {
                                let _ =
                                    a2.update(cx, |this, cx| this.add_track(TrackKind::Midi, cx));
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Add Return Track").on_click(move |_, _w, cx| {
                                let _ =
                                    a3.update(cx, |this, cx| this.add_track(TrackKind::Return, cx));
                            }),
                        )
                        .separator();
                    let m = append_track_plugin_submenus(
                        m,
                        track_id,
                        &plugins_hdr,
                        app_hdr.clone(),
                        window,
                        cx,
                    );
                    m.separator()
                        .item(
                            PopupMenuItem::new("Delete Track").on_click(move |_, _w, cx| {
                                let _ = a4.update(cx, |this, cx| this.delete_track(track_id, cx));
                            }),
                        )
                })
                // Left colored strip
                .child(
                    div()
                        .flex_none()
                        .w(px(5.0))
                        .h_full()
                        .bg(track_rgb(track.color)),
                )
                // Header body: top row (name + kind badge), bottom row (M / S + horizontal volume slider)
                .child(
                    div()
                        .flex_1()
                        .px(px(7.0))
                        .py(px(5.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(4.0))
                                // Fold arrow: unfold to reveal automation choosers + lanes
                                .child(
                                    div()
                                        .id(("arr-fold", track_id.0))
                                        .flex_none()
                                        .size(px(14.0))
                                        .rounded(px(2.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgb(p.bg_elevated)))
                                        .text_size(px(9.0))
                                        .text_color(if has_lanes {
                                            rgb(0xFF5A5A)
                                        } else {
                                            rgb(p.text_muted)
                                        })
                                        .child(if expanded { "▼" } else { "▶" })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _w, cx| {
                                                cx.stop_propagation();
                                                this.toggle_track_automation_expanded(
                                                    track_id, cx,
                                                );
                                            }),
                                        ),
                                )
                                .child(if let Some(input) = rename_input {
                                    inline_rename_input(
                                        ("arr-rename-input", track_id.0),
                                        input,
                                        18.0,
                                        11.5,
                                        14.0,
                                        false,
                                        cx,
                                    )
                                    .into_any_element()
                                } else {
                                    div()
                                        .id(("arr-track-name", track_id.0))
                                        .flex_1()
                                        .min_w_0()
                                        .h(px(18.0))
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .line_height(px(14.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(p.text_primary))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |this, ev: &MouseDownEvent, window, cx| {
                                                    if ev.click_count >= 2 {
                                                        cx.stop_propagation();
                                                        this.begin_rename_track(
                                                            track_id,
                                                            RenameLocation::Arrangement,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                },
                                            ),
                                        )
                                        .child(div().w_full().truncate().child(track.name.clone()))
                                        .into_any_element()
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(4.0))
                                        .rounded(px(2.0))
                                        .bg(rgb(p.bg_dark))
                                        .text_size(px(9.0))
                                        .text_color(rgb(p.text_muted))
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
                                // Fixed offset: controls stay put when the track unfolds.
                                .mt(px(HEADER_CONTROLS_GAP))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(3.0))
                                        .child(
                                            TogglePill::new(
                                                ("arr-mute", track_id.0),
                                                track_number.to_string(),
                                                !track.muted,
                                            )
                                            .active_bg(p.mute_active)
                                            .inactive_bg(p.mute_off)
                                            .width(22.0)
                                            .height(16.0)
                                            .on_click(
                                                cx.listener(move |this, _, _w, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_mute(track_id, cx);
                                                }),
                                            ),
                                        )
                                        .child(
                                            TogglePill::new(
                                                ("arr-solo", track_id.0),
                                                "S",
                                                track.soloed,
                                            )
                                            .active_bg(p.solo_active)
                                            .inactive_bg(p.mute_off)
                                            .width(18.0)
                                            .height(16.0)
                                            .on_click(
                                                cx.listener(
                                                    move |this, ev: &ClickEvent, _w, cx| {
                                                        cx.stop_propagation();
                                                        this.toggle_solo(
                                                            track_id,
                                                            ev.modifiers().shift,
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            ),
                                        )
                                        .child(
                                            TogglePill::new(
                                                ("arr-arm", track_id.0),
                                                "●",
                                                track.armed,
                                            )
                                            .active_bg(0xE03E3E)
                                            .inactive_bg(p.mute_off)
                                            .width(18.0)
                                            .height(16.0)
                                            .on_click(
                                                cx.listener(
                                                    move |this, ev: &ClickEvent, _w, cx| {
                                                        cx.stop_propagation();
                                                        this.toggle_armed(
                                                            track_id,
                                                            ev.modifiers().shift,
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            ),
                                        ),
                                )
                                // Horizontal volume slider
                                .child(volume_h_slider(
                                    ("arr-vol", track_id.0),
                                    track_id,
                                    track.volume,
                                    124.0,
                                    cx,
                                )),
                        )
                        // Unfolded: automation device / parameter choosers + add-lane button
                        .when_some(automation_choosers, |el, choosers| {
                            el.child(div().mt(px(8.0)).child(choosers))
                        }),
                ),
        )
}

/// Bottom-anchored Return or Master track row.
fn render_bus_track_row<H: PluginHost + Send + Sync + 'static>(
    track: &Track,
    row_height: f32,
    selected_id: TrackId,
    rename_input: Option<&Entity<InputState>>,
    plugins: &Arc<[PluginDescriptor]>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let track_id = track.id;
    let is_selected = track_id == selected_id;
    let is_master = track.kind == TrackKind::Master;
    let plugins_hdr = Arc::clone(plugins);
    let app_lane = cx.entity().downgrade();
    let app_hdr = cx.entity().downgrade();

    div()
        .id(("arr-bus-row", track_id.0))
        .flex_none()
        .h(px(row_height))
        .w_full()
        // Master is the panel's last row: no bottom rule, so it can't be
        // mistaken for the panel edge / resize divider.
        .when(!is_master, |el| el.border_b_1().border_color(rgb(p.border)))
        .flex()
        .flex_row()
        // Dimmed left lane (overlaid by the panel's single continuous playhead line)
        .child({
            let bus_lane = div()
                .id(("arr-bus-lane", track_id.0))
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
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            cx.stop_propagation();
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.clear_time_selection(cx);
                        this.select_track_in(track_id, RenameLocation::Arrangement, cx);
                    }),
                );
            if !is_master {
                bus_lane
                    .context_menu(move |menu, _w, _cx| {
                        let a_rename = app_lane.clone();
                        let a_ret = app_lane.clone();
                        let a_del = app_lane.clone();
                        menu.item(PopupMenuItem::new("Rename Return Track").on_click(
                            move |_, _w, cx| {
                                let _ = a_rename.update(cx, |this, cx| {
                                    this.request_rename_track(
                                        track_id,
                                        RenameLocation::Arrangement,
                                        cx,
                                    );
                                });
                            },
                        ))
                        .separator()
                        .item(
                            PopupMenuItem::new("Add Return Track").on_click(move |_, _w, cx| {
                                let _ = a_ret.update(cx, |this, cx| {
                                    this.add_track(TrackKind::Return, cx);
                                });
                            }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new("Delete Return Track").on_click(move |_, _w, cx| {
                                let _ = a_del.update(cx, |this, cx| {
                                    this.delete_track(track_id, cx);
                                });
                            }),
                        )
                    })
                    .into_any_element()
            } else {
                bus_lane.into_any_element()
            }
        })
        // Right-Anchored 220px Header
        .child(
            div()
                .id(("arr-bus-header", track_id.0))
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .bg(if is_selected {
                    rgb(p.bg_selected)
                } else if is_master {
                    rgb(0x25282D)
                } else {
                    rgb(p.bg_surface)
                })
                .border_l_1()
                .border_color(rgb(p.border_strong))
                .flex()
                .flex_row()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            cx.stop_propagation();
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.clear_time_selection(cx);
                        this.select_track_in(track_id, RenameLocation::Arrangement, cx);
                    }),
                )
                .context_menu(move |menu, window, cx| {
                    let a_rename = app_hdr.clone();
                    let a_ret = app_hdr.clone();
                    let a_del = app_hdr.clone();
                    let mut m = menu;
                    if !is_master {
                        m = m
                            .item(PopupMenuItem::new("Rename Return Track").on_click(
                                move |_, _w, cx| {
                                    let _ = a_rename.update(cx, |this, cx| {
                                        this.request_rename_track(
                                            track_id,
                                            RenameLocation::Arrangement,
                                            cx,
                                        );
                                    });
                                },
                            ))
                            .separator();
                    }
                    let m = m
                        .item(
                            PopupMenuItem::new("Add Return Track").on_click(move |_, _w, cx| {
                                let _ = a_ret.update(cx, |this, cx| {
                                    this.add_track(TrackKind::Return, cx);
                                });
                            }),
                        )
                        .separator();
                    let m = append_track_plugin_submenus(
                        m,
                        track_id,
                        &plugins_hdr,
                        app_hdr.clone(),
                        window,
                        cx,
                    );
                    if !is_master {
                        m.separator()
                            .item(PopupMenuItem::new("Delete Return Track").on_click(
                                move |_, _w, cx| {
                                    let _ = a_del.update(cx, |this, cx| {
                                        this.delete_track(track_id, cx);
                                    });
                                },
                            ))
                    } else {
                        m
                    }
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(5.0))
                        .h_full()
                        .bg(track_rgb(track.color)),
                )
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
                                .gap(px(4.0))
                                .child(if let Some(input) = rename_input {
                                    inline_rename_input(
                                        ("arr-bus-rename-input", track_id.0),
                                        input,
                                        16.0,
                                        11.0,
                                        13.0,
                                        false,
                                        cx,
                                    )
                                    .into_any_element()
                                } else {
                                    div()
                                        .id(("arr-bus-name", track_id.0))
                                        .flex_1()
                                        .min_w_0()
                                        .h(px(16.0))
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.0))
                                        .line_height(px(13.0))
                                        .font_weight(if is_master {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(rgb(p.text_primary))
                                        .when(!is_master, |el| {
                                            el.on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |this, ev: &MouseDownEvent, window, cx| {
                                                        if ev.click_count >= 2 {
                                                            cx.stop_propagation();
                                                            this.begin_rename_track(
                                                                track_id,
                                                                RenameLocation::Arrangement,
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    },
                                                ),
                                            )
                                        })
                                        .child(div().w_full().truncate().child(track.name.clone()))
                                        .into_any_element()
                                })
                                .when(!is_master, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(3.0))
                                            .child(
                                                TogglePill::new(
                                                    ("arr-ret-mute", track_id.0),
                                                    "M",
                                                    !track.muted,
                                                )
                                                .active_bg(p.mute_active)
                                                .inactive_bg(p.mute_off)
                                                .width(18.0)
                                                .height(14.0)
                                                .on_click(cx.listener(move |this, _, _w, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_mute(track_id, cx);
                                                })),
                                            )
                                            .child(
                                                TogglePill::new(
                                                    ("arr-ret-solo", track_id.0),
                                                    "S",
                                                    track.soloed,
                                                )
                                                .active_bg(p.solo_active)
                                                .inactive_bg(p.mute_off)
                                                .width(18.0)
                                                .height(14.0)
                                                .on_click(cx.listener(
                                                    move |this, ev: &ClickEvent, _w, cx| {
                                                        cx.stop_propagation();
                                                        this.toggle_solo(
                                                            track_id,
                                                            ev.modifiers().shift,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                            ),
                                    )
                                }),
                        )
                        .child(volume_h_slider(
                            ("arr-bus-vol", track_id.0),
                            track_id,
                            track.volume,
                            196.0,
                            cx,
                        )),
                ),
        )
}

/// Render an Audio or MIDI clip on a track's arrangement lane with loop tiling,
/// vertical repeat dividers, selection highlight, header-only drag, content time-range
/// selection, and edge-drag loop handles.
#[allow(clippy::too_many_arguments)]
fn render_clip<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip: Clip,
    is_selected: bool,
    row_h: f32,
    bpm: f64,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let clip_id = clip.id;
    let start_beat = clip.start_beat;
    let length_beats = clip.length_beats.max(0.01);
    let loop_beats = clip.loop_length_beats.max(0.01);
    let clip_x = (start_beat as f32) * px_per_beat - scroll_x;
    let clip_w = ((length_beats as f32) * px_per_beat).max(4.0);
    let loop_w = ((loop_beats as f32) * px_per_beat).max(2.0);
    let app_weak = cx.entity().downgrade();

    // Compute vertical repeat divider positions (where the clip loops).
    let repeat_count = ((length_beats / loop_beats).ceil() as usize).clamp(1, 256);
    let mut repeat_xs = Vec::new();
    for k in 1..repeat_count {
        let rx = (k as f32) * loop_w;
        if rx < clip_w - 2.0 {
            repeat_xs.push(rx);
        }
    }

    let content_el = clip_content_element(&clip, row_h, bpm, px_per_beat, scroll_x, view_w, 1.0);

    div()
        .id(("clip", clip_id.0))
        .absolute()
        .top(px(2.0))
        .bottom(px(2.0))
        .left(px(clip_x))
        .w(px(clip_w))
        .rounded(px(3.0))
        .bg(if is_selected {
            rgb(0x363B46)
        } else {
            rgb(0x2D3139)
        })
        .border_1()
        .border_color(if is_selected {
            rgb(0xF0F3F8)
        } else {
            track_rgb(clip.color)
        })
        .overflow_hidden()
        .flex()
        .flex_col()
        .context_menu(move |menu, _w, cx| {
            let has_clip_automation = app_weak
                .upgrade()
                .is_some_and(|app| app.read(cx).clipboard_has_clip_automation());
            let app_paste_bare = app_weak.clone();
            let app_split = app_weak.clone();
            let app_join = app_weak.clone();
            let app_copy = app_weak.clone();
            let app_paste = app_weak.clone();
            let app_dup = app_weak.clone();
            let app_del = app_weak.clone();
            menu.item(PopupMenuItem::new("Split Clip").on_click(move |_, _w, cx| {
                let _ = app_split.update(cx, |this, cx| {
                    if this.time_selection.is_some() {
                        this.split_at_selection(cx);
                    } else {
                        let mid = start_beat + length_beats * 0.5;
                        let snapped = DawApp::<H>::snap_beat(mid, this.arrangement_snap_beats());
                        this.split_clip_at_beat(track_id, clip_id, snapped, cx);
                    }
                });
            }))
            .item(PopupMenuItem::new("Join Clips").on_click(move |_, _w, cx| {
                let _ = app_join.update(cx, |this, cx| {
                    this.join_selection(cx);
                });
            }))
            .separator()
            .item(PopupMenuItem::new("Copy").on_click(move |_, _w, cx| {
                let _ = app_copy.update(cx, |this, cx| {
                    this.copy_selection(cx);
                });
            }))
            .item(PopupMenuItem::new("Paste").on_click(move |_, _w, cx| {
                let _ = app_paste.update(cx, |this, cx| {
                    this.paste_selection(cx);
                });
            }))
            .when(has_clip_automation, |menu| {
                menu.item(
                    PopupMenuItem::new("Paste Without Automation").on_click(move |_, _w, cx| {
                        let _ = app_paste_bare.update(cx, |this, cx| {
                            this.paste_selection_without_automation(cx);
                        });
                    }),
                )
            })
            .item(PopupMenuItem::new("Duplicate").on_click(move |_, _w, cx| {
                let _ = app_dup.update(cx, |this, cx| {
                    if this.selected_clips.contains(&(track_id, clip_id))
                        && this.selected_clips.len() > 1
                    {
                        this.duplicate_selection(cx);
                    } else {
                        this.duplicate_clips(&[(track_id, clip_id)], cx);
                    }
                });
            }))
            .separator()
            .item(PopupMenuItem::new("Delete").on_click(move |_, _w, cx| {
                let _ = app_del.update(cx, |this, cx| {
                    if this.time_selection.is_some_and(|s| s.is_range())
                        || this.selected_clips.len() > 1
                    {
                        this.delete_selection(cx);
                    } else {
                        this.remove_clip(track_id, clip_id, cx);
                    }
                });
            }))
        })
        // Clip title bar (ONLY draggable part for moving clips; Shift+Click multi-selects)
        .child(
            div()
                .id(("clip-hdr", clip_id.0))
                .flex_none()
                .h(px(15.0))
                .px(px(4.0))
                .bg(track_rgb(clip.color))
                .cursor_grab()
                .flex()
                .items_center()
                .justify_between()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        if ev.modifiers.shift {
                            this.select_clip_with_shift(track_id, clip_id, true, cx);
                            return;
                        }
                        if !this.selected_clips.contains(&(track_id, clip_id)) {
                            this.select_clip(track_id, clip_id, cx);
                        }
                        this.time_selection = None;
                        this.snapshot_selected_clips_for_drag();
                        let label = if this.selected_clips.len() > 1 {
                            "Move Clips"
                        } else {
                            "Move Clip"
                        };
                        this.begin_drag_undo(
                            label,
                            daw_core::FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat,
                            },
                        );
                        this.last_drag_autoscroll = std::time::Instant::now();
                        this.drag_state = Some(DragState::MoveClip {
                            track_id,
                            clip_id,
                            start_beat,
                            start_x: ev.position.x,
                            start_scroll_x: this.arrangement_view.scroll_x,
                            current_x: ev.position.x,
                            has_dragged: false,
                        });
                    }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.bg_dark))
                        .child(clip.name.clone()),
                ),
        )
        // Clip content (click places snapped highlight line; drag creates range selection; Shift+Click multi-selects)
        .child(
            div()
                .id(("clip-body", clip_id.0))
                .flex_1()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .cursor_text()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        if ev.modifiers.shift {
                            this.select_clip_with_shift(track_id, clip_id, true, cx);
                            return;
                        }
                        this.start_time_range_select(
                            ActivePanel::Arrangement,
                            track_id,
                            0.0,
                            ev.position.x,
                            cx,
                        );
                    }),
                )
                .child(content_el),
        )
        // Vertical loop repeat divider lines spanning the full clip height
        .children(repeat_xs.into_iter().map(|rx| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(rx))
                .w(px(1.5))
                .bg(rgba(0xFFFFFF99))
        }))
        // Left edge resize/trim handle
        .child(
            div()
                .id(("clip-edge-l", clip_id.0))
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(6.0))
                .cursor_ew_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.select_clip(track_id, clip_id, cx);
                        this.begin_drag_undo(
                            "Resize Clip",
                            daw_core::FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat,
                            },
                        );
                        let orig_offset_secs = this
                            .project
                            .clip(track_id, clip_id)
                            .and_then(|c| match &c.kind {
                                ClipKind::Audio(a) => Some(a.offset_secs),
                                _ => None,
                            })
                            .unwrap_or(0.0);
                        this.drag_state = Some(DragState::ResizeClipLeft {
                            track_id,
                            clip_id,
                            orig_start_beat: start_beat,
                            orig_length_beats: length_beats,
                            orig_offset_secs,
                            orig_loop_length_beats: loop_beats,
                            start_x: ev.position.x,
                        });
                    }),
                ),
        )
        // Right edge loop/resize handle
        .child(
            div()
                .id(("clip-edge-r", clip_id.0))
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(7.0))
                .cursor_ew_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.select_clip(track_id, clip_id, cx);
                        this.begin_drag_undo(
                            "Resize Clip",
                            daw_core::FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat,
                            },
                        );
                        this.drag_state = Some(DragState::ResizeClipRight {
                            track_id,
                            clip_id,
                            orig_start_beat: start_beat,
                            orig_length_beats: length_beats,
                            start_x: ev.position.x,
                        });
                    }),
                ),
        )
}

/// Clip body contents (looped waveform tiles or MIDI note bars) sized for a row of
/// height `row_h`; `alpha` dims the contents (automation lanes mirror clips faintly).
#[allow(clippy::too_many_arguments)]
pub fn clip_content_element(
    clip: &Clip,
    row_h: f32,
    bpm: f64,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    alpha: f32,
) -> AnyElement {
    let length_beats = clip.length_beats.max(0.01);
    let loop_beats = clip.loop_length_beats.max(0.01);
    let clip_x = (clip.start_beat as f32) * px_per_beat - scroll_x;
    let clip_w = ((length_beats as f32) * px_per_beat).max(4.0);
    let loop_w = ((loop_beats as f32) * px_per_beat).max(2.0);
    let body_h = row_h - 20.0;
    let repeat_count = ((length_beats / loop_beats).ceil() as usize).clamp(1, 256);

    match &clip.kind {
        ClipKind::Audio(audio) => {
            let buffer = Arc::clone(&audio.buffer);
            let offset_secs = audio.offset_secs;
            let px_per_sec = (px_per_beat as f64) * bpm.max(1.0) / 60.0;
            let mut wave_color: Hsla = track_rgb(clip.color).into();
            wave_color.a *= alpha;
            // Visible local X range inside the clip so offscreen portions cost 0 CPU/GPU.
            let vis_x0 = (-clip_x).max(0.0);
            let vis_x1 = (view_w - clip_x).min(clip_w);

            div()
                .relative()
                .flex_1()
                .w_full()
                .overflow_hidden()
                .child(
                    canvas(
                        move |bounds, _w, _cx| bounds,
                        move |bounds, _prepaint, window, _cx| {
                            let ox = f32::from(bounds.origin.x);
                            let oy = f32::from(bounds.origin.y);
                            let h = f32::from(bounds.size.height);
                            let bw = f32::from(bounds.size.width);
                            let draw_start = vis_x0.clamp(0.0, bw);
                            let draw_end = vis_x1.clamp(draw_start, bw);
                            if draw_end <= draw_start || h <= 1.0 {
                                return;
                            }

                            let first_tile = (draw_start / loop_w).floor().max(0.0) as usize;
                            let last_tile =
                                ((draw_end / loop_w).ceil().max(1.0) as usize).min(repeat_count);
                            for tile_idx in first_tile..last_tile {
                                let tile_left = (tile_idx as f32) * loop_w;
                                let tile_right = (tile_left + loop_w).min(draw_end);
                                let seg_x0 = (draw_start - tile_left).max(0.0);
                                let seg_x1 = (tile_right - tile_left).min(loop_w);
                                if seg_x1 <= seg_x0 {
                                    continue;
                                }
                                paint_waveform_segment(
                                    &buffer,
                                    ox + tile_left,
                                    oy,
                                    h,
                                    seg_x0,
                                    seg_x1,
                                    offset_secs,
                                    px_per_sec,
                                    wave_color,
                                    window,
                                );
                            }
                        },
                    )
                    .size_full(),
                )
                .into_any_element()
        }
        ClipKind::Midi(midi) => {
            let (min_p, max_p) = midi.notes.iter().fold((127u8, 0u8), |(lo, hi), n| {
                (lo.min(n.pitch), hi.max(n.pitch))
            });
            let span = (max_p.saturating_sub(min_p)).max(12) as f32;
            let usable_h = (body_h - 6.0).max(10.0);
            let mut note_color: Hsla = track_rgb(clip.color).into();
            note_color.a *= alpha;

            let mut note_els = Vec::new();
            for tile_idx in 0..repeat_count {
                let tile_left = (tile_idx as f32) * loop_w;
                if tile_left >= clip_w {
                    break;
                }
                for note in &midi.notes {
                    if note.start_beat >= loop_beats {
                        continue;
                    }
                    let note_end = (note.start_beat + note.duration_beats).min(loop_beats);
                    let x = tile_left + ((note.start_beat / loop_beats) as f32) * loop_w;
                    let w =
                        ((((note_end - note.start_beat) / loop_beats) as f32) * loop_w).max(3.0);
                    let norm_y = 1.0 - ((note.pitch.saturating_sub(min_p) as f32) / span);
                    let y = 2.0 + norm_y * (usable_h - 4.0);
                    note_els.push(
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .w(px(w))
                            .h(px(3.5))
                            .rounded(px(1.0))
                            .bg(note_color),
                    );
                }
            }

            div()
                .relative()
                .flex_1()
                .w_full()
                .overflow_hidden()
                .children(note_els)
                .into_any_element()
        }
    }
}

/// Live red recording clip overlay rendered in real time while recording on an armed track
/// (Ableton Live Arrangement Recording style).
fn render_live_recording_clip(
    rec: &ActiveTrackRecording,
    track_name: &str,
    current_beat: f64,
    bpm: f64,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
) -> Option<AnyElement> {
    let start_beat = rec.start_beat();
    let len_beats = (current_beat - start_beat).max(0.0);
    let x = (start_beat as f32) * px_per_beat - scroll_x;
    let w = (len_beats as f32 * px_per_beat).max(4.0);
    if x + w < -20.0 || x > view_w + 40.0 {
        return None;
    }

    let body: AnyElement = match rec {
        ActiveTrackRecording::Audio(audio) => {
            let peaks = audio.peaks.clone();
            let sr = audio.sample_rate.max(1) as f64;
            let beats_per_peak = (PEAK_BLOCK_SIZE as f64 / sr) * (bpm.max(1.0) / 60.0);
            let px_per_peak = (beats_per_peak as f32) * px_per_beat;
            canvas(
                |_bounds, _w, _cx| {},
                move |bounds, _, window, _cx| {
                    if peaks.is_empty() || px_per_peak <= 0.0 {
                        return;
                    }
                    let bw = f32::from(bounds.size.width);
                    let bh = f32::from(bounds.size.height);
                    if bw <= 1.0 || bh <= 2.0 {
                        return;
                    }
                    let mid_y = f32::from(bounds.origin.y) + bh * 0.5;
                    let half_h = (bh * 0.45).max(1.0);
                    let cols = bw.ceil() as usize;
                    let col_color = hsla(0.0, 0.85, 0.88, 0.9);
                    for col in 0..cols {
                        let p0 = ((col as f32) / px_per_peak).floor().max(0.0) as usize;
                        let p1 = (((col + 1) as f32) / px_per_peak).ceil().max(1.0) as usize;
                        if p0 >= peaks.len() {
                            break;
                        }
                        let end = p1.clamp(p0 + 1, peaks.len());
                        let mut mn = 0.0f32;
                        let mut mx = 0.0f32;
                        for &(lo, hi) in &peaks[p0..end] {
                            if lo < mn {
                                mn = lo;
                            }
                            if hi > mx {
                                mx = hi;
                            }
                        }
                        let top = mid_y - mx.clamp(0.0, 1.0) * half_h;
                        let bot = mid_y - mn.clamp(-1.0, 0.0) * half_h;
                        let h = (bot - top).max(1.0);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.origin.x + px(col as f32), px(top)),
                                size(px(1.0), px(h)),
                            ),
                            col_color,
                        ));
                    }
                },
            )
            .size_full()
            .into_any_element()
        }
        ActiveTrackRecording::Midi(midi) => {
            let mut notes = midi.completed_notes.clone();
            for &(pitch, vel, start_b) in &midi.open_notes {
                notes.push(daw_core::MidiNote {
                    pitch,
                    velocity: vel,
                    start_beat: start_b,
                    duration_beats: (len_beats - start_b).max(0.05),
                });
            }
            let min_p = notes.iter().map(|n| n.pitch).min().unwrap_or(48).min(60);
            let max_p = notes
                .iter()
                .map(|n| n.pitch)
                .max()
                .unwrap_or(72)
                .max(min_p + 12);
            let span = (max_p - min_p).max(1) as f32;
            canvas(
                |_bounds, _w, _cx| {},
                move |bounds, _, window, _cx| {
                    let bh = f32::from(bounds.size.height);
                    let note_h = (bh / (span + 2.0)).clamp(2.0, 5.0);
                    let color = hsla(0.0, 0.9, 0.9, 0.95);
                    for n in &notes {
                        let nx = (n.start_beat as f32) * px_per_beat;
                        let nw = ((n.duration_beats as f32) * px_per_beat).max(2.0);
                        let norm = (n.pitch.saturating_sub(min_p) as f32) / span;
                        let ny = (1.0 - norm) * (bh - note_h).max(0.0);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.origin.x + px(nx), bounds.origin.y + px(ny)),
                                size(px(nw), px(note_h)),
                            ),
                            color,
                        ));
                    }
                },
            )
            .size_full()
            .into_any_element()
        }
    };

    Some(
        div()
            .absolute()
            .top(px(3.0))
            .bottom(px(3.0))
            .left(px(x))
            .w(px(w))
            .rounded(px(3.0))
            .overflow_hidden()
            .bg(rgba(0xB82828CC))
            .border_1()
            .border_color(rgb(0xFF5555))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .h(px(14.0))
                    .px(px(5.0))
                    .bg(rgb(0xD93636))
                    .flex()
                    .items_center()
                    .truncate()
                    .text_size(px(9.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(format!("● {track_name} Rec")),
            )
            .child(div().flex_1().w_full().overflow_hidden().child(body))
            .into_any_element(),
    )
}
