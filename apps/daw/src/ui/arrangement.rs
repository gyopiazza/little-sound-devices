//! Top resizable Arrangement / Tracks Panel:
//! - Time Ruler (`MM:SS.mmm` + bar ticks, click-to-seek)
//! - Vertically scrollable Audio & MIDI track rows with Left Arrangement Lanes
//!   (clips, waveform peaks, MIDI notes, drag-to-move, right-click menus)
//!   and Right-Anchored Track Headers (drag to move the track, M/S, volume slider)
//! - Bottom-anchored Return tracks + Master track pinned at the bottom.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use daw_core::{
    AudioBuffer, Clip, ClipId, ClipKind, DawHost, PEAK_BLOCK_SIZE, PluginDescriptor, Project, SharedNotes,
    Track, TrackColor, TrackId, TrackKind, return_track_letter,
};
use daw_host::OverlayRect;
use daw_ui::{
    GridSelect, GridSettings, KindLabel, OverlayScrollbar, PeakColumns, RegionHandle, RegionHandles,
    RegionPress, TimeRuler, WaveformTiles, bar_ticks, button, fold_arrow,
    is_pan_mod, is_primary_mod, paint_midi_clip_preview, paint_region_edges,
    paint_region_marker_triangle, paint_scrub_area_canvas, paint_text_cached,
    paint_time_selection_overlay, paint_timeline_grid, paint_waveform_segment, end_inset, header_end_inset, nested_radius, panel_header,
    panel_title, theme, tint, track_rgb,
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
    ActivePanel, ActiveTrackRecording, BrowserItem, DawApp, DragState, MidiNoteResizeEdge, Scrollbar,
    TimeSelection, TrackPanel,
};
use crate::ui::automation::{LaneView, render_automation_lane, render_track_automation_choosers};
use crate::ui::widgets::{
    ResizableSpan, UNMEASURED_H, append_mpe_switch, append_track_moves, append_track_plugin_submenus,
    arm_pill, measured_or, mute_pill, selected_edge_at, solo_pill, track_controls, track_drop_line, track_name,
    volume_h_slider,
};

/// What unfolding a track adds below its controls: the two choosers and the space around them.
#[inline]
fn automation_choosers_h() -> f32 {
    let t = theme();
    t.space.s8 + 2.0 * t.control.small + t.space.s4
}

/// Height of a track's main row (User, Return, or Master).
#[inline]
pub fn track_main_height(track: &Track) -> f32 {
    match track.kind {
        TrackKind::Return | TrackKind::Master => {
            let h = theme().arrangement.return_or_master_h;
            if track.automation_expanded { h + automation_choosers_h() } else { h }
        }
        TrackKind::Audio | TrackKind::Midi => {
            if track.collapsed {
                return theme().arrangement.track_collapsed_h;
            }
            let h = clamp_track_row_height(track.height.unwrap_or(theme().arrangement.track_h));
            if track.automation_expanded {
                h.max(theme().arrangement.track_h + automation_choosers_h())
            } else {
                h
            }
        }
    }
}

/// Clamp a user-resized (uncollapsed) Audio / MIDI row height to its allowed range.
#[inline]
pub fn clamp_track_row_height(h: f32) -> f32 {
    h.clamp(theme().arrangement.track_h, theme().arrangement.track_max_h)
}

/// Resize an Audio / MIDI track's main row to `target_h`. With `allow_collapse`, a target
/// below the midpoint between the collapsed and default heights collapses the track;
/// otherwise it uncollapses and takes the clamped height. Returns whether anything changed.
pub fn apply_track_row_height(track: &mut Track, target_h: f32, allow_collapse: bool) -> bool {
    let (collapsed, height) =
        if allow_collapse && target_h < (theme().arrangement.track_collapsed_h + theme().arrangement.track_h) * 0.5 {
            (true, track.height)
        } else {
            (false, Some(clamp_track_row_height(target_h)))
        };
    let changed = collapsed != track.collapsed || height != track.height;
    track.collapsed = collapsed;
    track.height = height;
    changed
}

/// Total vertical space of a track: main row plus visible automation lanes.
#[inline]
pub fn track_total_height(track: &Track) -> f32 {
    let main = track_main_height(track);
    if track.automation_lanes_visible() {
        main + track.automation.len() as f32 * theme().arrangement.automation_lane_h
    } else {
        main
    }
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
        .map(|t| t.automation.len() as f32 * theme().arrangement.automation_lane_h)
        .sum();
    let buses_h: f32 = project.returns.iter().map(track_total_height).sum::<f32>()
        + track_total_height(&project.master);
    let free_h = view_h - theme().stroke.thick - buses_h - lanes_h;
    Some(clamp_track_row_height(
        (free_h / project.tracks.len() as f32).floor(),
    ))
}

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
    zone: ArrHoverZone,
}

pub struct PaintClipItem {
    pub name: SharedString,
    pub color: TrackColor,
    pub start_beat: f64,
    pub length_beats: f64,
    pub loop_length_beats: f64,
    pub cut_beats: f64,
    /// Selected, touched by the time selection, or shown in the Clip Detail.
    pub is_selected: bool,
    /// The part that commands apply to, in beats from the start of the clip.
    pub outline: Option<(f64, f64)>,
    pub is_hovered: bool,
    /// The audio file could not be found.
    pub is_missing: bool,
    pub kind: PaintClipKind,
}

pub enum PaintClipKind {
    Audio {
        buffer: Arc<AudioBuffer>,
        offset_secs: f64,
        warped_offset_beats: Option<f64>,
    },
    Midi {
        notes: SharedNotes,
        offset_beats: f64,
    },
}

/// The visible clips of a track. Commands apply to `time_range` if there is one, which is empty if
/// it is not on this track, and otherwise to the selected clips.
#[allow(clippy::too_many_arguments)]
pub fn collect_visible_paint_clips(
    track: &Track,
    track_id: TrackId,
    selected_clip: Option<(TrackId, ClipId)>,
    selected_clips: &BTreeSet<(TrackId, ClipId)>,
    time_range: Option<(f64, f64)>,
    hovered_clip: Option<(TrackId, ClipId)>,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    include_names: bool,
) -> Vec<PaintClipItem> {
    let eff_w = if view_w > 1.0 { view_w } else { 1800.0 };
    let mut out = Vec::new();
    let in_selection = |clip: &Clip| selected_clips.contains(&(track_id, clip.id));
    let is_selected =
        |clip: &Clip| in_selection(clip) || selected_clip == Some((track_id, clip.id));
    // Clips only overlap while selected ones are dragged over others. Those come last, so that they
    // cover the others as they will when dropped.
    let others = track.clips.iter().filter(|c| !is_selected(c)).map(|c| (c, false));
    let selected = track.clips.iter().filter(|c| is_selected(c)).map(|c| (c, true));
    for (clip, is_selected) in others.chain(selected) {
        let clip_x = (clip.start_beat as f32) * px_per_beat - scroll_x;
        let clip_w = ((clip.length_beats.max(0.01) as f32) * px_per_beat).max(theme().clip.min_w);
        if clip_x + clip_w < -24.0 || clip_x > eff_w + 24.0 {
            continue;
        }
        let outline = match time_range {
            Some((start, end)) => {
                let start = (start - clip.start_beat).max(0.0);
                let end = (end - clip.start_beat).min(clip.length_beats);
                (end - start > 1e-4).then_some((start, end))
            }
            None => in_selection(clip).then_some((0.0, clip.length_beats)),
        };
        let is_hovered = hovered_clip == Some((track_id, clip.id));
        let kind = match &clip.kind {
            ClipKind::Audio(audio) => PaintClipKind::Audio {
                buffer: Arc::clone(&audio.buffer),
                offset_secs: if audio.warp.enabled {
                    0.0
                } else {
                    audio.playback_offset_secs(120.0)
                },
                warped_offset_beats: if audio.warp.enabled {
                    Some(audio.offset_beats - audio.warp.start_beat(audio.source.duration_secs()))
                } else {
                    None
                },
            },
            ClipKind::Midi(midi) => PaintClipKind::Midi {
                notes: midi.notes.clone(),
                offset_beats: midi.offset_beats,
            },
        };
        let is_missing = matches!(&clip.kind, ClipKind::Audio(audio) if audio.is_missing());
        let name = if include_names && clip_w > theme().clip.named_w {
            if is_missing {
                format!("Missing: {}", clip.name).into()
            } else {
                clip.name.clone().into()
            }
        } else {
            SharedString::default()
        };
        out.push(PaintClipItem {
            name,
            color: track.color,
            start_beat: clip.start_beat,
            length_beats: clip.length_beats,
            loop_length_beats: clip.loop_length_beats,
            cut_beats: clip.cut_beats,
            is_selected,
            outline,
            is_hovered,
            is_missing,
            kind,
        });
    }
    out
}

