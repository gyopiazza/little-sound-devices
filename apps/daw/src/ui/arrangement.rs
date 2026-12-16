//! Top resizable Arrangement / Tracks Panel:
//! - Time Ruler (`MM:SS.mmm` + bar ticks, click-to-seek)
//! - Vertically scrollable Audio & MIDI track rows with Left Arrangement Lanes
//!   (clips, waveform peaks, MIDI notes, drag-to-move, right-click menus)
//!   and 220px Right-Anchored Track Headers (drag-and-drop reorder, M/S, volume slider)
//! - Bottom-anchored Return tracks + Master track pinned at the bottom.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use daw_core::{
    AudioBuffer, ClipId, ClipKind, PEAK_BLOCK_SIZE, PluginDescriptor, PluginHost, Project,
    SharedNotes, Track, TrackColor, TrackId, TrackKind, format_mm_ss_mmm, return_track_letter,
};
use daw_host::OverlayRect;
use daw_ui::{
    GridSelect, GridSettings, TogglePill, is_pan_mod, is_primary_mod, paint_down_marker_triangle,
    paint_midi_clip_preview, paint_region_marker_triangle, paint_text_cached, paint_timeline_grid,
    paint_waveform_segment, shape_line_cached, track_rgb,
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
/// Main row height of a collapsed track (name only, clips drawn as a thin strip).
pub const COLLAPSED_TRACK_ROW_H: f32 = 24.0;
/// Upper bound for a user-resized track row.
pub const MAX_TRACK_ROW_H: f32 = 360.0;
/// Grab height of the resize handle on a track header's bottom border.
const TRACK_RESIZE_HANDLE_H: f32 = 5.0;
/// Height of one automation lane below an unfolded track.
pub const AUTOMATION_LANE_H: f32 = 64.0;

pub const RETURN_ROW_H: f32 = 40.0;
pub const EXPANDED_RETURN_ROW_H: f32 = 92.0;
pub const MASTER_ROW_H: f32 = 44.0;
pub const EXPANDED_MASTER_ROW_H: f32 = 96.0;
pub const RETURN_DIVIDER_H: f32 = 2.0;

/// Height of a track's main row (User, Return, or Master).
#[inline]
pub fn track_main_height(track: &Track) -> f32 {
    match track.kind {
        TrackKind::Return => {
            if track.automation_expanded {
                EXPANDED_RETURN_ROW_H
            } else {
                RETURN_ROW_H
            }
        }
        TrackKind::Master => {
            if track.automation_expanded {
                EXPANDED_MASTER_ROW_H
            } else {
                MASTER_ROW_H
            }
        }
        TrackKind::Audio | TrackKind::Midi => {
            if track.collapsed {
                return COLLAPSED_TRACK_ROW_H;
            }
            let h = clamp_track_row_height(track.height.unwrap_or(TRACK_ROW_H));
            if track.automation_expanded {
                h.max(EXPANDED_TRACK_ROW_H)
            } else {
                h
            }
        }
    }
}

/// Clamp a user-resized (uncollapsed) Audio / MIDI row height to its allowed range.
#[inline]
pub fn clamp_track_row_height(h: f32) -> f32 {
    h.clamp(TRACK_ROW_H, MAX_TRACK_ROW_H)
}

/// Resize an Audio / MIDI track's main row to `target_h`. With `allow_collapse`, a target
/// below the midpoint between the collapsed and default heights collapses the track;
/// otherwise it uncollapses and takes the clamped height. Returns whether anything changed.
pub fn apply_track_row_height(track: &mut Track, target_h: f32, allow_collapse: bool) -> bool {
    let (collapsed, height) =
        if allow_collapse && target_h < (COLLAPSED_TRACK_ROW_H + TRACK_ROW_H) * 0.5 {
            (true, track.height)
        } else {
            (false, Some(clamp_track_row_height(target_h)))
        };
    let changed = collapsed != track.collapsed || height != track.height;
    track.collapsed = collapsed;
    track.height = height;
    changed
}

/// Uniform Audio / MIDI row height that fits every user track (uncollapsed, with their
/// unfolded automation lanes) plus Returns and Master into `view_h`.
pub fn optimized_track_row_height(project: &Project, view_h: f32) -> Option<f32> {
    if project.tracks.is_empty() || view_h <= 1.0 {
        return None;
    }
    let lanes_h: f32 = project
        .tracks
        .iter()
        .filter(|t| t.automation_expanded)
        .map(|t| t.automation.len() as f32 * AUTOMATION_LANE_H)
        .sum();
    let buses_h: f32 = project.returns.iter().map(track_total_height).sum::<f32>()
        + track_total_height(&project.master);
    let free_h = view_h - RETURN_DIVIDER_H - buses_h - lanes_h;
    Some(clamp_track_row_height(
        (free_h / project.tracks.len() as f32).floor(),
    ))
}

/// Total vertical space of a track: main row plus visible automation lanes.
#[inline]
pub fn track_total_height(track: &Track) -> f32 {
    let main = track_main_height(track);
    if track.automation_lanes_visible() {
        main + track.automation.len() as f32 * AUTOMATION_LANE_H
    } else {
        main
    }
}
const RULER_H: f32 = 24.0;
const SCRUB_AREA_H: f32 = 16.0;
const LOOP_LANE_H: f32 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrHoverZone {
    Title,
    ResizeLeft,
    ResizeRight,
    Body,
}

#[derive(Debug, Clone, Copy)]
struct ClipLaneHit {
    clip_id: ClipId,
    start_beat: f64,
    length_beats: f64,
    loop_length_beats: f64,
    zone: ArrHoverZone,
}

pub struct PaintClipItem {
    pub name: SharedString,
    pub color: TrackColor,
    pub start_beat: f64,
    pub length_beats: f64,
    pub loop_length_beats: f64,
    pub is_selected: bool,
    pub is_hovered: bool,
    pub kind: PaintClipKind,
}

pub enum PaintClipKind {
    Audio {
        buffer: Arc<AudioBuffer>,
        offset_secs: f64,
    },
    Midi(SharedNotes),
}

#[allow(clippy::too_many_arguments)]
pub fn collect_visible_paint_clips(
    track: &Track,
    track_id: TrackId,
    selected_clip: Option<(TrackId, ClipId)>,
    selected_clips: &BTreeSet<(TrackId, ClipId)>,
    hovered_clip: Option<(TrackId, ClipId)>,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    include_names: bool,
) -> Vec<PaintClipItem> {
    let eff_w = if view_w > 1.0 { view_w } else { 1800.0 };
    let mut out = Vec::new();
    for clip in &track.clips {
        let clip_x = (clip.start_beat as f32) * px_per_beat - scroll_x;
        let clip_w = ((clip.length_beats.max(0.01) as f32) * px_per_beat).max(4.0);
        if clip_x + clip_w < -24.0 || clip_x > eff_w + 24.0 {
            continue;
        }
        let is_selected = selected_clips.contains(&(track_id, clip.id))
            || selected_clip == Some((track_id, clip.id));
        let is_hovered = hovered_clip == Some((track_id, clip.id));
        let kind = match &clip.kind {
            ClipKind::Audio(audio) => PaintClipKind::Audio {
                buffer: Arc::clone(&audio.buffer),
                offset_secs: audio.offset_secs,
            },
            ClipKind::Midi(midi) => PaintClipKind::Midi(midi.notes.clone()),
        };
        let name = if include_names && clip_w > 18.0 {
            clip.name.clone().into()
        } else {
            SharedString::default()
        };
        out.push(PaintClipItem {
            name,
            color: clip.color,
            start_beat: clip.start_beat,
            length_beats: clip.length_beats,
            loop_length_beats: clip.loop_length_beats,
            is_selected,
            is_hovered,
            kind,
        });
    }
    out
}

/// Paint all horizontally visible clips for a track inside a single canvas.
#[allow(clippy::too_many_arguments)]
pub fn paint_track_clips_in_canvas(
    clips: &[PaintClipItem],
    bounds: Bounds<Pixels>,
    bpm: f64,
    px_per_beat: f32,
    scroll_x: f32,
    dimmed: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if clips.is_empty() || px_per_beat <= 0.0 {
        return;
    }
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw <= 1.0 || bh <= 4.0 {
        return;
    }
    let p = PALETTE;
    let top_pad = 2.0f32;
    let clip_h = (bh - top_pad * 2.0).max(4.0);
    let hdr_h = if dimmed { 0.0 } else { 15.0f32.min(clip_h * 0.5) };
    let body_top = oy + top_pad + hdr_h;
    let body_h = (clip_h - hdr_h).max(2.0);
    let lane_vis_start_beat = (scroll_x / px_per_beat).max(0.0) as f64;
    let lane_vis_end_beat = ((scroll_x + bw) / px_per_beat).max(0.0) as f64;

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for clip in clips {
            let clip_x_local = (clip.start_beat as f32) * px_per_beat - scroll_x;
            let clip_w = ((clip.length_beats.max(0.01) as f32) * px_per_beat).max(4.0);
            let vis_x0 = (-clip_x_local).max(0.0);
            let vis_x1 = (bw - clip_x_local).min(clip_w);
            if vis_x1 <= vis_x0 {
                continue;
            }

            let clip_bounds = Bounds::new(
                point(px(ox + clip_x_local), px(oy + top_pad)),
                size(px(clip_w), px(clip_h)),
            );

            let (bg, border): (Hsla, Hsla) = if dimmed {
                let mut b: Hsla = track_rgb(clip.color).into();
                b.a = 0.10;
                let mut bd: Hsla = track_rgb(clip.color).into();
                bd.a = 0.35;
                (b, bd)
            } else {
                let b = if clip.is_selected {
                    rgb(0x363B46).into()
                } else {
                    rgb(0x2D3139).into()
                };
                let bd = if clip.is_selected {
                    rgb(0xF0F3F8).into()
                } else if clip.is_hovered {
                    rgb(0xB4C0D0).into()
                } else {
                    track_rgb(clip.color).into()
                };
                (b, bd)
            };

            let mut q = fill(clip_bounds, bg);
            q.corner_radii = Corners::all(px(if dimmed { 2.0 } else { 3.0 }));
            q.border_widths = Edges::all(px(1.0));
            q.border_color = border;
            window.paint_quad(q);

            if !dimmed && hdr_h > 2.0 {
                let hdr_bounds = Bounds::new(clip_bounds.origin, size(px(clip_w), px(hdr_h)));
                window.paint_quad(fill(hdr_bounds, track_rgb(clip.color)));
                if !clip.name.is_empty() && clip_w > 18.0 {
                    let mask_left = (ox + clip_x_local + 4.0).max(ox);
                    let mask_right = (ox + clip_x_local + clip_w - 4.0).min(ox + bw);
                    let mask_w = (mask_right - mask_left).max(0.0);
                    if mask_w > 4.0 {
                        let title_mask = Bounds::new(
                            point(px(mask_left), px(oy + top_pad)),
                            size(px(mask_w), px(hdr_h)),
                        );
                        window.with_content_mask(Some(ContentMask { bounds: title_mask }), |window| {
                            paint_text_cached(
                                window,
                                cx,
                                &clip.name,
                                9.5,
                                p.bg_dark,
                                rgb(p.bg_dark).into(),
                                point(px(ox + clip_x_local + 4.0), px(oy + top_pad + 1.5)),
                                hdr_h,
                                TextAlign::Left,
                                None,
                            );
                        });
                    }
                }
            }

            let loop_beats = clip.loop_length_beats.max(0.01);
            let loop_w = ((loop_beats as f32) * px_per_beat).max(2.0);
            let repeat_count =
                ((clip.length_beats.max(0.01) / loop_beats).ceil() as usize).clamp(1, 100_000);
            let first_tile = (vis_x0 / loop_w).floor().max(0.0) as usize;
            let last_tile = ((vis_x1 / loop_w).ceil().max(1.0) as usize).min(repeat_count);

            let alpha = if dimmed { 0.38 } else { 1.0 };
            let mut wave_color: Hsla = track_rgb(clip.color).into();
            wave_color.a *= alpha;

            match &clip.kind {
                PaintClipKind::Audio {
                    buffer,
                    offset_secs,
                } => {
                    let px_per_sec = (px_per_beat as f64) * bpm.max(1.0) / 60.0;
                    for tile_idx in first_tile..last_tile {
                        let tile_left = (tile_idx as f32) * loop_w;
                        let tile_right = (tile_left + loop_w).min(vis_x1);
                        let seg_x0 = (vis_x0 - tile_left).max(0.0);
                        let seg_x1 = (tile_right - tile_left).min(loop_w);
                        if seg_x1 <= seg_x0 {
                            continue;
                        }
                        paint_waveform_segment(
                            buffer,
                            ox + clip_x_local + tile_left,
                            body_top,
                            body_h,
                            seg_x0,
                            seg_x1,
                            *offset_secs,
                            px_per_sec,
                            wave_color,
                            window,
                        );
                    }
                }
                PaintClipKind::Midi(notes) => {
                    let clip_end = clip.start_beat + clip.length_beats;
                    let vis_s = lane_vis_start_beat.max(clip.start_beat);
                    let vis_e = lane_vis_end_beat.min(clip_end);
                    if vis_e > vis_s && body_h > 4.0 {
                        let midi_bounds = Bounds::new(
                            point(px(ox + clip_x_local), px(body_top + 2.0)),
                            size(px(clip_w), px((body_h - 4.0).max(2.0))),
                        );
                        paint_midi_clip_preview(
                            notes,
                            midi_bounds,
                            clip.start_beat,
                            clip.length_beats,
                            loop_beats,
                            px_per_beat,
                            vis_s,
                            vis_e,
                            wave_color,
                            window,
                        );
                    }
                }
            }

            // Loop repeat divider lines (strictly culled to visible span)
            let div_color = rgba(if dimmed { 0xFFFFFF44 } else { 0xFFFFFF99 });
            for k in first_tile.max(1)..last_tile {
                let rx = (k as f32) * loop_w;
                if rx >= vis_x0 - 2.0 && rx <= vis_x1 && rx < clip_w - 2.0 {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(ox + clip_x_local + rx), px(oy + top_pad)),
                            size(px(1.5), px(clip_h)),
                        ),
                        div_color,
                    ));
                }
            }
        }
    });
}

fn hit_test_track_lane(
    track: &Track,
    local_x: f32,
    local_y: f32,
    row_h: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<ClipLaneHit> {
    if local_y < 2.0 || local_y > row_h - 2.0 {
        return None;
    }
    for clip in track.clips.iter().rev() {
        let clip_x = (clip.start_beat as f32) * px_per_beat - scroll_x;
        let clip_w = ((clip.length_beats.max(0.01) as f32) * px_per_beat).max(4.0);
        if local_x < clip_x || local_x > clip_x + clip_w {
            continue;
        }
        let right_thresh = (clip_x + clip_w - 7.0).max(clip_x + clip_w * 0.6);
        let left_thresh = (clip_x + 6.0).min(clip_x + clip_w * 0.4);
        let zone = if clip_w >= 8.0 && local_x >= right_thresh {
            ArrHoverZone::ResizeRight
        } else if clip_w >= 8.0 && local_x <= left_thresh {
            ArrHoverZone::ResizeLeft
        } else if local_y <= 17.0 {
            ArrHoverZone::Title
        } else {
            ArrHoverZone::Body
        };
        return Some(ClipLaneHit {
            clip_id: clip.id,
            start_beat: clip.start_beat,
            length_beats: clip.length_beats,
            loop_length_beats: clip.loop_length_beats,
            zone,
        });
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrRowKind {
    Track(usize),
    ReturnGap,
    ReturnDivider,
    Return(usize),
    Master,
    Automation { track_id: TrackId, lane_idx: usize },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArrRowSpec {
    pub top: f32,
    pub height: f32,
    pub kind: ArrRowKind,
}

/// Natural stacked height of all Arrangement rows (user tracks, bus divider, returns,
/// master, and any unfolded automation lanes), excluding the bottom-alignment gap.
pub fn arrangement_natural_content_height(project: &Project) -> f32 {
    let tracks_h: f32 = project.tracks.iter().map(track_total_height).sum();
    let returns_h: f32 = project.returns.iter().map(track_total_height).sum();
    tracks_h + RETURN_DIVIDER_H + returns_h + track_total_height(&project.master)
}

fn push_track_and_lanes(
    rows: &mut Vec<ArrRowSpec>,
    y: &mut f32,
    kind: ArrRowKind,
    track: &Track,
) {
    let mh = track_main_height(track);
    rows.push(ArrRowSpec {
        top: *y,
        height: mh,
        kind,
    });
    *y += mh;
    if track.automation_lanes_visible() {
        for lane_idx in 0..track.automation.len() {
            rows.push(ArrRowSpec {
                top: *y,
                height: AUTOMATION_LANE_H,
                kind: ArrRowKind::Automation {
                    track_id: track.id,
                    lane_idx,
                },
            });
            *y += AUTOMATION_LANE_H;
        }
    }
}

/// Build the unified Arrangement vertical row table, inserting a flexible gap before
/// Return/Master when natural content fits within `view_h` so buses stay bottom-anchored
/// on short projects and scroll seamlessly once the list overflows or buses unfold.
/// Returns `(rows, total_content_h, natural_content_h)`.
pub fn build_arrangement_rows(project: &Project, view_h: f32) -> (Vec<ArrRowSpec>, f32, f32) {
    let est = (project.tracks.len() + project.returns.len() + 1) * 2 + 2;
    let mut row_specs = Vec::with_capacity(est);
    let mut y = 0.0f32;

    for (idx, track) in project.tracks.iter().enumerate() {
        push_track_and_lanes(&mut row_specs, &mut y, ArrRowKind::Track(idx), track);
    }

    let natural_content_h = arrangement_natural_content_height(project);
    let gap_h = if view_h > 1.0 {
        (view_h - natural_content_h).max(0.0)
    } else {
        0.0
    };
    if gap_h > 0.5 {
        row_specs.push(ArrRowSpec {
            top: y,
            height: gap_h,
            kind: ArrRowKind::ReturnGap,
        });
        y += gap_h;
    }

    row_specs.push(ArrRowSpec {
        top: y,
        height: RETURN_DIVIDER_H,
        kind: ArrRowKind::ReturnDivider,
    });
    y += RETURN_DIVIDER_H;

    for (ret_idx, ret) in project.returns.iter().enumerate() {
        push_track_and_lanes(&mut row_specs, &mut y, ArrRowKind::Return(ret_idx), ret);
    }
    push_track_and_lanes(&mut row_specs, &mut y, ArrRowKind::Master, &project.master);

    (row_specs, y, natural_content_h)
}

/// Locate `(top, main_height, total_height_with_lanes)` for any User, Return, or Master track.
pub fn arrangement_track_y_range(
    project: &Project,
    track_id: TrackId,
    view_h: f32,
) -> Option<(f32, f32, f32)> {
    let (rows, _, _) = build_arrangement_rows(project, view_h);
    for spec in rows {
        let track = match spec.kind {
            ArrRowKind::Track(idx) => project.tracks.get(idx),
            ArrRowKind::Return(idx) => project.returns.get(idx),
            ArrRowKind::Master => Some(&project.master),
            ArrRowKind::ReturnGap | ArrRowKind::ReturnDivider | ArrRowKind::Automation { .. } => None,
        };
        if let Some(track) = track
            && track.id == track_id
        {
            return Some((spec.top, spec.height, track_total_height(track)));
        }
    }
    None
}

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
    let hovered_clip = app
        .hovered_arrangement_clip
        .map(|(tid, cid, _)| (tid, cid));
    let time_selection = app.time_selection;
    let grid = app.arrangement_grid;
    let grid_step = app.arrangement_grid_step();
    let grid_line_step = grid.line_step_beats(px_per_beat, bpb);
    let plugins = &app.scanned_plugins;
    let overlay_active = app.overlay_active();
    let overlay_layout = Rc::clone(&app.overlay_layout);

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

    // Vertical virtualization: build lightweight unified row geometry table (user tracks,
    // bottom-alignment gap, bus divider, Return tracks, Master, and unfolded automation lanes).
    let raw_view_h = f32::from(app.arrangement_tracks_bounds.get().size.height);
    let (row_specs, total_content_h, natural_content_h) =
        build_arrangement_rows(&app.project, raw_view_h);
    let eff_view_h = if raw_view_h > 1.0 { raw_view_h } else { 900.0 };
    let max_scroll_y = if raw_view_h > 1.0 {
        (natural_content_h - raw_view_h).max(0.0)
    } else {
        natural_content_h
    };
    let scroll_y = app.arrangement_scroll_y_managed.clamp(0.0, max_scroll_y);

    let first_vis = row_specs
        .partition_point(|r| r.top + r.height <= scroll_y)
        .saturating_sub(1);
    let mut last_vis = first_vis;
    let vis_bottom = scroll_y + eff_view_h;
    while last_vis < row_specs.len() {
        if row_specs[last_vis].top >= vis_bottom {
            // Keep one overscan row below the viewport for seamless scrolling.
            last_vis = (last_vis + 1).min(row_specs.len());
            break;
        }
        last_vis += 1;
    }

    let (top_spacer_h, bot_spacer_h) = if first_vis < last_vis {
        let top = row_specs[first_vis].top;
        let last = &row_specs[last_vis - 1];
        let bot = (total_content_h - (last.top + last.height)).max(0.0);
        (top, bot)
    } else {
        (0.0, total_content_h)
    };

    let mut track_rows: Vec<AnyElement> = Vec::with_capacity(last_vis.saturating_sub(first_vis));
    for spec in &row_specs[first_vis..last_vis] {
        match spec.kind {
            ArrRowKind::Track(idx) => {
                let track = &app.project.tracks[idx];
                let rename_input = renaming_arr
                    .as_ref()
                    .filter(|(id, _)| *id == track.id)
                    .map(|(_, input)| input);
                let active_rec = app.recording.as_ref().and_then(|s| s.tracks.get(&track.id));
                let choosers = track
                    .automation_lanes_visible()
                    .then(|| render_track_automation_choosers(app, track, cx));
                let hovered_zone = app
                    .hovered_arrangement_clip
                    .filter(|(tid, _, _)| *tid == track.id)
                    .map(|(_, _, z)| z);
                track_rows.push(
                    render_user_track_row(
                        track,
                        idx + 1,
                        selected_id,
                        selected_clip,
                        selected_clips,
                        hovered_clip,
                        hovered_zone,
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
                    )
                    .into_any_element(),
                );
            }
            ArrRowKind::ReturnGap => {
                track_rows.push(div().flex_none().w_full().h(px(spec.height)).into_any_element());
            }
            ArrRowKind::ReturnDivider => {
                track_rows.push(
                    div()
                        .flex_none()
                        .w_full()
                        .h(px(RETURN_DIVIDER_H))
                        .bg(rgb(p.border_strong))
                        .into_any_element(),
                );
            }
            ArrRowKind::Return(ret_idx) => {
                let ret = &app.project.returns[ret_idx];
                let rename_input = renaming_arr
                    .as_ref()
                    .filter(|(id, _)| *id == ret.id)
                    .map(|(_, input)| input);
                let choosers = ret
                    .automation_expanded
                    .then(|| render_track_automation_choosers(app, ret, cx));
                track_rows.push(
                    render_fixed_track_row(
                        ret,
                        Some(ret_idx),
                        selected_id,
                        rename_input,
                        plugins,
                        choosers,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            ArrRowKind::Master => {
                let master = &app.project.master;
                let choosers = master
                    .automation_expanded
                    .then(|| render_track_automation_choosers(app, master, cx));
                track_rows.push(
                    render_fixed_track_row(master, None, selected_id, None, plugins, choosers, cx)
                        .into_any_element(),
                );
            }
            ArrRowKind::Automation { track_id, lane_idx } => {
                if let Some(track) = app.project.track(track_id)
                    && let Some(lane) = track.automation.get(lane_idx)
                {
                    track_rows.push(render_automation_lane(app, track, lane, lane_view, cx));
                }
            }
        }
    }

    let show_vscroll = raw_view_h > 1.0 && natural_content_h > raw_view_h + 0.5;
    let vscroll_geom = if show_vscroll {
        let rail_h = raw_view_h.max(24.0);
        let thumb_h = ((raw_view_h / natural_content_h) * rail_h).clamp(24.0, rail_h);
        let travel = (rail_h - thumb_h).max(0.0);
        let thumb_y = if max_scroll_y > 0.0 {
            (scroll_y / max_scroll_y) * travel
        } else {
            0.0
        };
        Some((thumb_h, thumb_y, travel))
    } else {
        None
    };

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
    let is_dragging_loop_edge = matches!(
        app.drag_state,
        Some(DragState::DragLoopStart { .. } | DragState::DragLoopEnd { .. })
    );
    let is_sliding_loop = matches!(app.drag_state, Some(DragState::DragLoopSlide { .. }));
    let is_resizing_track = matches!(app.drag_state, Some(DragState::ResizeTrackHeight { .. }));
    let loop_enabled = app.project.loop_enabled;
    let loop_start_beat = app.project.loop_start_beat;
    let loop_end_beat = app.project.loop_end_beat();
    let loop_selected = app.loop_region_selected;
    let loop_x0 = app.arrangement_view.beat_to_local_x(loop_start_beat);
    let loop_x1 = app.arrangement_view.beat_to_local_x(loop_end_beat);
    let insert_marker_x = app
        .arrangement_view
        .beat_to_local_x(app.effective_insert_marker_beat());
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

    let arr_overlay_clip = Rc::clone(&overlay_layout);

    div()
        .id("daw-arrangement-panel")
        .size_full()
        .bg(rgb(p.bg_panel))
        .flex()
        .flex_col()
        .overflow_hidden()
        .when(is_panning || is_sliding_loop, |el| el.cursor_grabbing())
        .when(is_scrubbing || is_dragging_loop_edge, |el| {
            el.cursor_ew_resize()
        })
        .when(is_resizing_track, |el| el.cursor(CursorStyle::ResizeUpDown))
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
        // 1–3. Time Ruler + Loop Region Row + Virtualized Tracks + Returns & Master, overlaid with one continuous playhead line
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
                            let w = (f32::from(bounds.size.width) - HEADER_WIDTH).max(0.0);
                            arr_overlay_clip.borrow_mut().arr_clip = OverlayRect {
                                x: f32::from(bounds.origin.x),
                                y: f32::from(bounds.origin.y),
                                w,
                                h: f32::from(bounds.size.height),
                            };
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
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
                // 1.25. Arrangement Loop Region Row (directly below Time Ruler)
                .child(render_loop_region_row(
                    bpb,
                    px_per_beat,
                    scroll_x,
                    view_w,
                    loop_enabled,
                    loop_selected,
                    loop_x0,
                    loop_x1,
                    is_dragging_loop_edge,
                    is_sliding_loop,
                    cx,
                ))
                // 1.5. Arrangement Scrub Area (below Loop Region, directly above tracks)
                .child(render_scrub_area_row(
                    bpb,
                    px_per_beat,
                    scroll_x,
                    view_w,
                    insert_marker_x,
                    is_scrubbing,
                    cx,
                ))
                // 2. Vertically Virtualized User Tracks (Audio & MIDI) + Marquee Selection + Scrollbar
                .child(
                    div()
                        .id("arrangement-tracks-scroll")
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
                                .flex_none()
                                .w_full()
                                .h(px(total_content_h))
                                .mt(px(-scroll_y))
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
                                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
                                    this.handle_viewport_scroll(
                                        ActivePanel::Arrangement,
                                        ev,
                                        cx,
                                    );
                                }))
                                .when(top_spacer_h > 0.0, |el| {
                                    el.child(div().flex_none().w_full().h(px(top_spacer_h)))
                                })
                                .children(track_rows)
                                .when(bot_spacer_h > 0.0, |el| {
                                    el.child(div().flex_none().w_full().h(px(bot_spacer_h)))
                                }),
                        )
                        .when_some(vscroll_geom, |el, (thumb_h, thumb_y, travel)| {
                            el.child(
                                div()
                                    .id("arr-vscroll-rail")
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right(px(HEADER_WIDTH + 1.0))
                                    .w(px(7.0))
                                    .bg(rgba(0x0D0F12AA))
                                    .child(
                                        div()
                                            .id("arr-vscroll-thumb")
                                            .absolute()
                                            .left(px(1.0))
                                            .right(px(1.0))
                                            .top(px(thumb_y))
                                            .h(px(thumb_h))
                                            .rounded(px(3.0))
                                            .bg(rgba(0x8B949E88))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |this, ev: &MouseDownEvent, _w, cx| {
                                                        cx.stop_propagation();
                                                        this.drag_state =
                                                            Some(DragState::ScrollArrY {
                                                                start_y: ev.position.y,
                                                                start_scroll_y: this
                                                                    .arrangement_scroll_y_managed,
                                                                travel_px: travel.max(1.0),
                                                                max_scroll_y,
                                                            });
                                                    },
                                                ),
                                            ),
                                    ),
                            )
                        })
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
                // 2.5. Arrangement Loop Region vertical boundary lines across tracks
                .when(loop_enabled || loop_selected, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(RULER_H + LOOP_LANE_H))
                            .bottom_0()
                            .left_0()
                            .right(px(HEADER_WIDTH))
                            .overflow_hidden()
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, _cx| {
                                        let ox = f32::from(bounds.origin.x);
                                        let oy = f32::from(bounds.origin.y);
                                        let bw = f32::from(bounds.size.width);
                                        let bh = f32::from(bounds.size.height);
                                        if bw <= 1.0 || bh <= 1.0 {
                                            return;
                                        }
                                        let line_color = if loop_enabled {
                                            rgba(0xE8ECF288)
                                        } else {
                                            rgba(0x8B949E44)
                                        };
                                        if loop_enabled {
                                            let vis_l = loop_x0.clamp(0.0, bw);
                                            let vis_r = loop_x1.clamp(vis_l, bw);
                                            let tint_h = (bh - SCRUB_AREA_H).max(0.0);
                                            if vis_r > vis_l && tint_h > 0.0 {
                                                window.paint_quad(fill(
                                                    Bounds::new(
                                                        point(px(ox + vis_l), px(oy + SCRUB_AREA_H)),
                                                        size(px(vis_r - vis_l), px(tint_h)),
                                                    ),
                                                    rgba(0x7CB8FF0C),
                                                ));
                                            }
                                        }
                                        if loop_x0 >= 0.0 && loop_x0 <= bw {
                                            window.paint_quad(fill(
                                                Bounds::new(
                                                    point(px(ox + loop_x0), px(oy)),
                                                    size(px(1.5), px(bh)),
                                                ),
                                                line_color,
                                            ));
                                        }
                                        if loop_x1 >= 0.0 && loop_x1 <= bw {
                                            window.paint_quad(fill(
                                                Bounds::new(
                                                    point(px(ox + loop_x1 - 1.5), px(oy)),
                                                    size(px(1.5), px(bh)),
                                                ),
                                                line_color,
                                            ));
                                        }
                                    },
                                )
                                .size_full(),
                            ),
                    )
                })
                // 3. GPUI Playhead fallback only when native Core Animation LiveOverlay is unavailable
                .when(!overlay_active && playhead_x >= -2.0, |el| {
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
fn render_loop_region_row<H: PluginHost + Send + Sync + 'static>(
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    loop_enabled: bool,
    loop_selected: bool,
    loop_x0: f32,
    loop_x1: f32,
    is_dragging_edge: bool,
    is_sliding: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let bpb = beats_per_bar.max(1) as f32;
    let px_per_bar = (px_per_beat * bpb).max(1.0);
    let mut bar_step = 1usize;
    while (bar_step as f32) * px_per_bar < 40.0 {
        bar_step *= 2;
    }
    let first_bar = ((scroll_x / px_per_bar).floor().max(0.0) as usize / bar_step) * bar_step;
    let visible_bars = ((view_w + 160.0) / px_per_bar).ceil() as usize + bar_step;
    let end_bar = first_bar + visible_bars;
    let mut bar_ticks: Vec<f32> = Vec::new();
    let mut bar = first_bar;
    while bar <= end_bar {
        let beat = (bar * beats_per_bar as usize) as f32;
        bar_ticks.push(beat * px_per_beat - scroll_x);
        bar += bar_step;
    }

    let brace_left = loop_x0.max(0.0);
    let brace_right = loop_x1.min(view_w + 40.0);
    let brace_w = (brace_right - brace_left).max(0.0);

    div()
        .id("arrangement-loop-row")
        .flex_none()
        .h(px(LOOP_LANE_H))
        .w_full()
        .bg(rgb(p.bg_dark))
        .border_b_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        // Left timeline-aligned loop brace lane
        .child(
            div()
                .id("arrangement-loop-lane")
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .when(is_dragging_edge, |el| el.cursor_ew_resize())
                .when(is_sliding, |el| el.cursor_grabbing())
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
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _cx| {
                            let ox = f32::from(bounds.origin.x);
                            let oy = f32::from(bounds.origin.y);
                            let bw = f32::from(bounds.size.width);
                            let bh = f32::from(bounds.size.height);
                            if bw <= 1.0 || bh <= 1.0 {
                                return;
                            }
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                let tick_color = rgb(0x252830);
                                for &tx in &bar_ticks {
                                    if tx > bw + 4.0 {
                                        break;
                                    }
                                    if tx >= -1.0 {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(px(ox + tx), px(oy)),
                                                size(px(1.0), px(bh)),
                                            ),
                                            tick_color,
                                        ));
                                    }
                                }

                                let vis_l = loop_x0.clamp(0.0, bw);
                                let vis_r = loop_x1.clamp(vis_l, bw);
                                if vis_r > vis_l {
                                    let bar_bg = if loop_enabled {
                                        rgb(p.bg_selected)
                                    } else {
                                        rgb(0x262932)
                                    };
                                    let border_col = if loop_selected {
                                        rgb(0xE8ECF2)
                                    } else if loop_enabled {
                                        rgb(0x9AA4B4)
                                    } else {
                                        rgb(p.border_strong)
                                    };
                                    let mut q = fill(
                                        Bounds::new(
                                            point(px(ox + vis_l), px(oy + 1.0)),
                                            size(px(vis_r - vis_l), px((bh - 2.0).max(2.0))),
                                        ),
                                        bar_bg,
                                    );
                                    q.border_widths = Edges::all(px(1.0));
                                    q.border_color = border_col.into();
                                    window.paint_quad(q);
                                }

                                let marker_color: Hsla = if loop_enabled || loop_selected {
                                    rgb(0xE8ECF2).into()
                                } else {
                                    rgb(0x8B949E).into()
                                };
                                if loop_x0 >= -12.0 && loop_x0 <= bw + 12.0 {
                                    paint_region_marker_triangle(
                                        ox + loop_x0 + 1.0,
                                        oy + 3.0,
                                        9.0,
                                        (bh - 6.0).max(4.0),
                                        true,
                                        marker_color,
                                        window,
                                    );
                                }
                                if loop_x1 >= -12.0 && loop_x1 <= bw + 12.0 {
                                    paint_region_marker_triangle(
                                        ox + loop_x1 - 1.0,
                                        oy + 3.0,
                                        9.0,
                                        (bh - 6.0).max(4.0),
                                        false,
                                        marker_color,
                                        window,
                                    );
                                }
                            });
                        },
                    )
                    .size_full(),
                )
                // Draggable loop region body (slides without changing length; double-click toggles loop)
                .when(brace_w > 6.0, |el| {
                    el.child(
                        div()
                            .id("arr-loop-region-slide")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(brace_left))
                            .w(px(brace_w))
                            .cursor_grab()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                                    cx.stop_propagation();
                                    if is_pan_mod(&ev.modifiers) {
                                        this.start_pan(
                                            ActivePanel::Arrangement,
                                            ev.position,
                                            true,
                                            cx,
                                        );
                                        return;
                                    }
                                    if ev.click_count >= 2 {
                                        this.loop_region_selected = true;
                                        this.toggle_loop(cx);
                                        return;
                                    }
                                    this.start_drag_loop_region(2, ev.position.x, cx);
                                }),
                            ),
                    )
                })
                // Draggable Start edge handle (▶)
                .when(loop_x0 >= -18.0 && loop_x0 <= view_w + 18.0, |el| {
                    el.child(
                        div()
                            .id("arr-loop-region-start")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(loop_x0 - 4.0))
                            .w(px(14.0))
                            .cursor_ew_resize()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                                    cx.stop_propagation();
                                    this.start_drag_loop_region(0, ev.position.x, cx);
                                }),
                            ),
                    )
                })
                // Draggable End edge handle (◀)
                .when(loop_x1 >= -18.0 && loop_x1 <= view_w + 18.0, |el| {
                    el.child(
                        div()
                            .id("arr-loop-region-end")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(loop_x1 - 10.0))
                            .w(px(14.0))
                            .cursor_ew_resize()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                                    cx.stop_propagation();
                                    this.start_drag_loop_region(1, ev.position.x, cx);
                                }),
                            ),
                    )
                }),
        )
        // Right header-column cap aligned with Track Headers
        .child(
            div()
                .id("arrangement-loop-header-cap")
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .px(px(8.0))
                .bg(rgb(p.bg_dark))
                .border_l_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::Arrangement;
                        this.toggle_loop(cx);
                    }),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if loop_enabled {
                            rgb(p.text_primary)
                        } else {
                            rgb(p.text_muted)
                        })
                        .child("LOOP"),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_scrub_area_row<H: PluginHost + Send + Sync + 'static>(
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    insert_marker_x: f32,
    is_scrubbing: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let bpb = beats_per_bar as f32;
    let px_per_bar = px_per_beat * bpb;
    let mut bar_step = 1usize;
    while (bar_step as f32) * px_per_bar < 40.0 {
        bar_step *= 2;
    }
    let first_bar = ((scroll_x / px_per_bar).floor().max(0.0) as usize / bar_step) * bar_step;
    let visible_bars = ((view_w + 160.0) / px_per_bar).ceil() as usize + bar_step;
    let end_bar = first_bar + visible_bars;
    let mut bar_ticks: Vec<f32> = Vec::new();
    let mut bar = first_bar;
    while bar <= end_bar {
        let beat = (bar * beats_per_bar as usize) as f32;
        bar_ticks.push(beat * px_per_beat - scroll_x);
        bar += bar_step;
    }

    div()
        .id("arrangement-scrub-row")
        .flex_none()
        .h(px(SCRUB_AREA_H))
        .w_full()
        .bg(rgb(0x191C22))
        .border_b_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        // Left timeline-aligned Scrub Area (click launches/jumps playback, drag scrubs)
        .child(
            div()
                .id("arrangement-scrub-area")
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(0x232833)))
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
                        this.start_scrub_area(ev.position.x, &ev.modifiers, cx);
                    }),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _cx| {
                            let ox = f32::from(bounds.origin.x);
                            let oy = f32::from(bounds.origin.y);
                            let bw = f32::from(bounds.size.width);
                            let bh = f32::from(bounds.size.height);
                            if bw <= 1.0 || bh <= 1.0 {
                                return;
                            }
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                let tick_color = rgb(0x252830);
                                for &tx in &bar_ticks {
                                    if tx > bw + 4.0 {
                                        break;
                                    }
                                    if tx >= -1.0 {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(px(ox + tx), px(oy)),
                                                size(px(1.0), px(bh)),
                                            ),
                                            tick_color,
                                        ));
                                    }
                                }
                                // Insert Marker triangle (▼) indicating where normal Spacebar playback starts
                                if insert_marker_x >= -8.0 && insert_marker_x <= bw + 8.0 {
                                    let tri_w = 9.0;
                                    let tri_h = 6.0;
                                    let tri_y = oy + (bh - tri_h - 1.0).max(1.0);
                                    paint_down_marker_triangle(
                                        ox + insert_marker_x,
                                        tri_y,
                                        tri_w,
                                        tri_h,
                                        rgb(0x4DD6FF).into(),
                                        window,
                                    );
                                }
                            });
                        },
                    )
                    .size_full(),
                ),
        )
        // Right header-column cap aligned with Track Headers
        .child(
            div()
                .id("arrangement-scrub-header-cap")
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .px(px(8.0))
                .bg(rgb(p.bg_dark))
                .border_l_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text_muted))
                        .child("SCRUB"),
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

    let mut ticks: Vec<(SharedString, SharedString, f32)> = Vec::new();
    let mut bar = first_bar;
    while bar <= end_bar {
        let beat = (bar * beats_per_bar as usize) as f64;
        let x = (beat as f32) * px_per_beat - scroll_x;
        let secs = beat * 60.0 / bpm;
        ticks.push((
            format!("{}", bar + 1).into(),
            format_mm_ss_mmm(secs).into(),
            x,
        ));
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
                        this.start_scrub(
                            ActivePanel::Arrangement,
                            0.0,
                            ev.position.x,
                            &ev.modifiers,
                            cx,
                        );
                    }),
                )
                .child(
                    canvas(
                        move |bounds, _w, _cx| {
                            lane_bounds_cell.set(bounds);
                        },
                        move |bounds, _, window, cx| {
                            let ox = f32::from(bounds.origin.x);
                            let oy = f32::from(bounds.origin.y);
                            let bw = f32::from(bounds.size.width);
                            let bh = f32::from(bounds.size.height);
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                let tick_color = rgb(p.border_strong);
                                let pri_color: Hsla = rgb(p.text_primary).into();
                                let mut_color: Hsla = rgb(p.text_muted).into();
                                for (bar_str, time_str, x) in &ticks {
                                    if *x > bw + 120.0 {
                                        break;
                                    }
                                    window.paint_quad(fill(
                                        Bounds::new(point(px(ox + *x), px(oy)), size(px(1.0), px(bh))),
                                        tick_color,
                                    ));
                                    let bar_line = shape_line_cached(
                                        window,
                                        bar_str,
                                        10.0,
                                        p.text_primary,
                                        pri_color,
                                    );
                                    let bar_w = f32::from(bar_line.width);
                                    let text_y = oy + (bh - 12.0) * 0.5;
                                    let _ = bar_line.paint(
                                        point(px(ox + *x + 4.0), px(text_y)),
                                        px(12.0),
                                        TextAlign::Left,
                                        None,
                                        window,
                                        cx,
                                    );
                                    paint_text_cached(
                                        window,
                                        cx,
                                        time_str,
                                        9.5,
                                        p.text_muted,
                                        mut_color,
                                        point(px(ox + *x + 4.0 + bar_w + 5.0), px(text_y + 0.5)),
                                        12.0,
                                        TextAlign::Left,
                                        None,
                                    );
                                }
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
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
    hovered_clip: Option<(TrackId, ClipId)>,
    hovered_zone: Option<ArrHoverZone>,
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
    let expanded = track.automation_lanes_visible();
    let collapsed = track.collapsed;
    let has_lanes = !track.automation.is_empty();
    let is_selected = track_id == selected_id;
    let plugins_hdr = Arc::clone(plugins);
    let app_lane = cx.entity().downgrade();
    let app_hdr = cx.entity().downgrade();

    let paint_clips = collect_visible_paint_clips(
        track,
        track_id,
        selected_clip,
        selected_clips,
        hovered_clip,
        px_per_beat,
        scroll_x,
        view_w,
        true,
    );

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

    let lane_rect_cell: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
    let lane_rect_prepaint = Rc::clone(&lane_rect_cell);
    let lane_rect_down = Rc::clone(&lane_rect_cell);
    let lane_rect_hover = Rc::clone(&lane_rect_cell);
    let lane_rect_menu = Rc::clone(&lane_rect_cell);
    let lane_cursor = hovered_zone.map(|z| match z {
        ArrHoverZone::ResizeLeft | ArrHoverZone::ResizeRight => CursorStyle::ResizeLeftRight,
        ArrHoverZone::Title => CursorStyle::OpenHand,
        ArrHoverZone::Body => CursorStyle::IBeam,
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
        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _w, cx| {
            if ev.modifiers.alt && !is_primary_mod(&ev.modifiers) {
                cx.stop_propagation();
                this.resize_track_by_scroll(track_id, ev, cx);
            }
        }))
        // Left Arrangement Lane (all clips painted directly in one canvas + direct hit testing)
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
                .when_some(lane_cursor, |el, c| el.cursor(c))
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
                    if this.drag_state.is_some() {
                        return;
                    }
                    let lb = lane_rect_hover.get();
                    let lx = f32::from(ev.position.x - lb.origin.x);
                    let ly = f32::from(ev.position.y - lb.origin.y);
                    let next = this
                        .project
                        .track(track_id)
                        .and_then(|t| {
                            hit_test_track_lane(
                                t,
                                lx,
                                ly,
                                row_h,
                                this.arrangement_view.px_per_beat,
                                this.arrangement_view.scroll_x,
                            )
                        })
                        .map(|hit| (track_id, hit.clip_id, hit.zone));
                    if this.hovered_arrangement_clip != next {
                        this.hovered_arrangement_clip = next;
                        this.notify_arrangement(cx);
                    }
                }))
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
                        let lb = lane_rect_down.get();
                        let lx = f32::from(ev.position.x - lb.origin.x);
                        let ly = f32::from(ev.position.y - lb.origin.y);
                        let hit = this.project.track(track_id).and_then(|t| {
                            hit_test_track_lane(
                                t,
                                lx,
                                ly,
                                row_h,
                                this.arrangement_view.px_per_beat,
                                this.arrangement_view.scroll_x,
                            )
                        });
                        if let Some(hit) = hit {
                            let clip_id = hit.clip_id;
                            let start_beat = hit.start_beat;
                            let length_beats = hit.length_beats;
                            let loop_beats = hit.loop_length_beats;
                            match hit.zone {
                                ArrHoverZone::ResizeRight => {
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
                                }
                                ArrHoverZone::ResizeLeft => {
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
                                }
                                ArrHoverZone::Title => {
                                    if ev.modifiers.shift {
                                        this.select_clip_with_shift(track_id, clip_id, true, cx);
                                        return;
                                    }
                                    if !this.selected_clips.contains(&(track_id, clip_id)) {
                                        this.select_clip(track_id, clip_id, cx);
                                    }
                                    this.time_selection = None;
                                    this.set_insert_marker_beat(start_beat, cx);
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
                                }
                                ArrHoverZone::Body => {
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
                                }
                            }
                        } else {
                            this.start_marquee_select_clips(
                                Some(track_id),
                                ev.position,
                                ev.modifiers.shift,
                                cx,
                            );
                        }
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
                .context_menu(move |menu, window, cx| {
                    let pos = window.mouse_position();
                    let lb = lane_rect_menu.get();
                    let lx = f32::from(pos.x - lb.origin.x);
                    let ly = f32::from(pos.y - lb.origin.y);
                    let (has_clip_automation, hit_clip) = app_lane
                        .upgrade()
                        .map(|app| {
                            let st = app.read(cx);
                            let hc = st.project.track(track_id).and_then(|t| {
                                hit_test_track_lane(
                                    t,
                                    lx,
                                    ly,
                                    row_h,
                                    st.arrangement_view.px_per_beat,
                                    st.arrangement_view.scroll_x,
                                )
                            });
                            (st.clipboard_has_clip_automation(), hc)
                        })
                        .unwrap_or((false, None));

                    let a_paste_bare = app_lane.clone();
                    let a_split = app_lane.clone();
                    let a_join = app_lane.clone();
                    let a_copy = app_lane.clone();
                    let a_paste = app_lane.clone();
                    let a_dup = app_lane.clone();
                    let a_del_sel = app_lane.clone();

                    if let Some(hit) = hit_clip {
                        let clip_id = hit.clip_id;
                        let start_beat = hit.start_beat;
                        let length_beats = hit.length_beats;
                        return menu
                            .item(PopupMenuItem::new("Split Clip").on_click(move |_, _w, cx| {
                                let _ = a_split.update(cx, |this, cx| {
                                    if this.time_selection.is_some() {
                                        this.split_at_selection(cx);
                                    } else {
                                        let mid = start_beat + length_beats * 0.5;
                                        let snapped = DawApp::<H>::snap_beat(
                                            mid,
                                            this.arrangement_snap_beats(),
                                        );
                                        this.split_clip_at_beat(track_id, clip_id, snapped, cx);
                                    }
                                });
                            }))
                            .item(PopupMenuItem::new("Join Clips").on_click(move |_, _w, cx| {
                                let _ = a_join.update(cx, |this, cx| {
                                    this.join_selection(cx);
                                });
                            }))
                            .separator()
                            .item(PopupMenuItem::new("Copy").on_click(move |_, _w, cx| {
                                let _ = a_copy.update(cx, |this, cx| {
                                    this.copy_selection(cx);
                                });
                            }))
                            .item(PopupMenuItem::new("Paste").on_click(move |_, _w, cx| {
                                let _ = a_paste.update(cx, |this, cx| {
                                    this.paste_selection(cx);
                                });
                            }))
                            .when(has_clip_automation, |menu| {
                                menu.item(PopupMenuItem::new("Paste Without Automation").on_click(
                                    move |_, _w, cx| {
                                        let _ = a_paste_bare.update(cx, |this, cx| {
                                            this.paste_selection_without_automation(cx);
                                        });
                                    },
                                ))
                            })
                            .item(PopupMenuItem::new("Duplicate").on_click(move |_, _w, cx| {
                                let _ = a_dup.update(cx, |this, cx| {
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
                                let _ = a_del_sel.update(cx, |this, cx| {
                                    if this.time_selection.is_some_and(|s| s.is_range())
                                        || this.selected_clips.len() > 1
                                    {
                                        this.delete_selection(cx);
                                    } else {
                                        this.remove_clip(track_id, clip_id, cx);
                                    }
                                });
                            }));
                    }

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
                // Single canvas per lane: timeline grid + all visible clips + time selection
                .child(
                    canvas(
                        move |bounds, _, _| {
                            lane_rect_prepaint.set(bounds);
                        },
                        move |bounds, _, window, cx| {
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
                            paint_track_clips_in_canvas(
                                &paint_clips,
                                bounds,
                                bpm,
                                px_per_beat,
                                scroll_x,
                                false,
                                window,
                                cx,
                            );
                            if let Some(sel) = track_time_sel {
                                let ox = f32::from(bounds.origin.x);
                                let oy = f32::from(bounds.origin.y);
                                let bh = f32::from(bounds.size.height);
                                if sel.is_range() {
                                    let x0 = (sel.start() as f32) * px_per_beat - scroll_x;
                                    let x1 = (sel.end() as f32) * px_per_beat - scroll_x;
                                    let mut q = fill(
                                        Bounds::new(
                                            point(px(ox + x0), px(oy)),
                                            size(px((x1 - x0).max(2.0)), px(bh)),
                                        ),
                                        rgba(0x7CB8FF40),
                                    );
                                    q.border_widths = Edges {
                                        top: px(0.0),
                                        bottom: px(0.0),
                                        left: px(1.0),
                                        right: px(1.0),
                                    };
                                    q.border_color = rgb(0xA8D4FF).into();
                                    window.paint_quad(q);
                                } else {
                                    let hx = (sel.start() as f32) * px_per_beat - scroll_x;
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(ox + hx), px(oy)),
                                            size(px(1.5), px(bh)),
                                        ),
                                        rgb(0xFFFFFF),
                                    ));
                                }
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                // Live red recording clip overlay (Ableton Live style)
                .when_some(live_rec_el, |el, rec_el| el.child(rec_el)),
        )
        // Right-Anchored Track Header (220px, draggable to reorder!)
        .child(
            div()
                .id(("arr-header", track_id.0))
                .relative()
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
                // Header body: top row (name + kind badge), bottom row (M / S + horizontal volume
                // slider, hidden while collapsed)
                .child(
                    div()
                        .flex_1()
                        .px(px(7.0))
                        .py(px(if collapsed { 3.0 } else { 5.0 }))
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
                        .when(!collapsed, |el| el.child(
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
                                        .flex_none()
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
                                            .active_bg(p.meter_red)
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
                        ))
                        // Unfolded: automation device / parameter choosers + add-lane button
                        .when_some(automation_choosers, |el, choosers| {
                            el.child(div().mt(px(8.0)).child(choosers))
                        }),
                )
                // Bottom-border handle: drag to resize the row (drag up past the minimum to collapse)
                .child(
                    div()
                        .id(("arr-track-resize", track_id.0))
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(TRACK_RESIZE_HANDLE_H))
                        .cursor(CursorStyle::ResizeUpDown)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                this.active_panel = ActivePanel::Arrangement;
                                this.begin_track_height_drag(track_id, ev.position.y, cx);
                            }),
                        ),
                ),
        )
}