/// The shapes a clip is drawn as: one for each repeat of its loop, so that the rounded corners
/// show where it starts over.
struct ClipShapes {
    clip_w: f32,
    loop_w: f32,
    /// How much of the first repeat is cut off.
    cut_w: f32,
    count: usize,
}

impl ClipShapes {
    fn new(clip_w: f32, loop_w: f32, cut_w: f32, repeat_count: usize) -> Self {
        // Repeats without room for their corners are drawn as one shape.
        if loop_w < theme().radius.medium * 2.0 {
            return Self { clip_w, loop_w: clip_w, cut_w: 0.0, count: 1 };
        }
        // So is a last repeat that is just a sliver, together with the one before it.
        let last_w = cut_w + clip_w - (repeat_count - 1) as f32 * loop_w;
        let count = if last_w <= 2.0 { repeat_count - 1 } else { repeat_count };
        Self { clip_w, loop_w, cut_w, count: count.max(1) }
    }

    /// The shapes between `from` and `to`, all in pixels from the start of the clip.
    fn visible(&self, from: f32, to: f32) -> std::ops::Range<usize> {
        let first = (((from + self.cut_w) / self.loop_w).max(0.0) as usize).min(self.count - 1);
        let end = (((to + self.cut_w) / self.loop_w).ceil().max(1.0) as usize).min(self.count);
        first..end.max(first + 1)
    }

    /// Left and right edge of a shape.
    fn edges(&self, index: usize) -> (f32, f32) {
        let left = index as f32 * self.loop_w - self.cut_w;
        let right = if index + 1 == self.count { self.clip_w } else { left + self.loop_w };
        (left.max(0.0), right)
    }
}

/// The part of a shape's outline between the two `cuts`, with a straight line at each.
fn cut_outline(
    shape: Bounds<Pixels>,
    radius: Pixels,
    mut borders: Edges<Pixels>,
    cuts: (Option<Pixels>, Option<Pixels>),
    border_w: Pixels,
) -> Option<(Bounds<Pixels>, Corners<Pixels>, Edges<Pixels>)> {
    let (mut left, mut right) = (shape.left(), shape.right());
    let mut corners = Corners::all(radius);
    if let Some(cut) = cuts.0.filter(|cut| *cut >= left) {
        borders.left = border_w;
        if cut > left {
            (corners.top_left, corners.bottom_left) = (px(0.0), px(0.0));
        }
        left = cut;
    }
    if let Some(cut) = cuts.1.filter(|cut| *cut <= right) {
        borders.right = border_w;
        if cut < right {
            (corners.top_right, corners.bottom_right) = (px(0.0), px(0.0));
        }
        right = cut;
    }
    let part = Bounds::from_corners(point(left, shape.top()), point(right, shape.bottom()));
    (right > left).then_some((part, corners, borders))
}

/// Paint all horizontally visible clips for a track inside a single canvas.
#[allow(clippy::too_many_arguments)]
pub fn paint_track_clips_in_canvas(
    tiles: &WaveformTiles,
    clips: &[PaintClipItem],
    bounds: Bounds<Pixels>,
    bpm: f64,
    px_per_beat: f32,
    scroll_x: f32,
    dimmed: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let t = theme();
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
    let p = &t.colors;
    let top_pad = t.clip.gap;
    let clip_h = (bh - top_pad * 2.0).max(4.0);
    let hdr_h = if dimmed { 0.0 } else { t.control.small.min(clip_h * 0.5) };
    let body_top = oy + top_pad + hdr_h;
    let body_h = (clip_h - hdr_h).max(2.0);
    let lane_vis_start_beat = (scroll_x / px_per_beat).max(0.0) as f64;
    let lane_vis_end_beat = ((scroll_x + bw) / px_per_beat).max(0.0) as f64;

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for clip in clips {
            let clip_x_local = (clip.start_beat as f32) * px_per_beat - scroll_x;
            let clip_w = ((clip.length_beats.max(0.01) as f32) * px_per_beat).max(t.clip.min_w);
            let vis_x0 = (-clip_x_local).max(0.0);
            let vis_x1 = (bw - clip_x_local).min(clip_w);
            if vis_x1 <= vis_x0 {
                continue;
            }

            let (bg, border): (Hsla, Hsla) = if dimmed {
                let mut b: Hsla = track_rgb(clip.color).into();
                b.a = t.opacity.mirror_fill;
                let mut bd: Hsla = track_rgb(clip.color).into();
                bd.a = t.opacity.mirror_edge;
                (b, bd)
            } else {
                let b = if clip.is_selected {
                    rgb(t.colors.bg_selected_soft).into()
                } else {
                    rgb(t.colors.bg_surface).into()
                };
                let bd = if clip.is_hovered {
                    rgb(t.colors.hover_outline).into()
                } else {
                    track_rgb(clip.color).into()
                };
                (b, bd)
            };

            let loop_beats = clip.loop_length_beats.max(0.01);
            let loop_w = ((loop_beats as f32) * px_per_beat).max(2.0);
            let cut_w = (clip.cut_beats as f32) * px_per_beat;
            let passes = (clip.cut_beats + clip.length_beats.max(0.01)) / loop_beats;
            // Rounding when a clip is cut must not add one.
            let repeat_count = ((passes - 1e-6).ceil() as usize).clamp(1, 100_000);
            let shapes = ClipShapes::new(clip_w, loop_w, cut_w, repeat_count);
            let clip_x = ox + clip_x_local;
            // Between whole pixels, a seam would show where two repeats meet.
            let scale = window.scale_factor();
            let snap = |x: f32| (x * scale).round() / scale;
            // Bounds, corner radius and border of each visible shape. Borders are open towards the
            // next repeat.
            let shape_quads = |border_w: f32| {
                let shapes = &shapes;
                shapes.visible(vis_x0, vis_x1).map(move |i| {
                    let (left, right) = shapes.edges(i);
                    let (is_first, is_last) = (i == 0, i + 1 == shapes.count);
                    let x0 = if is_first { clip_x + left } else { snap(clip_x + left) };
                    let x1 = if is_last { clip_x + right } else { snap(clip_x + right) };
                    let w = (x1 - x0).max(0.0);
                    // Very narrow or low shapes have no room for the whole radius.
                    let radius = if dimmed { t.radius.small } else { t.radius.medium };
                    let borders = Edges {
                        top: px(border_w),
                        bottom: px(border_w),
                        left: px(if is_first { border_w } else { 0.0 }),
                        right: px(if is_last { border_w } else { 0.0 }),
                    };
                    (
                        Bounds::new(point(px(x0), px(oy + top_pad)), size(px(w), px(clip_h))),
                        px(radius.min(w * 0.5).min(clip_h * 0.5)),
                        borders,
                    )
                })
            };

            let has_header = !dimmed && hdr_h > 2.0;
            for (shape, radius, borders) in shape_quads(t.stroke.thin) {
                let mut q = fill(shape, bg);
                q.corner_radii = Corners::all(radius);
                q.border_widths = borders;
                q.border_color = border;
                window.paint_quad(q);
                if has_header {
                    let hdr_bounds = Bounds::new(shape.origin, size(shape.size.width, px(hdr_h)));
                    // Takes the place of the track colour, so that it shows on any track.
                    let color = if clip.is_missing {
                        rgb(p.warning)
                    } else {
                        track_rgb(clip.color)
                    };
                    let mut header = fill(hdr_bounds, color);
                    header.corner_radii.top_left = radius;
                    header.corner_radii.top_right = radius;
                    window.paint_quad(header);
                }
            }

            if has_header {
                if !clip.name.is_empty() && clip_w > t.clip.named_w {
                    let pad = t.space.s4;
                    let mask_left = (ox + clip_x_local + pad).max(ox);
                    let mask_right = (ox + clip_x_local + clip_w - pad).min(ox + bw);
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
                                t.text.label,
                                p.bg_dark,
                                rgb(p.bg_dark).into(),
                                point(px(ox + clip_x_local + pad), px(oy + top_pad)),
                                hdr_h,
                                TextAlign::Left,
                                None,
                            );
                        });
                    }
                }
            }

            let first_tile = ((vis_x0 + cut_w) / loop_w).floor().max(0.0) as usize;
            let last_tile = (((vis_x1 + cut_w) / loop_w).ceil().max(1.0) as usize).min(repeat_count);

            let alpha = if dimmed { t.opacity.mirror_content } else { 1.0 };
            let mut wave_color: Hsla = track_rgb(clip.color).into();
            wave_color.a *= alpha;

            match &clip.kind {
                PaintClipKind::Audio {
                    buffer,
                    offset_secs,
                    warped_offset_beats,
                } => {
                    let px_per_sec = (px_per_beat as f64) * bpm.max(1.0) / 60.0;
                    let eff_offset_secs = match warped_offset_beats {
                        Some(rel_b) => rel_b * 60.0 / bpm.max(1.0),
                        None => *offset_secs,
                    };
                    for tile_idx in first_tile..last_tile {
                        let tile_left = (tile_idx as f32) * loop_w - cut_w;
                        let tile_right = (tile_left + loop_w).min(vis_x1);
                        let seg_x0 = (vis_x0 - tile_left).max(0.0);
                        let seg_x1 = (tile_right - tile_left).min(loop_w);
                        if seg_x1 <= seg_x0 {
                            continue;
                        }
                        paint_waveform_segment(
                            tiles,
                            buffer,
                            ox + clip_x_local + tile_left,
                            body_top,
                            body_h,
                            seg_x0,
                            seg_x1,
                            eff_offset_secs,
                            px_per_sec,
                            wave_color,
                            window,
                        );
                    }
                }
                PaintClipKind::Midi {
                    notes,
                    offset_beats,
                } => {
                    let clip_end = clip.start_beat + clip.length_beats;
                    let vis_s = lane_vis_start_beat.max(clip.start_beat);
                    let vis_e = lane_vis_end_beat.min(clip_end);
                    if vis_e > vis_s && body_h > 4.0 {
                        let midi_bounds = Bounds::new(
                            point(px(ox + clip_x_local), px(body_top + t.space.s2)),
                            size(px(clip_w), px((body_h - 2.0 * t.space.s2).max(2.0))),
                        );
                        paint_midi_clip_preview(
                            notes,
                            *offset_beats,
                            midi_bounds,
                            clip.start_beat,
                            clip.length_beats,
                            loop_beats,
                            clip.cut_beats,
                            px_per_beat,
                            vis_s,
                            vis_e,
                            wave_color,
                            window,
                        );
                    }
                }
            }

            // On top of the title bar and the content, which reach the edges of the clip.
            if let Some((from, to)) = clip.outline
                && !dimmed
            {
                let border_w = t.stroke.thick;
                // Where only a part of the clip is outlined.
                let cut_left = (from > 0.0).then(|| px(snap(clip_x + from as f32 * px_per_beat)));
                let cut_right = (to < clip.length_beats)
                    .then(|| px(snap(clip_x + to as f32 * px_per_beat)));
                for (shape, radius, borders) in shape_quads(border_w) {
                    let cuts = (cut_left, cut_right);
                    let Some((part, corners, borders)) =
                        cut_outline(shape, radius, borders, cuts, px(border_w))
                    else {
                        continue;
                    };
                    let mut outline = fill(part, gpui_kit::transparent_black());
                    outline.corner_radii = corners;
                    outline.border_widths = borders;
                    outline.border_color = rgb(t.colors.bright).into();
                    window.paint_quad(outline);
                }
            }
        }
    });
}