/// Return or Master track row rendered inside the unified Arrangement scroll stack.
fn render_fixed_track_row<H: PluginHost + Send + Sync + 'static>(
    track: &Track,
    return_index: Option<usize>,
    selected_id: TrackId,
    rename_input: Option<&Entity<InputState>>,
    plugins: &Arc<[PluginDescriptor]>,
    automation_choosers: Option<AnyElement>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let track_id = track.id;
    let row_height = track_main_height(track);
    let expanded = track.automation_expanded;
    let has_lanes = !track.automation.is_empty();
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
        // Master is the panel's last row when collapsed: no bottom rule unless unfolded with lanes
        // beneath it, so its bottom edge isn't mistaken for the resize divider.
        .when(!is_master || (expanded && has_lanes), |el| {
            el.border_b_1().border_color(rgb(p.border))
        })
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
                        .justify_start()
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
                                    let ret_label = return_index
                                        .map(return_track_letter)
                                        .unwrap_or_else(|| "R".to_string());
                                    el.child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .flex_row()
                                            .gap(px(3.0))
                                            .child(
                                                TogglePill::new(
                                                    ("arr-ret-mute", track_id.0),
                                                    ret_label,
                                                    !track.muted,
                                                )
                                                .active_bg(p.mute_active)
                                                .inactive_bg(p.mute_off)
                                                .width(20.0)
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
                        .child(
                            div()
                                .flex_none()
                                .mt(px(if is_master { 6.0 } else { 2.0 }))
                                .child(volume_h_slider(
                                    ("arr-bus-vol", track_id.0),
                                    track_id,
                                    track.volume,
                                    196.0,
                                    cx,
                                )),
                        )
                        .when_some(automation_choosers, |el, choosers| {
                            el.child(div().mt(px(6.0)).child(choosers))
                        }),
                ),
        )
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