/// Left and right of a clip in its lane.
fn clip_extent(clip: &Clip, px_per_beat: f32, scroll_x: f32) -> (f32, f32) {
    let left = (clip.start_beat as f32) * px_per_beat - scroll_x;
    let width = ((clip.length_beats.max(0.01) as f32) * px_per_beat).max(theme().clip.min_w);
    (left, left + width)
}

/// Width of the zones at the start and end of a clip that resize it, if it has room for them.
fn clip_edges(width: f32) -> Option<(f32, f32)> {
    (width >= 8.0).then(|| (6.0_f32.min(width * 0.4), 7.0_f32.min(width * 0.4)))
}

/// What a press at a position in the lane of a track is about. Where clips meet, that is the edge
/// of the selected one.
fn clip_to_press<H: DawHost>(
    app: &DawApp<H>,
    track_id: TrackId,
    local: Point<Pixels>,
    row_h: f32,
) -> Option<ClipLaneHit> {
    let track = app.project.track(track_id)?;
    let (x, y) = (f32::from(local.x), f32::from(local.y));
    let view = &app.arrangement.view;
    let is_selected = |clip: &Clip| {
        let clip = (track_id, clip.id);
        app.project.selected_clips.contains(&clip) || app.project.selected_clip == Some(clip)
    };
    hit_test_selected_first(track, x, y, row_h, view.px_per_beat, view.scroll_x, is_selected)
}

fn hit_test_selected_first(
    track: &Track,
    local_x: f32,
    local_y: f32,
    row_h: f32,
    px_per_beat: f32,
    scroll_x: f32,
    is_selected: impl Fn(&Clip) -> bool,
) -> Option<ClipLaneHit> {
    let hit = hit_test_track_lane(track, local_x, local_y, row_h, px_per_beat, scroll_x)?;
    let selected = track.clips.iter().filter(|clip| is_selected(clip)).filter_map(|clip| {
        let (left, right) = clip_extent(clip, px_per_beat, scroll_x);
        Some(ResizableSpan { item: clip, left, right, edges: clip_edges(right - left)? })
    });
    let on_edge = matches!(hit.zone, ArrHoverZone::ResizeLeft | ArrHoverZone::ResizeRight);
    let Some((clip, edge)) = selected_edge_at(selected, local_x, on_edge) else {
        return Some(hit);
    };
    Some(ClipLaneHit {
        clip_id: clip.id,
        start_beat: clip.start_beat,
        length_beats: clip.length_beats,
        zone: match edge {
            MidiNoteResizeEdge::Start => ArrHoverZone::ResizeLeft,
            MidiNoteResizeEdge::End => ArrHoverZone::ResizeRight,
        },
    })
}

fn hit_test_track_lane(
    track: &Track,
    local_x: f32,
    local_y: f32,
    row_h: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<ClipLaneHit> {
    let sizes = &theme().clip;
    if local_y < sizes.gap || local_y > row_h - sizes.gap {
        return None;
    }
    for clip in track.clips.iter().rev() {
        let (left, right) = clip_extent(clip, px_per_beat, scroll_x);
        if local_x < left || local_x > right {
            continue;
        }
        let edges = clip_edges(right - left);
        let zone = if edges.is_some_and(|(_, end)| local_x >= right - end) {
            ArrHoverZone::ResizeRight
        } else if edges.is_some_and(|(start, _)| local_x <= left + start) {
            ArrHoverZone::ResizeLeft
        } else if local_y <= sizes.gap + theme().control.small {
            ArrHoverZone::Title
        } else {
            ArrHoverZone::Body
        };
        return Some(ClipLaneHit {
            clip_id: clip.id,
            start_beat: clip.start_beat,
            length_beats: clip.length_beats,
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
    tracks_h + theme().stroke.thick + returns_h + track_total_height(&project.master)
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
                height: theme().arrangement.automation_lane_h,
                kind: ArrRowKind::Automation {
                    track_id: track.id,
                    lane_idx,
                },
            });
            *y += theme().arrangement.automation_lane_h;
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
        height: theme().stroke.thick,
        kind: ArrRowKind::ReturnDivider,
    });
    y += theme().stroke.thick;

    for (ret_idx, ret) in project.returns.iter().enumerate() {
        push_track_and_lanes(&mut row_specs, &mut y, ArrRowKind::Return(ret_idx), ret);
    }
    push_track_and_lanes(&mut row_specs, &mut y, ArrRowKind::Master, &project.master);

    (row_specs, y, natural_content_h)
}

/// Locate `(top, main_height, total_height_with_lanes)` for any User, Return, or Master track.
/// Zero heap allocations (mirrors `build_arrangement_rows` geometry on the stack).
pub fn arrangement_track_y_range(
    project: &Project,
    track_id: TrackId,
    view_h: f32,
) -> Option<(f32, f32, f32)> {
    let mut y = 0.0f32;
    for track in &project.tracks {
        let mh = track_main_height(track);
        let th = track_total_height(track);
        if track.id == track_id {
            return Some((y, mh, th));
        }
        y += th;
    }

    let natural_content_h = arrangement_natural_content_height(project);
    let gap_h = if view_h > 1.0 {
        (view_h - natural_content_h).max(0.0)
    } else {
        0.0
    };
    if gap_h > 0.5 {
        y += gap_h;
    }
    y += theme().stroke.thick;

    for ret in &project.returns {
        let mh = track_main_height(ret);
        let th = track_total_height(ret);
        if ret.id == track_id {
            return Some((y, mh, th));
        }
        y += th;
    }

    if project.master.id == track_id {
        return Some((
            y,
            track_main_height(&project.master),
            track_total_height(&project.master),
        ));
    }
    None
}