#[cfg(test)]
mod tests {
    use daw_core::{AutomationLane, AutomationTarget, MixerParam, Project};

    use super::{
        AUTOMATION_LANE_H, ArrRowKind, COLLAPSED_TRACK_ROW_H, RETURN_DIVIDER_H,
        EXPANDED_MASTER_ROW_H, EXPANDED_RETURN_ROW_H, EXPANDED_TRACK_ROW_H, MASTER_ROW_H,
        MAX_TRACK_ROW_H, RETURN_ROW_H, TRACK_ROW_H, apply_track_row_height,
        arrangement_natural_content_height, arrangement_track_y_range, build_arrangement_rows,
        optimized_track_row_height, track_main_height, track_total_height,
    };

    #[::core::prelude::v1::test]
    fn track_row_height_resizes_clamps_and_collapses() {
        let mut project = Project::new_default(48_000);
        let track = &mut project.tracks[0];
        assert_eq!(track_main_height(track), TRACK_ROW_H);

        assert!(apply_track_row_height(track, 150.0, false));
        assert_eq!(track_main_height(track), 150.0);
        assert!(apply_track_row_height(track, 10_000.0, false));
        assert_eq!(track_main_height(track), MAX_TRACK_ROW_H);

        // Scrolling never collapses; it stops at the default minimum.
        assert!(apply_track_row_height(track, 0.0, false));
        assert_eq!(track_main_height(track), TRACK_ROW_H);
        assert!(!track.collapsed);

        // Dragging well below the minimum collapses, keeping the resized height for later.
        track.height = Some(120.0);
        assert!(apply_track_row_height(track, 30.0, true));
        assert!(track.collapsed);
        assert_eq!(track_main_height(track), COLLAPSED_TRACK_ROW_H);
        assert!(!apply_track_row_height(track, 25.0, true));
        assert!(apply_track_row_height(track, 90.0, true));
        assert!(!track.collapsed);
        assert_eq!(track_main_height(track), 90.0);

        // Unfolded automation keeps room for the choosers and collapsing hides its lanes.
        let target = AutomationTarget::Mixer(MixerParam::Volume);
        track.automation.push(AutomationLane::new(
            target,
            "Volume",
            MixerParam::Volume.value_kind(),
            0.5,
        ));
        track.automation_expanded = true;
        assert_eq!(track_main_height(track), EXPANDED_TRACK_ROW_H);
        assert_eq!(
            track_total_height(track),
            EXPANDED_TRACK_ROW_H + AUTOMATION_LANE_H
        );
        track.collapsed = true;
        assert_eq!(track_total_height(track), COLLAPSED_TRACK_ROW_H);
    }