pub fn render_arrangement_panel<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let t = theme();
    let p = &t.colors;
    let bpm = app.project.bpm.max(1.0);
    let bpb = app.project.beats_per_bar.max(1);
    let px_per_beat = app.arrangement.view.px_per_beat;
    let scroll_x = app.arrangement.view.scroll_x;
    let view_w = app.arrangement.view.width();
    let current_beat = app.current_playhead_beat();
    let playhead_x = app.arrangement.view.beat_to_local_x(current_beat);

    let selected_id = app.project.selected_track;
    let selected_clip = app.project.selected_clip;
    let selected_clips = &app.project.selected_clips;
    let hovered_clip = app
        .hover.clip
        .map(|(tid, cid, _)| (tid, cid));
    let time_selection = app.selection.time;
    let grid = app.arrangement.grid;
    let grid_step = app.arrangement_grid_step();
    let grid_line_step = grid.line_step_beats(px_per_beat, bpb);
    let plugins = &app.scanned_plugins;
    let overlay_active = app.overlay_active();
    let overlay_layout = Rc::clone(&app.overlay_layout);

    let renaming_arr = app
        .renaming_track
        .as_ref()
        .filter(|r| r.location == TrackPanel::Arrangement)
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
    let track_drop = app.track_drop_in(TrackPanel::Arrangement);
    let raw_view_h = f32::from(app.arrangement.bounds.get().size.height);
    let (row_specs, total_content_h, natural_content_h) =
        build_arrangement_rows(&app.project, raw_view_h);
    let eff_view_h = measured_or(raw_view_h, UNMEASURED_H);
    let scroll_y = app.arrangement_scroll_y();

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
                    .hover.clip
                    .filter(|(tid, _, _)| *tid == track.id)
                    .map(|(_, _, z)| z);
                let track_time_sel =
                    time_selection.filter(|s| app.time_selection_includes_track(s, track.id));
                let time_range = time_selection
                    .filter(|s| s.is_range())
                    .map(|_| track_time_sel.map_or((0.0, 0.0), |s| (s.start(), s.end())));
                track_rows.push(
                    render_user_track_row(
                        track,
                        idx + 1,
                        selected_id,
                        selected_clip,
                        selected_clips,
                        time_range,
                        hovered_clip,
                        hovered_zone,
                        track_time_sel,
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
                        app.waveforms.arrangement.clone(),
                        cx,
                    )
                    .into_any_element(),
                );
            }
            ArrRowKind::ReturnGap => {
                // Free space below the tracks: dropping something here adds a track for it.
                track_rows.push(
                    div()
                        .id("arr-new-track-area")
                        .flex_none()
                        .w_full()
                        .h(px(spec.height))
                        .drag_over::<BrowserItem>(move |style, _, _, _| {
                            style.border(px(t.stroke.thick)).border_color(rgb(p.accent))
                        })
                        .on_drop(cx.listener(|this, item: &BrowserItem, window, cx| {
                            let beat = drop_beat(this, window);
                            this.add_browser_item(item, None, beat, cx);
                        }))
                        .test_support()
                        .into_any_element(),
                );
            }
            ArrRowKind::ReturnDivider => {
                track_rows.push(
                    div()
                        .flex_none()
                        .w_full()
                        .h(px(t.stroke.thick))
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

    let loop_enabled = app.project.loop_enabled;
    let loop_start_beat = app.project.loop_start_beat;
    let loop_end_beat = app.project.loop_end_beat();
    let loop_selected = app.selection.loop_region;
    let loop_x0 = app.arrangement.view.beat_to_local_x(loop_start_beat);
    let loop_x1 = app.arrangement.view.beat_to_local_x(loop_end_beat);
    let insert_marker_x = app
        .arrangement.view
        .beat_to_local_x(app.effective_insert_marker_beat());
    let selection_range_x = app.selection.time.filter(|s| s.is_range()).map(|s| {
        (
            app.arrangement.view.beat_to_local_x(s.start()),
            app.arrangement.view.beat_to_local_x(s.end()),
        )
    });
    let lane_bounds_cell = app.arrangement.view.bounds.clone();
    let tracks_bounds_cell = app.arrangement.bounds.clone();
    let marquee_rect = match app.drag.state {
        Some(DragState::MarqueeSelectClips {
            start_content_x,
            start_content_y,
            current_window_x,
            current_window_y,
            has_dragged: true,
            ..
        }) => {
            let tracks_b = app.arrangement.bounds.get();
            let tracks_h = f32::from(tracks_b.size.height);
            let scroll_y = app.arrangement_scroll_y();
            let x0 = start_content_x - scroll_x;
            let x1 = app.arrangement.view.local_x(current_window_x);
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
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                this.activate_panel(ActivePanel::Arrangement, cx);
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
                            let w = (f32::from(bounds.size.width) - t.timeline.header_w).max(0.0);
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
                    cx,
                ))
                // 1.5. Arrangement Scrub Area (below Loop Region, directly above tracks)
                .child(render_scrub_area_row(
                    bpb,
                    px_per_beat,
                    scroll_x,
                    view_w,
                    insert_marker_x,
                    selection_range_x,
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
                                        this.activate_panel(ActivePanel::Arrangement, cx);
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
                                        let lx = this.arrangement.view.local_x(ev.position.x);
                                        if lx >= 0.0 && lx <= this.arrangement.view.width() {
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
                        .child(
                            OverlayScrollbar::new(
                                "arr-vscroll",
                                Axis::Vertical,
                                raw_view_h,
                                natural_content_h,
                                scroll_y,
                            )
                            .inset(px(t.timeline.header_w + t.stroke.thin))
                            .on_drag_start(cx.processor(|this, drag, _, _| {
                                this.drag.state = Some(DragState::Scroll {
                                    bar: Scrollbar::Arrangement,
                                    drag,
                                });
                            })),
                        )
                        .when_some(track_drop, |el, drop| {
                            el.child(track_drop_line(Axis::Vertical, drop.line))
                        })
                        .when_some(marquee_rect, |el, (mx, my, mw, mh)| {
                            el.child(
                                div()
                                    .absolute()
                                    .left(px(mx))
                                    .top(px(my))
                                    .w(px(mw))
                                    .h(px(mh))
                                    .bg(tint(t.colors.selection, t.opacity.marquee))
                                    .border(px(t.stroke.thin))
                                    .border_color(rgb(t.colors.selection)),
                            )
                        }),
                )
                // 2.5. Arrangement Loop Region vertical boundary lines across tracks
                .when(loop_enabled || loop_selected, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(t.timeline.ruler_h + t.timeline.lane_h))
                            .bottom_0()
                            .left_0()
                            .right(px(t.timeline.header_w))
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
                                            tint(t.colors.region_edge, t.opacity.loop_edge)
                                        } else {
                                            tint(t.colors.text_muted, t.opacity.loop_edge_off)
                                        };
                                        if loop_enabled {
                                            let vis_l = loop_x0.clamp(0.0, bw);
                                            let vis_r = loop_x1.clamp(vis_l, bw);
                                            let tint_h = (bh - t.timeline.lane_h).max(0.0);
                                            if vis_r > vis_l && tint_h > 0.0 {
                                                window.paint_quad(fill(
                                                    Bounds::new(
                                                        point(px(ox + vis_l), px(oy + t.timeline.lane_h)),
                                                        size(px(vis_r - vis_l), px(tint_h)),
                                                    ),
                                                    tint(t.colors.selection, t.opacity.loop_fill),
                                                ));
                                            }
                                        }
                                        let loop_x = (loop_x0, loop_x1);
                                        paint_region_edges(window, bounds, loop_x, line_color);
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
                            .right(px(t.timeline.header_w))
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(px(playhead_x))
                                    .w(px(t.stroke.thick))
                                    .bg(rgb(p.accent)),
                            ),
                    )
                }),
        )
}

/// Beat under the pointer, on the grid. Track headers count as the start.
fn drop_beat<H: DawHost>(app: &DawApp<H>, window: &Window) -> f64 {
    let local_x = app.arrangement.view.local_x(window.mouse_position().x);
    if local_x > app.arrangement.view.width() {
        return 0.0;
    }
    let beat = app.arrangement.view.beat_at_local_x(local_x);
    DawApp::<H>::snap_beat(beat, app.arrangement_snap_beats())
}

fn render_arrangement_toolbar<H: DawHost>(
    grid: GridSettings,
    grid_step: f64,
    beats_per_bar: u32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let app_snap = cx.entity().downgrade();
    panel_header()
        .pr(px(header_end_inset()))
        .child(panel_title("Arrangement"))
        .child(
            GridSelect::new("arr-grid", grid, grid_step, beats_per_bar).on_change(
                move |next, _w, cx| {
                    let _ = app_snap.update(cx, |this, cx| {
                        this.activate_panel(ActivePanel::Arrangement, cx);
                        this.set_arrangement_grid(next, cx);
                    });
                },
            ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_loop_region_row<H: DawHost>(
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    loop_enabled: bool,
    loop_selected: bool,
    loop_x0: f32,
    loop_x1: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let bpb = beats_per_bar.max(1) as f32;
    let px_per_bar = (px_per_beat * bpb).max(1.0);
    let mut bar_step = 1usize;
    while (bar_step as f32) * px_per_bar < t.timeline.scrub_tick_w {
        bar_step *= 2;
    }
    let first_bar = ((scroll_x / px_per_bar).floor().max(0.0) as usize / bar_step) * bar_step;
    let visible_bars = ((view_w + 160.0) / px_per_bar).ceil() as usize + bar_step;
    let end_bar = first_bar + visible_bars;
    let bpb_usize = beats_per_bar as usize;


    div()
        .id("arrangement-loop-row")
        .flex_none()
        .h(px(t.timeline.lane_h))
        .w_full()
        .bg(rgb(p.bg_dark))
        .border_b(px(t.stroke.thin))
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
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                        this.activate_panel(ActivePanel::Arrangement, cx);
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
                                let tick_color = rgb(t.colors.border_faint);
                                let mut bar = first_bar;
                                while bar <= end_bar {
                                    let tx = ((bar * bpb_usize) as f32) * px_per_beat - scroll_x;
                                    if tx > bw + 4.0 {
                                        break;
                                    }
                                    if tx >= -1.0 {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(px(ox + tx), px(oy)),
                                                size(px(t.stroke.thin), px(bh)),
                                            ),
                                            tick_color,
                                        ));
                                    }
                                    bar += bar_step;
                                }

                                let vis_l = loop_x0.clamp(0.0, bw);
                                let vis_r = loop_x1.clamp(vis_l, bw);
                                if vis_r > vis_l {
                                    let bar_bg = if loop_enabled {
                                        rgb(p.bg_selected)
                                    } else {
                                        rgb(t.colors.bg_lane)
                                    };
                                    let border_col = if loop_selected {
                                        rgb(t.colors.region_edge)
                                    } else if loop_enabled {
                                        rgb(t.colors.text_muted)
                                    } else {
                                        rgb(p.border_strong)
                                    };
                                    let mut q = fill(
                                        Bounds::new(
                                            point(px(ox + vis_l), px(oy + t.stroke.thin)),
                                            size(px(vis_r - vis_l), px((bh - 2.0 * t.stroke.thin).max(2.0))),
                                        ),
                                        bar_bg,
                                    );
                                    q.border_widths = Edges::all(px(t.stroke.thin));
                                    q.border_color = border_col.into();
                                    window.paint_quad(q);
                                }

                                let marker_color: Hsla = if loop_enabled || loop_selected {
                                    rgb(t.colors.region_edge).into()
                                } else {
                                    rgb(t.colors.text_muted).into()
                                };
                                if loop_x0 >= -12.0 && loop_x0 <= bw + 12.0 {
                                    paint_region_marker_triangle(
                                        ox + loop_x0 + t.stroke.thin,
                                        oy + t.space.s2,
                                        t.timeline.handle_w,
                                        (bh - 2.0 * t.space.s2).max(4.0),
                                        true,
                                        marker_color,
                                        window,
                                    );
                                }
                                if loop_x1 >= -12.0 && loop_x1 <= bw + 12.0 {
                                    paint_region_marker_triangle(
                                        ox + loop_x1 - t.stroke.thin,
                                        oy + t.space.s2,
                                        t.timeline.handle_w,
                                        (bh - 2.0 * t.space.s2).max(4.0),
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
                .child(RegionHandles::new(
                    "arr-loop-region",
                    (loop_x0, loop_x1),
                    view_w,
                    cx.processor(|this, press: RegionPress, _w, cx| {
                        let ev = &press.event;
                        if press.handle == RegionHandle::Whole {
                            if is_pan_mod(&ev.modifiers) {
                                this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                                return;
                            }
                            if ev.click_count >= 2 {
                                this.selection.loop_region = true;
                                this.toggle_loop(cx);
                                return;
                            }
                        }
                        this.start_drag_loop_region(press.handle, ev.position.x, cx);
                    }),
                )),
        )
        // Right header-column cap aligned with Track Headers
        .child(
            header_cap(p.border)
                .id("arrangement-loop-header-cap")
                                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.activate_panel(ActivePanel::Arrangement, cx);
                        this.toggle_loop(cx);
                    }),
                )
                .child(cap_title("LOOP", t.text.label, if loop_enabled { p.text_primary } else { p.text_muted })),
        )
}

/// The part of a row above the tracks that is over their headers.
fn header_cap(border: u32) -> Div {
    let t = theme();
    div()
        .flex_none()
        .w(px(t.timeline.header_w))
        .h_full()
        .px(px(t.space.s8))
        .bg(rgb(t.colors.bg_dark))
        .border_l(px(t.stroke.thin))
        .border_color(rgb(border))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
}

fn cap_title(title: &'static str, size: f32, color: u32) -> impl IntoElement {
    div()
        .text_size(px(size))
        .font_weight(theme().weight.strong)
        .text_color(rgb(color))
        .child(title)
}