    #[::core::prelude::v1::test]
    fn optimized_track_row_height_fills_view_within_bounds() {
        let mut project = Project::new_default(48_000);
        let buses = project.returns.len() as f32 * RETURN_ROW_H + MASTER_ROW_H + RETURN_DIVIDER_H;
        let view_h = buses + 2.0 * 200.0;
        let fit = optimized_track_row_height(&project, view_h).unwrap();
        assert_eq!(fit, 200.0);
        for t in &mut project.tracks {
            t.height = Some(fit);
        }
        let (_, total, _) = build_arrangement_rows(&project, view_h);
        assert!((total - view_h).abs() < 1e-3);

        assert_eq!(optimized_track_row_height(&project, 100.0), Some(TRACK_ROW_H));
        assert_eq!(
            optimized_track_row_height(&project, 100_000.0),
            Some(MAX_TRACK_ROW_H)
        );
        project.tracks.clear();
        assert_eq!(optimized_track_row_height(&project, view_h), None);
    }

    #[::core::prelude::v1::test]
    fn build_arrangement_rows_inserts_bus_gap_when_short_and_omits_when_overflowing() {
        let project = Project::new_default(48_000);
        let natural = project.tracks.len() as f32 * TRACK_ROW_H
            + RETURN_DIVIDER_H
            + project.returns.len() as f32 * RETURN_ROW_H
            + MASTER_ROW_H;
        assert!((arrangement_natural_content_height(&project) - natural).abs() < 1e-4);

        let view_h = natural + 140.0;
        let (rows_short, total_short, nat_short) = build_arrangement_rows(&project, view_h);
        assert!((nat_short - natural).abs() < 1e-4);
        assert!((total_short - view_h).abs() < 1e-4);
        let gap = rows_short
            .iter()
            .find(|r| r.kind == ArrRowKind::ReturnGap)
            .expect("short project should insert bottom-alignment BusGap");
        assert!((gap.height - 140.0).abs() < 1e-4);
        assert_eq!(rows_short.last().unwrap().kind, ArrRowKind::Master);

        let tight_view_h = natural - 40.0;
        let (rows_tall, total_tall, _) = build_arrangement_rows(&project, tight_view_h);
        assert!((total_tall - natural).abs() < 1e-4);
        assert!(
            !rows_tall.iter().any(|r| r.kind == ArrRowKind::ReturnGap),
            "overflowing project must omit BusGap"
        );
    }