#[allow(clippy::too_many_arguments)]
fn render_scrub_area_row<H: DawHost>(
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    _view_w: f32,
    insert_marker_x: f32,
    selection_range_x: Option<(f32, f32)>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;

    div()
        .id("arrangement-scrub-row")
        .flex_none()
        .h(px(t.timeline.lane_h))
        .w_full()
        .bg(rgb(t.colors.bg_ruler))
        .border_b(px(t.stroke.thin))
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
                .hover(|s| s.bg(rgb(t.colors.bg_ruler_hover)))
                .active(|s| s.bg(rgb(t.colors.bg_ruler_hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                        this.activate_panel(ActivePanel::Arrangement, cx);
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
                            paint_scrub_area_canvas(
                                bounds,
                                beats_per_bar,
                                px_per_beat,
                                scroll_x,
                                selection_range_x,
                                Some(insert_marker_x),
                                window,
                            );
                        },
                    )
                    .size_full(),
                ),
        )
        // Right header-column cap aligned with Track Headers
        .child(
            header_cap(p.border)
                .id("arrangement-scrub-header-cap")
                                .child(cap_title("SCRUB", t.text.label, p.text_muted)),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_time_ruler<H: DawHost>(
    bpm: f64,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
    lane_bounds_cell: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let ticks = bar_ticks(bpm, beats_per_bar, px_per_beat, scroll_x, view_w);
    div()
        .flex_none()
        .h(px(t.timeline.ruler_h))
        .w_full()
        .bg(rgb(p.bg_dark))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        // Left Time Ruler area (click & drag to scrub playhead)
        .child(
            div().flex_1().h_full().overflow_hidden().child(
                TimeRuler::new("arrangement-time-ruler", ticks)
                    .label_size(t.text.label)
                    .track_bounds(lane_bounds_cell)
                    .on_press(cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                        this.press_time_ruler(ActivePanel::Arrangement, 0.0, true, ev, cx);
                    })),
            ),
        )
        // Right header-column cap
        .child(
            header_cap(p.border_strong)
                .pr(px(end_inset(t.timeline.ruler_h, t.control.small)))
                .child(cap_title("TRACKS", t.text.label, p.text_muted))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(t.space.s4))
                        .child(
                            button("btn-quick-add-audio", "+Audio")
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.add_track(TrackKind::Audio, cx);
                                })),
                        )
                        .child(
                            button("btn-quick-add-midi", "+MIDI")
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.add_track(TrackKind::Midi, cx);
                                })),
                        ),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_user_track_row<H: DawHost>(
    track: &Track,
    track_number: usize,
    selected_id: TrackId,
    selected_clip: Option<(TrackId, ClipId)>,
    selected_clips: &BTreeSet<(TrackId, ClipId)>,
    time_range: Option<(f64, f64)>,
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
    waveform_tiles: WaveformTiles,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let track_id = track.id;
    let track_kind = track.kind;
    let row_h = track_main_height(track);
    let expanded = track.automation_lanes_visible();
    let collapsed = track.collapsed;
    // Puts the controls at the bottom of a track that is as low as it can be, and keeps them in
    // place when it unfolds.
    let controls_gap = t.arrangement.track_h - 2.0 * (t.space.s4 + t.control.small);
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
        time_range,
        hovered_clip,
        px_per_beat,
        scroll_x,
        view_w,
        true,
    );

    let track_time_sel = time_selection;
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
        .border_b(px(t.stroke.thin))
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
                    if this.drag.state.is_some() {
                        return;
                    }
                    let local = ev.position - lane_rect_hover.get().origin;
                    let next = clip_to_press(this, track_id, local, row_h)
                        .map(|hit| (track_id, hit.clip_id, hit.zone));
                    if this.hover.clip != next {
                        this.hover.clip = next;
                        this.notify_arrangement(cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.activate_panel(ActivePanel::Arrangement, cx);
                        this.last_rename_location = TrackPanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        let local = ev.position - lane_rect_down.get().origin;
                        if let Some(hit) = clip_to_press(this, track_id, local, row_h) {
                            let clip_id = hit.clip_id;
                            let start_beat = hit.start_beat;
                            let length_beats = hit.length_beats;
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
                                    this.drag.state = Some(DragState::ResizeClipRight {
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
                                    this.drag.state = Some(DragState::ResizeClipLeft {
                                        track_id,
                                        clip_id,
                                        orig_start_beat: start_beat,
                                        orig_length_beats: length_beats,
                                        start_x: ev.position.x,
                                    });
                                }
                                ArrHoverZone::Title => {
                                    if ev.modifiers.shift {
                                        this.select_clip_with_shift(track_id, clip_id, true, cx);
                                        return;
                                    }
                                    if !this.project.selected_clips.contains(&(track_id, clip_id)) {
                                        this.select_clip(track_id, clip_id, cx);
                                    } else {
                                        this.clear_time_selection(cx);
                                    }
                                    this.snapshot_selected_clips_for_drag();
                                    let label = if this.project.selected_clips.len() > 1 {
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
                                    this.drag.last_scroll = std::time::Instant::now();
                                    this.drag.state = Some(DragState::MoveClip {
                                        track_id,
                                        clip_id,
                                        start_beat,
                                        start_x: ev.position.x,
                                        start_scroll_x: this.arrangement.view.scroll_x,
                                        current_x: ev.position.x,
                                        has_dragged: false,
                                    });
                                }
                                ArrHoverZone::Body => {
                                    if ev.modifiers.shift {
                                        this.select_clip_with_shift(track_id, clip_id, true, cx);
                                        return;
                                    }
                                    this.start_marquee_select_clips(
                                        Some(track_id),
                                        ev.position,
                                        false,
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
                        .border(px(t.stroke.thick))
                        .border_color(rgb(p.accent))
                        .bg(rgb(t.colors.bg_drop))
                })
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    let snapped_beat = drop_beat(this, window);
                    this.import_files(Some(track_id), paths.paths().to_vec(), snapped_beat, cx);
                }))
                .drag_over::<BrowserItem>(move |style, _, _, _| {
                    style
                        .border(px(t.stroke.thick))
                        .border_color(rgb(p.accent))
                        .bg(rgb(t.colors.bg_drop))
                })
                .on_drop(cx.listener(move |this, item: &BrowserItem, window, cx| {
                    let beat = drop_beat(this, window);
                    this.add_browser_item(item, Some(track_id), beat, cx);
                }))
                // The commands of the menu are about the arrangement.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _: &MouseDownEvent, _w, cx| {
                        if this.drag.state.is_none() {
                            this.activate_panel(ActivePanel::Arrangement, cx);
                        }
                    }),
                )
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
                                    st.arrangement.view.px_per_beat,
                                    st.arrangement.view.scroll_x,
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
                                    if this.selection.time.is_some() {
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
                                    if this.project.selected_clips.contains(&(track_id, clip_id))
                                        && this.project.selected_clips.len() > 1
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
                                    if this.selection.time.is_some_and(|s| s.is_range())
                                        || this.project.selected_clips.len() > 1
                                        || this.project.selected_clips.contains(&(track_id, clip_id))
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
                            PopupMenuItem::new("Add Audio Clip (Load File…)").on_click(
                                move |_, _w, cx| {
                                    let _ = a_clip.update(cx, |this, cx| {
                                        let beat = this.effective_insert_marker_beat();
                                        this.import_files_dialog(track_id, beat, cx);
                                    });
                                },
                            ),
                        ),
                        TrackKind::Midi => menu
                            .item(PopupMenuItem::new("Add MIDI Clip").on_click(
                                move |_, _w, cx| {
                                    let _ = a_clip.update(cx, |this, cx| {
                                        let beat = this.effective_insert_marker_beat();
                                        this.add_midi_clip(track_id, beat, cx);
                                    });
                                },
                            ))
                            .item(PopupMenuItem::new("Import MIDI File…").on_click(
                                move |_, _w, cx| {
                                    let _ = a_midi_file.update(cx, |this, cx| {
                                        let beat = this.effective_insert_marker_beat();
                                        this.import_files_dialog(track_id, beat, cx);
                                    });
                                },
                            )),
                        _ => menu,
                    };

                    let m = m
                        .separator()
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
                                        TrackPanel::Arrangement,
                                        cx,
                                    );
                                });
                            }),
                        );
                    append_track_moves(m, track_id, TrackPanel::Arrangement, &app_lane, cx).item(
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
                            );
                            paint_track_clips_in_canvas(
                                &waveform_tiles,
                                &paint_clips,
                                bounds,
                                bpm,
                                px_per_beat,
                                scroll_x,
                                false,
                                window,
                                cx,
                            );
                            paint_time_selection_overlay(
                                f32::from(bounds.origin.x),
                                f32::from(bounds.origin.y),
                                f32::from(bounds.size.width),
                                f32::from(bounds.size.height),
                                px_per_beat,
                                scroll_x,
                                track_time_sel.map(|sel| (sel.start(), sel.end(), sel.is_range())),
                                window,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                // Live red recording clip overlay (Ableton Live style)
                .when_some(live_rec_el, |el, rec_el| el.child(rec_el)),
        )
        // Right-Anchored Track Header (drag to move the track)
        .child(
            div()
                .id(("arr-header", track_id.0))
                .relative()
                .flex_none()
                .w(px(t.timeline.header_w))
                .h_full()
                .bg(if is_selected {
                    rgb(p.bg_selected)
                } else {
                    rgb(p.bg_surface)
                })
                .border_l(px(t.stroke.thin))
                .border_color(rgb(p.border_strong))
                .flex()
                .flex_row()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        this.activate_panel(ActivePanel::Arrangement, cx);
                        if is_pan_mod(&ev.modifiers) {
                            cx.stop_propagation();
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.clear_time_selection(cx);
                        this.select_track_in(track_id, TrackPanel::Arrangement, cx);
                        this.press_track(track_id, TrackPanel::Arrangement, ev.position);
                    }),
                )
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.border(px(t.stroke.thick)).border_color(rgb(p.accent))
                })
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, _w, cx| {
                    this.import_files(Some(track_id), paths.paths().to_vec(), 0.0, cx);
                }))
                .drag_over::<BrowserItem>(move |style, _, _, _| {
                    style.border(px(t.stroke.thick)).border_color(rgb(p.accent))
                })
                .on_drop(cx.listener(move |this, item: &BrowserItem, _w, cx| {
                    this.add_browser_item(item, Some(track_id), 0.0, cx);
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
                                        TrackPanel::Arrangement,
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
                        );
                    let m = append_track_moves(m, track_id, TrackPanel::Arrangement, &app_hdr, cx);
                    let m = append_mpe_switch(m, track_id, &app_hdr, cx)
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
                        .w(px(t.parts.color_strip))
                        .h_full()
                        .bg(track_rgb(track.color)),
                )
                // Header body: top row (name + kind badge), bottom row (M / S + horizontal volume
                // slider, hidden while collapsed)
                .child(
                    div()
                        .flex_1()
                        .p(px(t.space.s4))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(t.space.s4))
                                // Fold arrow: unfold to reveal automation choosers + lanes
                                .child(
                                    fold_arrow(
                                        ("arr-fold", track_id.0),
                                        expanded,
                                        if has_lanes { p.automation } else { p.text_muted },
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _w, cx| {
                                            cx.stop_propagation();
                                            this.toggle_track_automation_expanded(track_id, cx);
                                        }),
                                    ),
                                )
                                .child(track_name(track, rename_input, cx))
                                .child(KindLabel::new(match track.kind {
                                    TrackKind::Audio => "AUDIO",
                                    TrackKind::Midi => "MIDI",
                                    _ => "",
                                })),
                        )
                        .when(!collapsed, |el| el.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(t.space.s8))
                                // Fixed offset: controls stay put when the track unfolds.
                                .mt(px(controls_gap))
                                .child(
                                    track_controls(div(), cx)
                                        .flex_none()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(t.space.s4))
                                        .child(mute_pill(
                                            "arr-mute",
                                            track_number.to_string(),
                                            track,
                                            cx,
                                        ))
                                        .child(solo_pill(
                                            "arr-solo",
                                            track,
                                            cx,
                                        ))
                                        .child(arm_pill(
                                            "arr-arm",
                                            track,
                                            cx,
                                        )),
                                )
                                // Horizontal volume slider
                                .child(volume_h_slider(
                                    ("arr-vol", track_id.0),
                                    track_id,
                                    track.volume,
                                    cx,
                                )),
                        ))
                        // Unfolded: automation device / parameter choosers + add-lane button
                        .when_some(automation_choosers, |el, choosers| {
                            el.child(track_controls(div(), cx).mt(px(t.space.s8)).child(choosers))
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
                        .h(px(t.arrangement.resize_handle_h))
                        .cursor(CursorStyle::ResizeUpDown)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                this.activate_panel(ActivePanel::Arrangement, cx);
                                this.begin_track_height_drag(track_id, ev.position.y, cx);
                            }),
                        ),
                ),
        )
}