    #[::core::prelude::v1::test]
    fn arrangement_track_y_range_tracks_collapsed_and_expanded_buses() {
        let mut project = Project::new_default(48_000);
        let user_id = project.tracks[0].id;
        let ret_id = project.returns[0].id;
        let master_id = project.master.id;

        let view_h = 600.0;
        let natural_collapsed = arrangement_natural_content_height(&project);
        let gap = view_h - natural_collapsed;
        let expected_ret_top =
            project.tracks.len() as f32 * TRACK_ROW_H + gap + RETURN_DIVIDER_H;

        assert_eq!(
            arrangement_track_y_range(&project, user_id, view_h),
            Some((0.0, TRACK_ROW_H, TRACK_ROW_H))
        );
        assert_eq!(
            arrangement_track_y_range(&project, ret_id, view_h),
            Some((expected_ret_top, RETURN_ROW_H, RETURN_ROW_H))
        );
        assert_eq!(
            arrangement_track_y_range(&project, master_id, view_h),
            Some((
                expected_ret_top + project.returns.len() as f32 * RETURN_ROW_H,
                MASTER_ROW_H,
                MASTER_ROW_H
            ))
        );

        // Expand Return + Master with automation lanes and verify height & coordinates.
        assert!(project.add_automation_lane(
            ret_id,
            AutomationLane::new(
                AutomationTarget::Mixer(MixerParam::Volume),
                "Volume",
                daw_core::AutomationValueKind::Continuous,
                0.85,
            ),
        ));
        project.track_mut(ret_id).unwrap().automation_expanded = true;

        assert!(project.add_automation_lane(
            master_id,
            AutomationLane::new(
                AutomationTarget::Mixer(MixerParam::Pan),
                "Pan",
                daw_core::AutomationValueKind::Continuous,
                0.5,
            ),
        ));
        project.track_mut(master_id).unwrap().automation_expanded = true;

        let natural_expanded = arrangement_natural_content_height(&project);
        let gap_expanded = (view_h - natural_expanded).max(0.0);
        let tracks_h = project.tracks.len() as f32 * TRACK_ROW_H;
        let ret_top = tracks_h + gap_expanded + RETURN_DIVIDER_H;
        let ret_total = EXPANDED_RETURN_ROW_H + AUTOMATION_LANE_H;
        let other_returns_h = (project.returns.len() - 1) as f32 * RETURN_ROW_H;
        let master_total = EXPANDED_MASTER_ROW_H + AUTOMATION_LANE_H;

        assert_eq!(
            arrangement_track_y_range(&project, ret_id, view_h),
            Some((ret_top, EXPANDED_RETURN_ROW_H, ret_total))
        );
        assert_eq!(
            arrangement_track_y_range(&project, master_id, view_h),
            Some((
                ret_top + ret_total + other_returns_h,
                EXPANDED_MASTER_ROW_H,
                master_total
            ))
        );
    }
}