/// Return or Master track row rendered inside the unified Arrangement scroll stack.
fn render_fixed_track_row<H: DawHost>(
    track: &Track,
    return_index: Option<usize>,
    selected_id: TrackId,
    rename_input: Option<&Entity<InputState>>,
    plugins: &Arc<[PluginDescriptor]>,
    automation_choosers: Option<AnyElement>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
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
            el.border_b(px(t.stroke.thin)).border_color(rgb(p.border))
        })
        .flex()
        .flex_row()
        .drag_over::<BrowserItem>(move |style, _, _, _| {
            style.border(px(t.stroke.thick)).border_color(rgb(p.accent))
        })
        .on_drop(cx.listener(move |this, item: &BrowserItem, window, cx| {
            let beat = drop_beat(this, window);
            this.add_browser_item(item, Some(track_id), beat, cx);
        }))
        .test_support()
        // Dimmed left lane (overlaid by the panel's single continuous playhead line)
        .child({
            let bus_lane = div()
                .id(("arr-bus-lane", track_id.0))
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(if is_master {
                    rgb(t.colors.bg_inset)
                } else {
                    rgb(t.colors.bg_dark)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        this.activate_panel(ActivePanel::Arrangement, cx);
                        if is_pan_mod(&ev.modifiers) {
                            cx.stop_propagation();
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.clear_time_selection(cx);
                        this.select_track_in(track_id, TrackPanel::Arrangement, cx);
                    }),
                );
            if !is_master {
                bus_lane
                    .context_menu(move |menu, _w, cx| {
                        let a_rename = app_lane.clone();
                        let a_ret = app_lane.clone();
                        let a_del = app_lane.clone();
                        let m = menu.item(PopupMenuItem::new("Rename Return Track").on_click(
                            move |_, _w, cx| {
                                let _ = a_rename.update(cx, |this, cx| {
                                    this.request_rename_track(
                                        track_id,
                                        TrackPanel::Arrangement,
                                        cx,
                                    );
                                });
                            },
                        ));
                        append_track_moves(m, track_id, TrackPanel::Arrangement, &app_lane, cx)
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
        // Right-Anchored Header
        .child(
            div()
                .id(("arr-bus-header", track_id.0))
                .flex_none()
                .w(px(t.timeline.header_w))
                .h_full()
                .bg(if is_selected {
                    rgb(p.bg_selected)
                } else if is_master {
                    rgb(t.colors.bg_panel)
                } else {
                    rgb(p.bg_surface)
                })
                .border_l(px(t.stroke.thin))
                .border_color(rgb(p.border_strong))
                .flex()
                .flex_row()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        this.activate_panel(ActivePanel::Arrangement, cx);
                        if is_pan_mod(&ev.modifiers) {
                            cx.stop_propagation();
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.clear_time_selection(cx);
                        this.select_track_in(track_id, TrackPanel::Arrangement, cx);
                        this.press_track(track_id, TrackPanel::Arrangement, ev.position);
                    }),
                )
                .context_menu(move |menu, window, cx| {
                    let a_rename = app_hdr.clone();
                    let a_ret = app_hdr.clone();
                    let a_del = app_hdr.clone();
                    let mut m = menu;
                    if !is_master {
                        m = m.item(PopupMenuItem::new("Rename Return Track").on_click(
                            move |_, _w, cx| {
                                let _ = a_rename.update(cx, |this, cx| {
                                    this.request_rename_track(
                                        track_id,
                                        TrackPanel::Arrangement,
                                        cx,
                                    );
                                });
                            },
                        ));
                        m = append_track_moves(m, track_id, TrackPanel::Arrangement, &app_hdr, cx)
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
                        .w(px(t.parts.color_strip))
                        .h_full()
                        .bg(track_rgb(track.color)),
                )
                .child(
                    div()
                        .flex_1()
                        .p(px(t.space.s4))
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
                                .gap(px(t.space.s4))
                                .child(
                                    fold_arrow(
                                        ("arr-fold", track_id.0),
                                        expanded,
                                        if has_lanes { p.automation } else { p.text_muted },
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _w, cx| {
                                            cx.stop_propagation();
                                            this.toggle_track_automation_expanded(track_id, cx);
                                        }),
                                    ),
                                )
                                .child(track_name(track, rename_input, cx))
                                .when(!is_master, |el| {
                                    let ret_label = return_index
                                        .map(return_track_letter)
                                        .unwrap_or_else(|| "R".to_string());
                                    el.child(
                                        track_controls(div(), cx)
                                            .flex_none()
                                            .flex()
                                            .flex_row()
                                            .gap(px(t.space.s4))
                                            .child(mute_pill(
                                                "arr-ret-mute",
                                                ret_label,
                                                track,
                                                cx,
                                            ))
                                            .child(solo_pill(
                                                "arr-ret-solo",
                                                track,
                                                cx,
                                            )),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .mt(px(t.space.s4))
                                .child(volume_h_slider(
                                    ("arr-bus-vol", track_id.0),
                                    track_id,
                                    track.volume,
                                    cx,
                                )),
                        )
                        .when_some(automation_choosers, |el, choosers| {
                            el.child(track_controls(div(), cx).mt(px(t.space.s8)).child(choosers))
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
    let t = theme();
    let start_beat = rec.start_beat();
    let len_beats = (current_beat - start_beat).max(0.0);
    let x = (start_beat as f32) * px_per_beat - scroll_x;
    let w = (len_beats as f32 * px_per_beat).max(t.clip.min_w);
    if x + w < -20.0 || x > view_w + 40.0 {
        return None;
    }

    let body: AnyElement = match rec {
        ActiveTrackRecording::Audio(audio) => {
            let sr = audio.sample_rate.max(1) as f64;
            let beats_per_peak = (PEAK_BLOCK_SIZE as f64 / sr) * (bpm.max(1.0) / 60.0);
            let px_per_peak = (beats_per_peak as f32) * px_per_beat;
            let columns = PeakColumns::new(&audio.peaks, px_per_peak, -x..w.min(view_w - x));
            canvas(
                |_bounds, _w, _cx| {},
                move |bounds, _, window, _cx| {
                    columns.paint(bounds, tint(t.colors.record_text, t.opacity.record_wave).into(), window);
                },
            )
            .size_full()
            .into_any_element()
        }
        ActiveTrackRecording::Midi(midi) => {
            let notes = midi.notes(len_beats);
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
                    let note_h = (bh / (span + 2.0)).clamp(t.clip.note_min_h, t.clip.note_max_h);
                    let color = tint(t.colors.record_text, t.opacity.record_note);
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
            .top(px(t.clip.gap))
            .bottom(px(t.clip.gap))
            .left(px(x))
            .w(px(w))
            .rounded(px(t.radius.medium))
            .overflow_hidden()
            .bg(tint(t.colors.record_dim, t.opacity.record_fill))
            .border(px(t.stroke.thin))
            .border_color(rgb(t.colors.record_edge))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .h(px(t.control.small))
                    .px(px(t.space.s4))
                    // Inside the border of the clip.
                    .rounded_t(px(nested_radius(t.radius.medium, t.stroke.thin)))
                    .bg(rgb(t.colors.record))
                    .flex()
                    .items_center()
                    .truncate()
                    .text_size(px(t.text.label))
                    .font_weight(t.weight.strong)
                    .text_color(rgb(t.colors.bright))
                    .child(format!("{} {track_name} Rec", t.glyph.record)),
            )
            .child(div().flex_1().w_full().overflow_hidden().child(body))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use daw_core::{
        AutomationLane, AutomationTarget, ClipKind, MidiClip, MixerParam, Project,
    };
    use gpui_kit::{Bounds, Edges, point, px, size};

    use super::{
        ArrHoverZone, ArrRowKind, ClipShapes, apply_track_row_height, arrangement_natural_content_height,
        arrangement_track_y_range, automation_choosers_h, build_arrangement_rows,
        cut_outline, hit_test_selected_first, optimized_track_row_height, theme, track_main_height, track_total_height,
    };

    #[::core::prelude::v1::test]
    fn where_clips_meet_the_selected_one_is_resized() {
        use ArrHoverZone::{ResizeLeft, ResizeRight, Title};
        let mut project = Project::new_default(48_000);
        let track = project.tracks[0].id;
        let mut add = |start| {
            let midi = ClipKind::Midi(MidiClip::new(Vec::new()));
            project.add_clip(track, "Clip", start, 4.0, midi).unwrap()
        };
        let (first, second) = (add(0.0), add(4.0));
        let hit = |x: f32, selected: &[_]| {
            let is_selected = |clip: &daw_core::Clip| selected.contains(&clip.id);
            let track = project.track(track).unwrap();
            let y = theme().clip.gap + 1.0;
            hit_test_selected_first(track, x, y, 80.0, 25.0, 0.0, is_selected)
                .map(|hit| (hit.clip_id, hit.zone))
        };
        // They meet at 100.
        for (x, none, with_first, with_second) in [
            (96.0, (first, ResizeRight), (first, ResizeRight), (second, ResizeLeft)),
            (100.0, (second, ResizeLeft), (first, ResizeRight), (second, ResizeLeft)),
            (104.0, (second, ResizeLeft), (first, ResizeRight), (second, ResizeLeft)),
            // The rest of the other one stays in reach, to select it.
            (90.0, (first, Title), (first, Title), (first, Title)),
            (110.0, (second, Title), (second, Title), (second, Title)),
        ] {
            assert_eq!(hit(x, &[]), Some(none), "{x}");
            assert_eq!(hit(x, &[first]), Some(with_first), "{x}");
            assert_eq!(hit(x, &[second]), Some(with_second), "{x}");
        }
        // With both, each has its own side.
        assert_eq!(hit(96.0, &[first, second]), Some((first, ResizeRight)));
        assert_eq!(hit(104.0, &[first, second]), Some((second, ResizeLeft)));
        // Beside a clip, there is nothing to resize.
        assert_eq!(hit(202.0, &[second]), None);
    }

    #[test]
    fn an_outline_of_a_part_ends_in_straight_lines() {
        let shape = Bounds::new(point(px(100.0), px(0.0)), size(px(100.0), px(20.0)));
        let open = Edges { top: px(2.0), bottom: px(2.0), left: px(0.0), right: px(0.0) };
        let cut = |left: Option<f32>, right: Option<f32>| {
            cut_outline(shape, px(4.0), open, (left.map(px), right.map(px)), px(2.0))
        };
        // Left and right edge, radius on the left and on the right, line on the left and on the right.
        let parts = |cuts: (Option<f32>, Option<f32>)| {
            cut(cuts.0, cuts.1).map(|(part, corners, borders)| {
                [
                    part.left(), part.right(), corners.top_left, corners.top_right,
                    borders.left, borders.right,
                ]
                .map(f32::from)
            })
        };
        assert_eq!(parts((None, None)), Some([100.0, 200.0, 4.0, 4.0, 0.0, 0.0]));
        assert_eq!(parts((Some(120.0), None)), Some([120.0, 200.0, 0.0, 4.0, 2.0, 0.0]));
        assert_eq!(parts((Some(20.0), Some(150.0))), Some([100.0, 150.0, 4.0, 0.0, 0.0, 2.0]));
        // Where one repeat ends and the next one starts.
        assert_eq!(parts((Some(100.0), Some(200.0))), Some([100.0, 200.0, 4.0, 4.0, 2.0, 2.0]));
        assert_eq!(parts((Some(200.0), None)), None);
        assert_eq!(parts((None, Some(100.0))), None);
    }

    #[test]
    fn a_looped_clip_has_a_shape_for_each_repeat() {
        // Two and a half repeats: the last one ends with the clip.
        let shapes = ClipShapes::new(250.0, 100.0, 0.0, 3);
        assert_eq!(shapes.visible(0.0, 250.0), 0..3);
        assert_eq!(shapes.edges(1), (100.0, 200.0));
        assert_eq!(shapes.edges(2), (200.0, 250.0));
        // Only what is in view.
        assert_eq!(shapes.visible(110.0, 190.0), 1..2);

        // One shape without a loop, with tiny repeats, and for a sliver at the end.
        assert_eq!(ClipShapes::new(80.0, 100.0, 0.0, 1).edges(0), (0.0, 80.0));
        let tiny = ClipShapes::new(400.0, 4.0, 0.0, 100);
        assert_eq!((tiny.visible(200.0, 300.0), tiny.edges(0)), (0..1, (0.0, 400.0)));
        let sliver = ClipShapes::new(201.0, 100.0, 0.0, 3);
        assert_eq!(sliver.visible(200.5, 201.0), 1..2);
        assert_eq!(sliver.edges(1), (100.0, 201.0));

        // The first repeat is shorter when the clip starts within it.
        let cut = ClipShapes::new(180.0, 100.0, 70.0, 3);
        assert_eq!([cut.edges(0), cut.edges(1), cut.edges(2)], [(0.0, 30.0), (30.0, 130.0), (130.0, 180.0)]);
        assert_eq!(cut.visible(40.0, 120.0), 1..2);
    }

    #[::core::prelude::v1::test]
    fn track_row_height_resizes_clamps_and_collapses() {
        let mut project = Project::new_default(48_000);
        let track = &mut project.tracks[0];
        assert_eq!(track_main_height(track), theme().arrangement.track_h);

        assert!(apply_track_row_height(track, 150.0, false));
        assert_eq!(track_main_height(track), 150.0);
        assert!(apply_track_row_height(track, 10_000.0, false));
        assert_eq!(track_main_height(track), theme().arrangement.track_max_h);

        // Scrolling never collapses; it stops at the default minimum.
        assert!(apply_track_row_height(track, 0.0, false));
        assert_eq!(track_main_height(track), theme().arrangement.track_h);
        assert!(!track.collapsed);

        // Dragging well below the minimum collapses, keeping the resized height for later.
        track.height = Some(120.0);
        assert!(apply_track_row_height(track, 30.0, true));
        assert!(track.collapsed);
        assert_eq!(track_main_height(track), theme().arrangement.track_collapsed_h);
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
        assert_eq!(track_main_height(track), theme().arrangement.track_h + automation_choosers_h());
        assert_eq!(
            track_total_height(track),
            theme().arrangement.track_h + automation_choosers_h() + theme().arrangement.automation_lane_h
        );
        track.collapsed = true;
        assert_eq!(track_total_height(track), theme().arrangement.track_collapsed_h);
    }

    #[::core::prelude::v1::test]
    fn optimized_track_row_height_fills_view_within_bounds() {
        let mut project = Project::new_default(48_000);
        let buses = project.returns.len() as f32 * theme().arrangement.return_or_master_h + theme().arrangement.return_or_master_h + theme().stroke.thick;
        let view_h = buses + 2.0 * 200.0;
        let fit = optimized_track_row_height(&project, view_h).unwrap();
        assert_eq!(fit, 200.0);
        for t in &mut project.tracks {
            t.height = Some(fit);
        }
        let (_, total, _) = build_arrangement_rows(&project, view_h);
        assert!((total - view_h).abs() < 1e-3);

        assert_eq!(optimized_track_row_height(&project, 100.0), Some(theme().arrangement.track_h));
        assert_eq!(
            optimized_track_row_height(&project, 100_000.0),
            Some(theme().arrangement.track_max_h)
        );
        project.tracks.clear();
        assert_eq!(optimized_track_row_height(&project, view_h), None);
    }

    #[::core::prelude::v1::test]
    fn build_arrangement_rows_inserts_bus_gap_when_short_and_omits_when_overflowing() {
        let project = Project::new_default(48_000);
        let natural = project.tracks.len() as f32 * theme().arrangement.track_h
            + theme().stroke.thick
            + project.returns.len() as f32 * theme().arrangement.return_or_master_h
            + theme().arrangement.return_or_master_h;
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
            project.tracks.len() as f32 * theme().arrangement.track_h + gap + theme().stroke.thick;

        assert_eq!(
            arrangement_track_y_range(&project, user_id, view_h),
            Some((0.0, theme().arrangement.track_h, theme().arrangement.track_h))
        );
        assert_eq!(
            arrangement_track_y_range(&project, ret_id, view_h),
            Some((expected_ret_top, theme().arrangement.return_or_master_h, theme().arrangement.return_or_master_h))
        );
        assert_eq!(
            arrangement_track_y_range(&project, master_id, view_h),
            Some((
                expected_ret_top + project.returns.len() as f32 * theme().arrangement.return_or_master_h,
                theme().arrangement.return_or_master_h,
                theme().arrangement.return_or_master_h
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
        let tracks_h = project.tracks.len() as f32 * theme().arrangement.track_h;
        let ret_top = tracks_h + gap_expanded + theme().stroke.thick;
        let ret_total = theme().arrangement.return_or_master_h + automation_choosers_h() + theme().arrangement.automation_lane_h;
        let other_returns_h = (project.returns.len() - 1) as f32 * theme().arrangement.return_or_master_h;
        let master_total = theme().arrangement.return_or_master_h + automation_choosers_h() + theme().arrangement.automation_lane_h;

        assert_eq!(
            arrangement_track_y_range(&project, ret_id, view_h),
            Some((ret_top, theme().arrangement.return_or_master_h + automation_choosers_h(), ret_total))
        );
        assert_eq!(
            arrangement_track_y_range(&project, master_id, view_h),
            Some((
                ret_top + ret_total + other_returns_h,
                theme().arrangement.return_or_master_h + automation_choosers_h(),
                master_total
            ))
        );
    }
}
