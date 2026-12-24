//! Resizable Clip Detail Panel (located directly above the Mixer):
//! - Audio clips: high-resolution bipolar waveform canvas with beat grid,
//!   vertical loop repeat lines, live playhead, progressive zoom, and pan.
//! - MIDI clips: interactive editable piano roll with left keyboard,
//!   click-to-add notes, drag-to-move (pitch & time), drag left or right edge to resize,
//!   right-click (or Delete/Backspace) to remove, snap grid, looped ghost repeats,
//!   progressive zoom (`+`/`-` or `Ctrl/Cmd + scroll`), and pan (`Ctrl+Alt` / `Cmd+Option + drag`).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use daw_core::{
    AudioBuffer, AudioClip, Clip, ClipId, ClipKind, MidiClip, PluginHost, TrackColor, TrackId,
    WarpMap, WarpMarker, WarpMode, format_clip_gain_db, format_mm_ss_mmm,
    format_transpose_semitones,
};
use daw_host::{OverlayLayout, OverlayRect};
use daw_ui::{
    GridSelect, GridSettings, KindLabel, TogglePill, WaveformTiles, is_pan_mod,
    paint_region_marker_triangle,
    paint_scrub_area_canvas, paint_text_cached, paint_time_selection_overlay, paint_timeline_grid,
    paint_waveform_segment, snap_to_grid, snap_to_grid_floor, track_rgb,
};
use gpui_kit::{prelude::FluentBuilder, *};

use crate::app::{
    ActivePanel, ClipParamDragKind, DawApp, DragState, MidiLaneKind, MidiNoteResizeEdge,
    WarpModeMenuState,
};
use crate::ui::widgets::PALETTE;

pub const PIANO_KEY_W: f32 = 44.0;
pub const PIANO_ROW_H: f32 = 14.0;
pub const MIN_PITCH: u8 = 24; // C1
pub const MAX_PITCH: u8 = 96; // C7
const RULER_H: f32 = 20.0;
const MARKER_LANE_H: f32 = 16.0;
const SCRUB_AREA_H: f32 = 16.0;
const WARP_LANE_H: f32 = 18.0;
const AUDIO_GUTTER_W: f32 = 36.0;
const MIDI_LANE_H_SINGLE: f32 = 76.0;
const MIDI_LANE_H_BOTH: f32 = 64.0;
const MIDI_LANE_TOP_PAD: f32 = 8.0;
const MIDI_LANE_BOT_PAD: f32 = 6.0;

#[inline]
fn is_black_key(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

const NOTE_NAMES: [&str; 128] = [
    "C-1", "C#-1", "D-1", "D#-1", "E-1", "F-1", "F#-1", "G-1", "G#-1", "A-1", "A#-1", "B-1",
    "C0", "C#0", "D0", "D#0", "E0", "F0", "F#0", "G0", "G#0", "A0", "A#0", "B0",
    "C1", "C#1", "D1", "D#1", "E1", "F1", "F#1", "G1", "G#1", "A1", "A#1", "B1",
    "C2", "C#2", "D2", "D#2", "E2", "F2", "F#2", "G2", "G#2", "A2", "A#2", "B2",
    "C3", "C#3", "D3", "D#3", "E3", "F3", "F#3", "G3", "G#3", "A3", "A#3", "B3",
    "C4", "C#4", "D4", "D#4", "E4", "F4", "F#4", "G4", "G#4", "A4", "A#4", "B4",
    "C5", "C#5", "D5", "D#5", "E5", "F5", "F#5", "G5", "G#5", "A5", "A#5", "B5",
    "C6", "C#6", "D6", "D#6", "E6", "F6", "F#6", "G6", "G#6", "A6", "A#6", "B6",
    "C7", "C#7", "D7", "D#7", "E7", "F7", "F#7", "G7", "G#7", "A7", "A#7", "B7",
    "C8", "C#8", "D8", "D#8", "E8", "F8", "F#8", "G8", "G#8", "A8", "A#8", "B8",
    "C9", "C#9", "D9", "D#9", "E9", "F9", "F#9", "G9",
];

#[inline]
fn note_name(pitch: u8) -> SharedString {
    SharedString::new_static(NOTE_NAMES[(pitch & 0x7F) as usize])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PianoNoteHoverZone {
    ResizeLeft,
    ResizeRight,
    Body,
}

impl PianoNoteHoverZone {
    #[inline]
    pub fn resize_edge(self) -> Option<MidiNoteResizeEdge> {
        match self {
            Self::ResizeLeft => Some(MidiNoteResizeEdge::Start),
            Self::ResizeRight => Some(MidiNoteResizeEdge::End),
            Self::Body => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct HitPianoNote {
    idx: usize,
    pitch: u8,
    start_beat: f64,
    duration_beats: f64,
    zone: PianoNoteHoverZone,
}

fn hit_test_piano_roll_note(
    midi: &MidiClip,
    local_x: f32,
    content_y: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<HitPianoNote> {
    if content_y < 0.0 || px_per_beat <= 0.0 {
        return None;
    }
    let hit_row = (content_y / PIANO_ROW_H).floor() as i32;
    let hit_pitch_i = MAX_PITCH as i32 - hit_row;
    if hit_pitch_i < MIN_PITCH as i32 || hit_pitch_i > MAX_PITCH as i32 {
        return None;
    }
    let hit_pitch = hit_pitch_i as u8;
    for (idx, note) in midi.notes.iter().enumerate().rev() {
        if note.pitch != hit_pitch {
            continue;
        }
        let nx = (note.start_beat as f32) * px_per_beat - scroll_x;
        let nw = ((note.duration_beats as f32) * px_per_beat).max(10.0);
        if local_x >= nx && local_x <= nx + nw {
            let edge_w = 6.0_f32.min(nw * 0.3);
            let zone = if local_x <= nx + edge_w {
                PianoNoteHoverZone::ResizeLeft
            } else if local_x >= nx + nw - edge_w {
                PianoNoteHoverZone::ResizeRight
            } else {
                PianoNoteHoverZone::Body
            };
            return Some(HitPianoNote {
                idx,
                pitch: note.pitch,
                start_beat: note.start_beat,
                duration_beats: note.duration_beats,
                zone,
            });
        }
    }
    None
}

fn piano_roll_grid_cursor(
    is_panning: bool,
    is_resizing_note: bool,
    is_moving_note: bool,
    is_drawing_note: bool,
    hovered_zone: Option<PianoNoteHoverZone>,
    draw_mode: bool,
) -> Option<CursorStyle> {
    if is_panning || is_moving_note {
        Some(CursorStyle::ClosedHand)
    } else if is_resizing_note {
        Some(CursorStyle::ResizeLeftRight)
    } else if is_drawing_note {
        Some(CursorStyle::Crosshair)
    } else {
        match hovered_zone {
            Some(PianoNoteHoverZone::ResizeLeft | PianoNoteHoverZone::ResizeRight) => {
                Some(CursorStyle::ResizeLeftRight)
            }
            Some(PianoNoteHoverZone::Body) => Some(CursorStyle::OpenHand),
            None if draw_mode => Some(CursorStyle::Crosshair),
            None => None,
        }
    }
}

pub fn render_clip_detail_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let overlay_active = app.overlay_active();
    let overlay_layout = Rc::clone(&app.overlay_layout);

    let selected = app
        .project
        .selected_clip
        .and_then(|(tid, cid)| app.project.clip(tid, cid).map(|c| (tid, c)));

    let Some((track_id, clip)) = selected else {
        {
            let mut ov = overlay_layout.borrow_mut();
            ov.detail_open = false;
            ov.detail_clip = OverlayRect::default();
        }
        return div()
            .id("daw-clip-detail-panel")
            .size_full()
            .bg(rgb(p.bg_dark))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseDownEvent, _w, cx| {
                    this.active_panel = ActivePanel::ClipDetail;
                    this.clear_time_selection(cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(26.0))
                    .px(px(10.0))
                    .bg(rgb(p.bg_panel))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text_primary))
                            .child("Clip Detail"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(p.text_muted))
                            .child("Select an audio or MIDI clip in the arrangement to view its waveform or edit notes"),
                    ),
            )
            .into_any_element();
    };

    let current_beat = app.current_playhead_beat();
    let rel_playhead_beat =
        if current_beat >= clip.start_beat && current_beat <= clip.start_beat + clip.length_beats {
            Some(current_beat - clip.start_beat)
        } else {
            None
        };

    let px_per_beat = app.detail_view.px_per_beat;
    let scroll_x = app.detail_view.scroll_x;
    let view_w = app.detail_view.width();
    let bpb = app.project.beats_per_bar.max(1);
    let grid = app.detail_grid;
    let grid_step = app.detail_grid_step();
    // (visible line spacing in beats, beats per bar) for grid painting.
    let grid_lines = (grid.line_step_beats(px_per_beat, bpb), bpb);
    let draw_mode = app.piano_roll_draw_mode;
    let bpm = app.project.bpm.max(1.0);
    let selected_note_indices = &app.selected_note_indices;
    let is_midi = matches!(clip.kind, ClipKind::Midi(_));
    let clip_time_sel = app
        .time_selection
        .filter(|s| app.time_selection_includes_track(s, track_id) && s.end() >= clip.start_beat - 1e-4)
        .map(|s| {
            let s0 = (s.start() - clip.start_beat).max(0.0);
            let s1 = (s.end() - clip.start_beat).max(0.0);
            (s0, s1, s.is_range() && (s1 - s0) > 1e-4)
        });
    let marquee_rect = match app.drag_state {
        Some(DragState::MarqueeSelectNotes {
            track_id: tid,
            clip_id: cid,
            start_x,
            start_y,
            current_x,
            current_y,
            has_dragged: true,
            ..
        }) if tid == track_id && cid == clip.id => {
            let b = app.detail_grid_bounds.get();
            let x0 = f32::from(start_x - b.origin.x);
            let y0 = f32::from(start_y - b.origin.y);
            let x1 = f32::from(current_x - b.origin.x);
            let y1 = f32::from(current_y - b.origin.y);
            Some((
                x0.min(x1),
                y0.min(y1),
                (x1 - x0).abs().max(2.0),
                (y1 - y0).abs().max(2.0),
            ))
        }
        _ => None,
    };
    let audition_pitch = app.active_audition_pitch();
    let is_panning = matches!(
        app.drag_state,
        Some(DragState::PanViewport {
            panel: ActivePanel::ClipDetail,
            ..
        })
    );
    let is_scrubbing = matches!(
        app.drag_state,
        Some(DragState::ScrubPlayhead {
            panel: ActivePanel::ClipDetail,
            ..
        })
    );
    let is_dragging_marker = matches!(
        app.drag_state,
        Some(DragState::DragClipRegionStart { .. } | DragState::DragClipRegionEnd { .. })
    );
    let is_sliding_region = matches!(app.drag_state, Some(DragState::DragClipRegionSlide { .. }));
    let is_resizing_note = matches!(app.drag_state, Some(DragState::ResizeMidiNote { .. }));
    let is_moving_note = matches!(app.drag_state, Some(DragState::MoveMidiNote { .. }));
    let is_drawing_note = matches!(app.drag_state, Some(DragState::DrawMidiNote { .. }));
    let is_editing_lane_marker = matches!(
        app.drag_state,
        Some(
            DragState::EditMidiLaneMarker { .. } | DragState::AdjustMidiLaneRandomAmount { .. }
        )
    );
    let is_drawing_lane = matches!(app.drag_state, Some(DragState::DrawMidiLane { .. }));
    let hovered_piano_zone = app
        .hovered_piano_note
        .filter(|&(tid, cid, _, _)| tid == track_id && cid == clip.id)
        .map(|(_, _, _, zone)| zone);
    let hovered_piano_note_idx = app
        .hovered_piano_note
        .filter(|&(tid, cid, _, _)| tid == track_id && cid == clip.id)
        .map(|(_, _, idx, _)| idx);
    let hovered_lane_note = app
        .hovered_midi_lane_note
        .filter(|&(tid, cid, _, _)| tid == track_id && cid == clip.id)
        .map(|(_, _, lane, idx)| (lane, idx));
    let show_velocity_lane = app.show_velocity_lane;
    let show_probability_lane = app.show_probability_lane;
    let vel_rand_amount = app.velocity_randomize_amount;
    let prob_rand_amount = app.probability_randomize_amount;
    let active_lane_drag = match app.drag_state {
        Some(DragState::EditMidiLaneMarker {
            track_id: tid,
            clip_id: cid,
            lane,
            note_idx,
            current_norm,
            ..
        }) if tid == track_id && cid == clip.id => Some(ActiveLaneDrag::Marker {
            lane,
            note_idx,
            current_norm,
        }),
        Some(DragState::DrawMidiLane {
            track_id: tid,
            clip_id: cid,
            lane,
            start_x,
            start_y,
            current_x,
            current_y,
            ramp,
            ..
        }) if tid == track_id && cid == clip.id => Some(ActiveLaneDrag::Draw {
            lane,
            start_x,
            start_y,
            current_x,
            current_y,
            ramp,
        }),
        _ => None,
    };
    let view_bounds_cell = app.detail_view.bounds.clone();

    let loop_info = if clip.length_beats > clip.loop_length_beats + 0.01 {
        format!(
            "Loop: {:.2}b · Total: {:.2}b",
            clip.loop_length_beats, clip.length_beats
        )
    } else {
        format!("Length: {:.2}b", clip.length_beats)
    };

    let header = render_detail_header(
        clip,
        is_midi,
        draw_mode,
        show_velocity_lane,
        show_probability_lane,
        &loop_info,
        grid,
        grid_step,
        bpb,
        cx,
    );

    let insert_marker_beat = app.effective_insert_marker_beat();
    let loop_b = clip.loop_length_beats.max(1e-4);
    let wraps_loop = clip.length_beats > loop_b + 1e-4;
    let body = match &clip.kind {
        ClipKind::Audio(audio) => {
            let (buf_dur_beats, region_start_beat) = if audio.warp.enabled {
                let start_b = audio.region_start_beat(bpm);
                let end_b = start_b + clip.loop_length_beats.max(0.01);
                let dur_b = audio.timeline_end_beat(bpm).max(end_b);
                (dur_b, start_b)
            } else {
                let dur_b = audio.buffer.duration_secs() * bpm / 60.0;
                let start_b = (audio.playback_offset_secs(bpm) * bpm / 60.0).clamp(0.0, dur_b);
                (dur_b, start_b)
            };
            let is_rendering = app.is_audio_clip_rendering(track_id, clip.id);
            let selected_warp_marker = app
                .selected_warp_marker
                .filter(|&(tid, cid, _)| tid == track_id && cid == clip.id)
                .map(|(_, _, idx)| idx);
            let hovered_warp_marker = app
                .hovered_warp_marker
                .filter(|&(tid, cid, _)| tid == track_id && cid == clip.id)
                .map(|(_, _, idx)| idx);
            let audio_playhead_beat = if overlay_active {
                None
            } else {
                rel_playhead_beat.map(|rel| {
                    let in_loop = if wraps_loop { rel % loop_b } else { rel };
                    (region_start_beat + in_loop).clamp(0.0, buf_dur_beats)
                })
            };
            let audio_time_sel = clip_time_sel.map(|(s0, s1, is_range)| {
                (
                    (region_start_beat + s0).clamp(0.0, buf_dur_beats),
                    (region_start_beat + s1).clamp(0.0, buf_dur_beats),
                    is_range,
                )
            });
            let audio_insert_marker_beat = region_start_beat + (insert_marker_beat - clip.start_beat);
            {
                let mut ov = overlay_layout.borrow_mut();
                ov.detail_open = true;
                ov.detail_clip_start_beat = clip.start_beat;
                ov.detail_clip_length_beats = clip.length_beats;
                ov.detail_clip_loop_beats = loop_b;
                ov.detail_wrap_loop = wraps_loop;
                ov.detail_px_per_beat = px_per_beat;
                ov.detail_scroll_x = scroll_x - (region_start_beat as f32) * px_per_beat;
            }
            render_audio_waveform_detail(
                track_id,
                clip,
                audio,
                bpm,
                px_per_beat,
                grid_lines,
                scroll_x,
                view_w,
                audio_playhead_beat,
                audio_time_sel,
                audio_insert_marker_beat,
                is_rendering,
                selected_warp_marker,
                hovered_warp_marker,
                view_bounds_cell,
                Rc::clone(&overlay_layout),
                app.waveforms.clip_detail.clone(),
                cx,
            )
            .into_any_element()
        }
        ClipKind::Midi(midi) => {
            let region_start_beat = midi.offset_beats.max(0.0);
            let midi_playhead_beat = if overlay_active {
                None
            } else {
                rel_playhead_beat.map(|rel| {
                    let in_loop = if wraps_loop { rel % loop_b } else { rel };
                    region_start_beat + in_loop
                })
            };
            let midi_time_sel = clip_time_sel.map(|(s0, s1, is_range)| {
                (region_start_beat + s0, region_start_beat + s1, is_range)
            });
            let midi_insert_marker_beat = region_start_beat + (insert_marker_beat - clip.start_beat);
            {
                let mut ov = overlay_layout.borrow_mut();
                ov.detail_open = true;
                ov.detail_clip_start_beat = clip.start_beat;
                ov.detail_clip_length_beats = clip.length_beats;
                ov.detail_clip_loop_beats = loop_b;
                ov.detail_wrap_loop = wraps_loop;
                ov.detail_px_per_beat = px_per_beat;
                ov.detail_scroll_x = scroll_x - (region_start_beat as f32) * px_per_beat;
            }
            render_midi_piano_roll(
                track_id,
                clip,
                midi,
                bpm,
                px_per_beat,
                scroll_x,
                app.piano_roll_scroll_y,
                view_w,
                grid_lines,
                piano_roll_grid_cursor(
                    is_panning,
                    is_resizing_note,
                    is_moving_note,
                    is_drawing_note,
                    hovered_piano_zone,
                    draw_mode,
                ),
                audition_pitch,
                selected_note_indices,
                hovered_piano_note_idx,
                hovered_lane_note,
                show_velocity_lane,
                show_probability_lane,
                vel_rand_amount,
                prob_rand_amount,
                active_lane_drag,
                midi_playhead_beat,
                midi_time_sel,
                midi_insert_marker_beat,
                marquee_rect,
                view_bounds_cell,
                app.detail_vscroll_bounds.clone(),
                app.detail_grid_bounds.clone(),
                app.velocity_lane_bounds.clone(),
                app.probability_lane_bounds.clone(),
                Rc::clone(&overlay_layout),
                cx,
            )
            .into_any_element()
        }
    };

    div()
        .id("daw-clip-detail-panel")
        .size_full()
        .bg(rgb(p.bg_dark))
        .flex()
        .flex_col()
        .overflow_hidden()
        .when(
            is_panning || is_sliding_region || is_moving_note,
            |el| el.cursor_grabbing(),
        )
        .when(
            is_scrubbing || is_dragging_marker || is_resizing_note,
            |el| el.cursor_ew_resize(),
        )
        .when(is_editing_lane_marker, |el| el.cursor_ns_resize())
        .when(is_drawing_note || is_drawing_lane, |el| el.cursor_crosshair())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                this.active_panel = ActivePanel::ClipDetail;
                if is_pan_mod(&ev.modifiers) {
                    cx.stop_propagation();
                    this.start_pan(ActivePanel::ClipDetail, ev.position, is_midi, cx);
                }
            }),
        )
        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
            this.handle_viewport_scroll(ActivePanel::ClipDetail, ev, cx);
        }))
        .child(header)
        .child(body)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_detail_header<H: PluginHost + Send + Sync + 'static>(
    clip: &Clip,
    is_midi: bool,
    draw_mode: bool,
    show_velocity_lane: bool,
    show_probability_lane: bool,
    loop_info: &str,
    grid: GridSettings,
    grid_step: f64,
    beats_per_bar: u32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let app_snap = cx.entity().downgrade();
    let badge_text = if is_midi { "MIDI" } else { "AUDIO" };
    let extra_info = match &clip.kind {
        ClipKind::Audio(a) => format!(
            "{} · {} Hz · {:.2}s",
            a.file_name,
            a.buffer.sample_rate,
            a.buffer.duration_secs()
        ),
        ClipKind::Midi(m) => format!("{} notes", m.notes.len()),
    };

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
        .gap(px(10.0))
        // Left: color swatch, clip name, kind badge, metadata
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded(px(2.0))
                        .bg(track_rgb(clip.color)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text_primary))
                        .child(clip.name.clone()),
                )
                .child(KindLabel::new(badge_text))
                .child(
                    div()
                        .truncate()
                        .text_size(px(10.0))
                        .text_color(rgb(p.text_muted))
                        .child(format!("{extra_info} · {loop_info}")),
                ),
        )
        // Right: Write toggle (MIDI) + Reusable Snap Grid + Zoom controls
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .when(is_midi, |el| {
                    el.child(
                        div()
                            .text_size(px(9.5))
                            .text_color(rgb(p.text_muted))
                            .child(if draw_mode {
                                "Drag: draw note · Alt+Drag: select · Right-click: delete"
                            } else {
                                "Drag: select · Alt+Drag: draw note · Right-click: delete"
                            }),
                    )
                    .child(
                        TogglePill::new("detail-vel-lane", "Vel", show_velocity_lane)
                            .active_bg(p.accent)
                            .inactive_bg(p.bg_surface)
                            .height(16.0)
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.toggle_velocity_lane(cx);
                            })),
                    )
                    .child(
                        TogglePill::new("detail-prob-lane", "Prob", show_probability_lane)
                            .active_bg(0x6BB5D8)
                            .inactive_bg(p.bg_surface)
                            .height(16.0)
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.toggle_probability_lane(cx);
                            })),
                    )
                    .child(
                        TogglePill::new("detail-draw-mode", "Draw", draw_mode)
                            .active_bg(p.accent)
                            .inactive_bg(p.bg_surface)
                            .height(16.0)
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.toggle_piano_roll_draw_mode(cx);
                            })),
                    )
                })
                .child(
                    GridSelect::new("detail-grid", grid, grid_step, beats_per_bar).on_change(
                        move |next, _w, cx| {
                            let _ = app_snap.update(cx, |this, cx| {
                                this.active_panel = ActivePanel::ClipDetail;
                                this.set_detail_grid(next, cx);
                            });
                        },
                    ),
                ),
        )
}

/// Shared Clip Detail Time Ruler (bars/beats/subdivisions/timestamps; click & drag to scrub).
#[allow(clippy::too_many_arguments)]
fn render_detail_time_ruler<H: PluginHost + Send + Sync + 'static>(
    id: &'static str,
    is_midi: bool,
    clip_origin_beat: f64,
    px_per_beat: f32,
    px_per_sec: f64,
    beats_per_bar: u32,
    scroll_x: f32,
    view_w: f32,
    playhead_x: Option<f32>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let eff_view_w = if view_w > 1.0 { view_w } else { 1600.0 };
    let ruler_ticks: Vec<(f32, bool, SharedString)> =
        build_detail_ruler_ticks(px_per_beat, px_per_sec, beats_per_bar, scroll_x, eff_view_w)
            .into_iter()
            .map(|(x, is_major, label)| (x, is_major, label.into()))
            .collect();

    div()
        .id(id)
        .flex_none()
        .relative()
        .h(px(RULER_H))
        .w_full()
        .overflow_hidden()
        .cursor_pointer()
        .bg(rgb(p.bg_dark))
        .border_b_1()
        .border_color(rgb(p.border))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                this.active_panel = ActivePanel::ClipDetail;
                if is_pan_mod(&ev.modifiers) {
                    cx.stop_propagation();
                    this.start_pan(ActivePanel::ClipDetail, ev.position, is_midi, cx);
                    return;
                }
                cx.stop_propagation();
                this.clear_time_selection(cx);
                this.start_scrub(
                    ActivePanel::ClipDetail,
                    clip_origin_beat,
                    ev.position.x,
                    &ev.modifiers,
                    cx,
                );
            }),
        )
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let bw = f32::from(bounds.size.width);
                    let bh = f32::from(bounds.size.height);
                    if bw <= 1.0 || bh <= 1.0 {
                        return;
                    }
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        let major_line = rgb(p.border_strong);
                        let minor_line = rgb(0x2B2E35);
                        let pri_hsla: Hsla = rgb(p.text_primary).into();
                        let mut_hsla: Hsla = rgb(p.text_muted).into();
                        for (x, is_major, label) in &ruler_ticks {
                            if *x > bw + 90.0 {
                                break;
                            }
                            if *x < -40.0 {
                                continue;
                            }
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox + *x), px(oy)),
                                    size(px(1.0), px(bh)),
                                ),
                                if *is_major { major_line } else { minor_line },
                            ));
                            let (hex, hsla) = if *is_major {
                                (p.text_primary, pri_hsla)
                            } else {
                                (p.text_muted, mut_hsla)
                            };
                            paint_text_cached(
                                window,
                                cx,
                                label,
                                9.0,
                                hex,
                                hsla,
                                point(px(ox + *x + 3.0), px(oy + (bh - 11.0) * 0.5)),
                                11.0,
                                TextAlign::Left,
                                None,
                            );
                        }
                        if let Some(px_pos) = playhead_x {
                            if px_pos >= -4.0 && px_pos <= bw + 4.0 {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(ox + px_pos), px(oy)),
                                        size(px(2.0), px(bh)),
                                    ),
                                    rgb(p.accent),
                                ));
                            }
                        }
                    });
                },
            )
            .size_full(),
        )
}

/// Shared Clip Region marker lane (start/end region markers + draggable slide brace) for both
/// Audio and MIDI clips.
#[allow(clippy::too_many_arguments)]
fn render_detail_clip_region_lane<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip_id: ClipId,
    clip_color: TrackColor,
    is_midi: bool,
    region_x0: f32,
    region_x1: f32,
    view_w: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let eff_view_w = if view_w > 1.0 { view_w } else { 1600.0 };
    let brace_left = region_x0.max(0.0);
    let brace_right = region_x1.min(eff_view_w + 40.0);
    let brace_w = (brace_right - brace_left).max(0.0);

    div()
        .id("clip-region-marker-lane")
        .flex_none()
        .relative()
        .h(px(MARKER_LANE_H))
        .w_full()
        .overflow_hidden()
        .bg(rgb(0x1B1E24))
        .border_b_1()
        .border_color(rgb(0x2A2E37))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width).max(1.0);
                    let bh = f32::from(bounds.size.height).max(1.0);
                    let active_left = region_x0.clamp(0.0, w);
                    let active_right = region_x1.clamp(active_left, w);
                    if active_right > active_left {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + active_left), px(oy)),
                                size(px(active_right - active_left), px(bh)),
                            ),
                            rgba(0xFFFFFF18),
                        ));
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + active_left), px(oy)),
                                size(px(active_right - active_left), px(2.0)),
                            ),
                            track_rgb(clip_color),
                        ));
                    }
                    let marker_color: Hsla = rgb(0xE8ECF2).into();
                    if region_x0 >= -12.0 && region_x0 <= w + 12.0 {
                        paint_region_marker_triangle(
                            ox + region_x0,
                            oy + 2.0,
                            10.0,
                            bh - 4.0,
                            true,
                            marker_color,
                            window,
                        );
                    }
                    if region_x1 >= -12.0 && region_x1 <= w + 12.0 {
                        paint_region_marker_triangle(
                            ox + region_x1,
                            oy + 2.0,
                            10.0,
                            bh - 4.0,
                            false,
                            marker_color,
                            window,
                        );
                    }
                },
            )
            .size_full(),
        )
        // Draggable region brace between Start and End markers (slides window)
        .when(brace_w > 12.0, |el| {
            el.child(
                div()
                    .id(("clip-region-slide", clip_id.0))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(brace_left))
                    .w(px(brace_w))
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                            cx.stop_propagation();
                            if is_pan_mod(&ev.modifiers) {
                                this.start_pan(ActivePanel::ClipDetail, ev.position, is_midi, cx);
                                return;
                            }
                            this.start_drag_clip_region(
                                track_id,
                                clip_id,
                                2,
                                ev.position.x,
                                cx,
                            );
                        }),
                    ),
            )
        })
        // Draggable Start marker handle (▶)
        .when(region_x0 >= -18.0 && region_x0 <= eff_view_w + 18.0, |el| {
            el.child(
                div()
                    .id(("clip-region-start-marker", clip_id.0))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(region_x0 - 4.0))
                    .w(px(16.0))
                    .cursor_ew_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                            cx.stop_propagation();
                            this.start_drag_clip_region(
                                track_id,
                                clip_id,
                                0,
                                ev.position.x,
                                cx,
                            );
                        }),
                    ),
            )
        })
        // Draggable End marker handle (◀)
        .when(region_x1 >= -18.0 && region_x1 <= eff_view_w + 18.0, |el| {
            el.child(
                div()
                    .id(("clip-region-end-marker", clip_id.0))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(region_x1 - 12.0))
                    .w(px(16.0))
                    .cursor_ew_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                            cx.stop_propagation();
                            this.start_drag_clip_region(
                                track_id,
                                clip_id,
                                1,
                                ev.position.x,
                                cx,
                            );
                        }),
                    ),
            )
        })
}

/// Shared Clip Detail Scrub Area below the Clip Region lane (click/drag to jump & launch playback,
/// showing start/end selection markers or the Insert Marker `▼`).
#[allow(clippy::too_many_arguments)]
fn render_detail_scrub_area<H: PluginHost + Send + Sync + 'static>(
    id: &'static str,
    is_midi: bool,
    clip_origin_beat: f64,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    clip_time_sel: Option<(f64, f64, bool)>,
    detail_insert_marker_beat: f64,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    div()
        .id(id)
        .flex_none()
        .relative()
        .h(px(SCRUB_AREA_H))
        .w_full()
        .overflow_hidden()
        .bg(rgb(0x191C22))
        .border_b_1()
        .border_color(rgb(p.border))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x232833)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                this.active_panel = ActivePanel::ClipDetail;
                if is_pan_mod(&ev.modifiers) {
                    cx.stop_propagation();
                    this.start_pan(ActivePanel::ClipDetail, ev.position, is_midi, cx);
                    return;
                }
                cx.stop_propagation();
                this.start_clip_detail_scrub_area(
                    clip_origin_beat,
                    ev.position.x,
                    &ev.modifiers,
                    cx,
                );
            }),
        )
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    let range_x = match clip_time_sel {
                        Some((s0, s1, true)) => Some((
                            (s0 as f32) * px_per_beat - scroll_x,
                            (s1 as f32) * px_per_beat - scroll_x,
                        )),
                        _ => None,
                    };
                    let point_x =
                        Some((detail_insert_marker_beat as f32) * px_per_beat - scroll_x);
                    paint_scrub_area_canvas(
                        bounds,
                        beats_per_bar,
                        px_per_beat,
                        scroll_x,
                        range_x,
                        point_x,
                        window,
                    );
                },
            )
            .size_full(),
        )
}

/// Shared uninterrupted vertical Clip Region boundary lines running from the `▶`/`◀` region
/// markers continuously through the Scrub Area and into the Waveform / Piano Roll content.
fn render_detail_clip_region_lines(region_x0: f32, region_x1: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _cx| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let boundary_color = rgba(0xE8ECF2AA);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                if region_x0 >= 0.0 && region_x0 <= w {
                    window.paint_quad(fill(
                        Bounds::new(point(px(ox + region_x0), px(oy)), size(px(1.5), px(h))),
                        boundary_color,
                    ));
                }
                if region_x1 >= 0.0 && region_x1 <= w {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(ox + region_x1 - 1.5), px(oy)),
                            size(px(1.5), px(h)),
                        ),
                        boundary_color,
                    ));
                }
            });
        },
    )
    .absolute()
    .top(px(RULER_H + MARKER_LANE_H - 3.0))
    .bottom_0()
    .left_0()
    .right_0()
}

#[allow(clippy::too_many_arguments)]
fn render_audio_waveform_detail<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip: &Clip,
    audio: &AudioClip,
    bpm: f64,
    px_per_beat: f32,
    grid_lines: (f64, u32),
    scroll_x: f32,
    view_w: f32,
    buf_playhead_beat: Option<f64>,
    clip_time_sel: Option<(f64, f64, bool)>,
    audio_insert_marker_beat: f64,
    is_rendering: bool,
    selected_warp_marker: Option<usize>,
    hovered_warp_marker: Option<usize>,
    view_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    overlay_layout: Rc<RefCell<OverlayLayout>>,
    waveform_tiles: WaveformTiles,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let clip_id: ClipId = clip.id;
    let bpm = bpm.max(1.0);
    let secs_per_beat = 60.0 / bpm;
    let px_per_sec = (px_per_beat as f64) / secs_per_beat;
    let warp_enabled = audio.warp.enabled;
    let warp_map = if warp_enabled {
        Some(audio.warp_map())
    } else {
        None
    };
    let (buf_dur_beats, region_start_beat, region_end_beat) = if let Some(ref map) = warp_map {
        let start_b = audio.region_start_beat(bpm);
        let end_b = start_b + clip.loop_length_beats.max(0.01);
        let dur_b = map.end_beat().max(end_b).max(0.0);
        (dur_b, start_b, end_b)
    } else {
        let dur_b = audio.buffer.duration_secs() / secs_per_beat;
        let start_b = (audio.playback_offset_secs(bpm) / secs_per_beat).clamp(0.0, dur_b);
        let end_b = (start_b + clip.loop_length_beats.max(0.01)).clamp(start_b, dur_b);
        (dur_b, start_b, end_b)
    };
    // Origin beat so `clip_origin_beat + buf_beat == clip.start_beat + (buf_beat - region_start_beat)`.
    let clip_origin_beat = clip.start_beat - region_start_beat;

    let region_x0 = (region_start_beat as f32) * px_per_beat - scroll_x;
    let region_x1 = (region_end_beat as f32) * px_per_beat - scroll_x;
    let buf_end_x = (buf_dur_beats as f32) * px_per_beat - scroll_x;
    let clip_color = clip.color;
    let playhead_x = buf_playhead_beat.map(|b| (b as f32) * px_per_beat - scroll_x);
    // When warped, paint directly from immutable `source` through `warp_map` for instant
    // zero-latency rubber-band waveform feedback while dragging markers.
    let buffer = if warp_enabled {
        std::sync::Arc::clone(&audio.source)
    } else {
        std::sync::Arc::clone(&audio.buffer)
    };
    let warp_markers: Vec<WarpMarker> = if warp_enabled {
        audio.warp.markers.clone()
    } else {
        Vec::new()
    };
    let beats_per_bar = grid_lines.1.max(1);
    let detail_bounds_layout = overlay_layout;

    let warp_controls_bar = render_audio_warp_controls_bar(
        track_id,
        clip_id,
        audio,
        selected_warp_marker,
        is_rendering,
        cx,
    );
    let p = PALETTE;

    // Left gutter (36 px) keeps beat 0.0 clear of macOS window resize chrome so
    // Warp Markers at the very start of the clip can be added and dragged freely.
    let audio_left_gutter = div()
        .flex_none()
        .w(px(AUDIO_GUTTER_W))
        .h_full()
        .bg(rgb(p.bg_panel))
        .border_r_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .h(px(RULER_H))
                .border_b_1()
                .border_color(rgb(p.border))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(8.0))
                .text_color(rgb(p.text_muted))
                .child("BARS"),
        )
        .child(
            div()
                .flex_none()
                .h(px(MARKER_LANE_H))
                .border_b_1()
                .border_color(rgb(p.border))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(8.0))
                .text_color(rgb(p.text_muted))
                .child("LOOP"),
        )
        .child(
            div()
                .flex_none()
                .h(px(SCRUB_AREA_H))
                .border_b_1()
                .border_color(rgb(p.border))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(8.0))
                .text_color(rgb(p.text_muted))
                .child("SCRUB"),
        )
        .when(warp_enabled, |el| {
            el.child(
                div()
                    .id("clip-detail-warp-gutter")
                    .flex_none()
                    .h(px(WARP_LANE_H))
                    .border_b_1()
                    .border_color(rgb(0x2A2F39))
                    .bg(rgb(0x181B21))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(8.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xE8A85A))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                            cx.stop_propagation();
                            if ev.click_count >= 2 {
                                this.insert_audio_warp_marker(track_id, clip_id, 0.0, 0.0, cx);
                            }
                        }),
                    )
                    .child("WARP"),
            )
        })
        .child(div().flex_1());

    div()
        .id("clip-detail-audio-root")
        .flex_1()
        .w_full()
        .overflow_hidden()
        .bg(rgb(0x131519))
        .flex()
        .flex_col()
        .child(warp_controls_bar)
        .child(
            div()
                .flex_1()
                .w_full()
                .overflow_hidden()
                .flex()
                .flex_row()
                .child(audio_left_gutter)
                .child(
                    div()
                        .id("clip-detail-audio-view")
                        .relative()
                        .flex_1()
                        .h_full()
                        .overflow_hidden()
                        .bg(rgb(0x131519))
                        .flex()
                        .flex_col()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                                this.active_panel = ActivePanel::ClipDetail;
                                if is_pan_mod(&ev.modifiers) {
                                    cx.stop_propagation();
                                    this.start_pan(ActivePanel::ClipDetail, ev.position, false, cx);
                                }
                            }),
                        )
                        .child(
                            canvas(
                                move |bounds, _w, _cx| {
                                    detail_bounds_layout.borrow_mut().detail_clip = OverlayRect {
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
                        .child(render_detail_time_ruler(
                            "clip-detail-audio-ruler",
                            false,
                            clip_origin_beat,
                            px_per_beat,
                            px_per_sec,
                            beats_per_bar,
                            scroll_x,
                            view_w,
                            playhead_x,
                            cx,
                        ))
                        .child(render_detail_clip_region_lane(
                            track_id,
                            clip_id,
                            clip_color,
                            false,
                            region_x0,
                            region_x1,
                            view_w,
                            cx,
                        ))
                        .child(render_detail_scrub_area(
                            "clip-detail-audio-scrub-area",
                            false,
                            clip_origin_beat,
                            beats_per_bar,
                            px_per_beat,
                            scroll_x,
                            clip_time_sel,
                            audio_insert_marker_beat,
                            cx,
                        ))
                        .when(warp_enabled, |el| {
                            el.child(render_audio_warp_marker_lane(
                                track_id,
                                clip_id,
                                warp_markers.clone(),
                                px_per_beat,
                                grid_lines,
                                scroll_x,
                                selected_warp_marker,
                                hovered_warp_marker,
                                cx,
                            ))
                        })
                        // Full-buffer waveform canvas
                        .child(
                            div()
                                .id("clip-detail-audio-canvas-wrap")
                                .flex_1()
                                .w_full()
                                .relative()
                                .overflow_hidden()
                                .cursor_text()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.active_panel = ActivePanel::ClipDetail;
                                        if is_pan_mod(&ev.modifiers) {
                                            this.start_pan(ActivePanel::ClipDetail, ev.position, false, cx);
                                            return;
                                        }
                                        this.selected_warp_marker = None;
                                        this.start_time_range_select(
                                            ActivePanel::ClipDetail,
                                            track_id,
                                            clip_origin_beat,
                                            ev.position.x,
                                            cx,
                                        );
                                    }),
                                )
                                .child(
                                    canvas(
                                        move |bounds, _window, _cx| {
                                            view_bounds_cell.set(bounds);
                                            bounds
                                        },
                                        move |bounds, _prepaint, window, _cx| {
                                            paint_audio_waveform_detail(
                                                &waveform_tiles,
                                                bounds,
                                                &buffer,
                                                warp_map.as_ref(),
                                                &warp_markers,
                                                selected_warp_marker,
                                                clip_color,
                                                px_per_beat,
                                                px_per_sec,
                                                grid_lines,
                                                scroll_x,
                                                region_x0,
                                                region_x1,
                                                buf_end_x,
                                                playhead_x,
                                                clip_time_sel,
                                                window,
                                            );
                                        },
                                    )
                                    .size_full(),
                                ),
                        )
                        .child(render_detail_clip_region_lines(region_x0, region_x1)),
                ),
        )
}

/// Build adaptive visible ruler ticks for the Clip Detail panel (shared by Audio & MIDI):
/// - Normal zoom: bars & beats (`1.1`, `1.2`, `2.1`)
/// - Medium-high zoom: 16th-note subdivisions (`1.1.2`, `1.1.3`)
/// - Deep zoom (`px_per_beat >= 600`): millisecond timestamps (`0:02.900`)
fn build_detail_ruler_ticks(
    px_per_beat: f32,
    px_per_sec: f64,
    beats_per_bar: u32,
    scroll_x: f32,
    view_w: f32,
) -> Vec<(f32, bool, String)> {
    let mut ticks = Vec::new();
    let bpb = beats_per_bar.max(1) as usize;
    let max_x = view_w + 120.0;

    if px_per_beat >= 600.0 && px_per_sec > 1.0 {
        const TIME_STEPS: [f64; 13] = [
            0.5, 0.25, 0.1, 0.05, 0.02, 0.01, 0.005, 0.002, 0.001, 0.0005, 0.0002, 0.0001, 0.00005,
        ];
        let mut step_sec = TIME_STEPS[0];
        for &cand in &TIME_STEPS {
            if cand * px_per_sec >= 72.0 {
                step_sec = cand;
            } else {
                break;
            }
        }
        let start_sec = (scroll_x as f64 / px_per_sec).max(0.0);
        let end_sec = ((scroll_x + max_x) as f64 / px_per_sec).max(start_sec);
        let first_idx = (start_sec / step_sec).floor() as u64;
        let last_idx = ((end_sec / step_sec).ceil() as u64).min(first_idx + 128);
        for idx in first_idx..=last_idx {
            let t = (idx as f64) * step_sec;
            let x = (t * px_per_sec) as f32 - scroll_x;
            let is_major = idx % 5 == 0;
            let label = if step_sec < 0.001 {
                format!("{:.2}ms", t * 1000.0)
            } else {
                format_mm_ss_mmm(t)
            };
            ticks.push((x, is_major, label));
        }
        return ticks;
    }

    if px_per_beat >= 160.0 {
        let step_beats = 0.25f64;
        let first_idx = ((scroll_x as f64 / px_per_beat as f64) / step_beats)
            .floor()
            .max(0.0) as usize;
        let last_idx =
            ((((scroll_x + max_x) as f64) / px_per_beat as f64) / step_beats).ceil() as usize;
        for idx in first_idx..=last_idx.min(first_idx + 128) {
            let beat = (idx as f64) * step_beats;
            let x = (beat as f32) * px_per_beat - scroll_x;
            let whole_beat = idx / 4;
            let sub = idx % 4;
            let bar = whole_beat / bpb + 1;
            let beat_in_bar = whole_beat % bpb + 1;
            let label = if sub == 0 {
                format!("{bar}.{beat_in_bar}")
            } else {
                format!("{bar}.{beat_in_bar}.{}", sub + 1)
            };
            ticks.push((x, sub == 0 && beat_in_bar == 1, label));
        }
        return ticks;
    }

    let mut beat_step = 1usize;
    while (beat_step as f32) * px_per_beat < 36.0 {
        beat_step *= 2;
    }
    let first_beat = ((scroll_x / px_per_beat).floor().max(0.0) as usize / beat_step) * beat_step;
    let visible_beats = ((max_x) / px_per_beat).ceil() as usize + beat_step;
    let end_beat = first_beat + visible_beats;
    let mut b = first_beat;
    while b <= end_beat {
        let x = (b as f32) * px_per_beat - scroll_x;
        let bar = b / bpb + 1;
        let beat_in_bar = b % bpb + 1;
        ticks.push((x, beat_in_bar == 1, format!("{bar}.{beat_in_bar}")));
        b += beat_step;
    }
    ticks
}

#[allow(clippy::too_many_arguments)]
fn paint_audio_waveform_detail(
    tiles: &WaveformTiles,
    bounds: Bounds<Pixels>,
    buffer: &AudioBuffer,
    warp_map: Option<&WarpMap>,
    warp_markers: &[WarpMarker],
    selected_warp_marker: Option<usize>,
    clip_color: TrackColor,
    px_per_beat: f32,
    px_per_sec: f64,
    grid_lines: (f64, u32),
    scroll_x: f32,
    region_x0: f32,
    region_x1: f32,
    buf_end_x: f32,
    playhead_x: Option<f32>,
    clip_time_sel: Option<(f64, f64, bool)>,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let wave_oy = oy;
    let wave_h = h.max(8.0);
    let mid_y = wave_oy + wave_h * 0.5;

    // 1. Timeline background (shared with the arrangement lanes): lane base,
    //    zebra bar columns, and grid lines across the waveform area.
    let (grid_step, bpb) = grid_lines;
    paint_timeline_grid(
        window,
        Bounds::new(point(px(ox), px(wave_oy)), size(px(w), px(wave_h))),
        Some(rgb(PALETTE.bg_lane)),
        px_per_beat,
        bpb,
        scroll_x,
        grid_step,
        &PALETTE,
    );

    // 2. Dim outside the active playback region so the active part matches the arrangement.
    let active_left = region_x0.clamp(0.0, w);
    let active_right = region_x1.clamp(active_left, w);
    let outside_dim = rgba(0x00000059);
    if active_left > 0.0 {
        window.paint_quad(fill(
            Bounds::new(point(px(ox), px(wave_oy)), size(px(active_left), px(wave_h))),
            outside_dim,
        ));
    }
    if active_right < w {
        window.paint_quad(fill(
            Bounds::new(
                point(px(ox + active_right), px(wave_oy)),
                size(px(w - active_right), px(wave_h)),
            ),
            outside_dim,
        ));
    }

    // 4. Center zero line
    window.paint_quad(fill(
        Bounds::new(point(px(ox), px(mid_y)), size(px(w), px(1.0))),
        rgb(0x2D313A),
    ));

    // 5. Full-buffer continuous LOD waveform:
    //    - Greyed out outside [region_x0, region_x1]
    //    - Full clip color inside [region_x0, region_x1]
    //    When warped, paint piecewise-linear segments directly from `source` so dragging
    //    Warp Markers stretches the waveform smoothly at display refresh rate.
    let grey_color: Hsla = rgba(0x7A829058).into();
    let active_color: Hsla = track_rgb(clip_color).into();

    if let Some(map) = warp_map {
        for pair in map.anchors().windows(2) {
            let a = pair[0];
            let b = pair[1];
            let src_dur = b.source_sec - a.source_sec;
            let beat_dur = b.beat - a.beat;
            if src_dur <= 1e-9 || beat_dur <= 1e-9 {
                continue;
            }
            let seg_x0 = (a.beat as f32) * px_per_beat - scroll_x;
            let seg_x1 = (b.beat as f32) * px_per_beat - scroll_x;
            let vis_x0 = seg_x0.max(0.0);
            let vis_x1 = seg_x1.min(w);
            if vis_x1 <= vis_x0 {
                continue;
            }
            let seg_px_per_sec = (beat_dur * px_per_beat as f64) / src_dur;
            if seg_px_per_sec <= 1e-6 {
                continue;
            }
            let scroll_secs = a.source_sec - (seg_x0 as f64) / seg_px_per_sec;

            // Left grey part of this segment
            let l_end = vis_x1.min(region_x0);
            if l_end > vis_x0 {
                paint_waveform_segment(
                    tiles,
                    buffer,
                    ox,
                    wave_oy,
                    wave_h,
                    vis_x0,
                    l_end,
                    scroll_secs,
                    seg_px_per_sec,
                    grey_color,
                    window,
                );
            }
            // Active colored part of this segment
            let act_s = vis_x0.max(region_x0);
            let act_e = vis_x1.min(region_x1);
            if act_e > act_s {
                paint_waveform_segment(
                    tiles,
                    buffer,
                    ox,
                    wave_oy,
                    wave_h,
                    act_s,
                    act_e,
                    scroll_secs,
                    seg_px_per_sec,
                    active_color,
                    window,
                );
            }
            // Right grey part of this segment
            let r_start = vis_x0.max(region_x1);
            if vis_x1 > r_start {
                paint_waveform_segment(
                    tiles,
                    buffer,
                    ox,
                    wave_oy,
                    wave_h,
                    r_start,
                    vis_x1,
                    scroll_secs,
                    seg_px_per_sec,
                    grey_color,
                    window,
                );
            }
        }

        // Subtle vertical Warp Marker guide lines through the waveform.
        for (idx, m) in warp_markers.iter().enumerate() {
            let mx = (m.beat as f32) * px_per_beat - scroll_x;
            if mx >= -2.0 && mx <= w + 2.0 {
                let is_sel = selected_warp_marker == Some(idx);
                let line_color = if is_sel {
                    rgba(0xF2C94CCC)
                } else {
                    rgba(0xF2C94C55)
                };
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + mx), px(wave_oy)), size(px(1.0), px(wave_h))),
                    line_color,
                ));
            }
        }
    } else {
        let vis_buf_end = buf_end_x.clamp(0.0, w);
        if vis_buf_end > 0.0 && px_per_sec > 1e-6 {
            let scroll_secs = (scroll_x as f64) / px_per_sec;

            // Left cropped-out (greyed-out) segment
            let left_end = region_x0.clamp(0.0, vis_buf_end);
            if left_end > 0.0 {
                paint_waveform_segment(
                    tiles,
                    buffer,
                    ox,
                    wave_oy,
                    wave_h,
                    0.0,
                    left_end,
                    scroll_secs,
                    px_per_sec,
                    grey_color,
                    window,
                );
            }

            // Active playback region segment
            let act_start = region_x0.clamp(0.0, vis_buf_end);
            let act_end = region_x1.clamp(act_start, vis_buf_end);
            if act_end > act_start {
                paint_waveform_segment(
                    tiles,
                    buffer,
                    ox,
                    wave_oy,
                    wave_h,
                    act_start,
                    act_end,
                    scroll_secs,
                    px_per_sec,
                    active_color,
                    window,
                );
            }

            // Right cropped-out (greyed-out) segment
            let right_start = region_x1.clamp(0.0, vis_buf_end);
            if vis_buf_end > right_start {
                paint_waveform_segment(
                    tiles,
                    buffer,
                    ox,
                    wave_oy,
                    wave_h,
                    right_start,
                    vis_buf_end,
                    scroll_secs,
                    px_per_sec,
                    grey_color,
                    window,
                );
            }
        }
    }

    // 6. Active thin snapped highlight line / time selection
    paint_time_selection_overlay(
        ox,
        wave_oy,
        w,
        wave_h,
        px_per_beat,
        scroll_x,
        clip_time_sel,
        window,
    );

    // 8. Live playhead
    if let Some(px_pos) = playhead_x {
        if px_pos >= 0.0 && px_pos <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + px_pos), px(oy)), size(px(1.5), px(h))),
                rgb(PALETTE.accent),
            ));
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ActiveLaneDrag {
    Marker {
        lane: MidiLaneKind,
        note_idx: usize,
        current_norm: f32,
    },
    Draw {
        lane: MidiLaneKind,
        start_x: Pixels,
        start_y: Pixels,
        current_x: Pixels,
        current_y: Pixels,
        ramp: bool,
    },
}

struct PianoPaintNote {
    x: f32,
    y: f32,
    w: f32,
    velocity: u8,
    probability: f32,
    in_region: bool,
    label: Option<SharedString>,
}

struct MidiLaneMarker {
    x: f32,
    norm: f32,
    in_region: bool,
    selected: bool,
    hovered: bool,
}

#[inline]
fn midi_lane_y_for_norm(norm: f32, lane_h: f32) -> f32 {
    let usable = (lane_h - MIDI_LANE_TOP_PAD - MIDI_LANE_BOT_PAD).max(1.0);
    MIDI_LANE_TOP_PAD + (1.0 - norm.clamp(0.0, 1.0)) * usable
}

fn hit_test_midi_lane_marker(
    midi: &MidiClip,
    lane: MidiLaneKind,
    local_x: f32,
    local_y: f32,
    lane_h: f32,
    px_per_beat: f32,
    scroll_x: f32,
    selected_note_indices: &BTreeSet<usize>,
) -> Option<usize> {
    if px_per_beat <= 0.0 || lane_h <= 1.0 {
        return None;
    }
    let y_base = lane_h - MIDI_LANE_BOT_PAD;
    let mut best: Option<(usize, f32, bool)> = None; // (idx, score, is_selected)
    for (idx, note) in midi.notes.iter().enumerate() {
        let nx = (note.start_beat as f32) * px_per_beat - scroll_x;
        let dx = (local_x - nx).abs();
        if dx > 8.0 {
            continue;
        }
        let norm = match lane {
            MidiLaneKind::Velocity => (note.velocity.clamp(1, 127) as f32) / 127.0,
            MidiLaneKind::Probability => note.probability.clamp(0.0, 1.0),
        };
        let ny = midi_lane_y_for_norm(norm, lane_h);
        let dy_head = (local_y - ny).abs();
        let on_head = dx <= 8.0 && dy_head <= 8.0;
        let on_stem = dx <= 4.5 && local_y >= ny - 2.0 && local_y <= y_base + 4.0;
        if !on_head && !on_stem {
            continue;
        }
        let dist = if on_head {
            (dx * dx + dy_head * dy_head).sqrt()
        } else {
            10.0 + dx + (local_y - ny).abs() * 0.1
        };
        let is_sel = selected_note_indices.contains(&idx);
        let better = match best {
            None => true,
            Some((_, best_dist, best_sel)) => {
                // Prefer head hits over stem hits, and selected notes on ties
                (is_sel && !best_sel && dist <= best_dist + 3.0) || dist < best_dist
            }
        };
        if better {
            best = Some((idx, dist, is_sel));
        }
    }
    best.map(|(idx, _, _)| idx)
}

#[allow(clippy::too_many_arguments)]
fn render_midi_piano_roll<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip: &Clip,
    midi: &MidiClip,
    bpm: f64,
    px_per_beat: f32,
    scroll_x: f32,
    scroll_y: f32,
    view_w: f32,
    grid_lines: (f64, u32),
    grid_cursor: Option<CursorStyle>,
    audition_pitch: Option<u8>,
    selected_note_indices: &BTreeSet<usize>,
    hovered_piano_note_idx: Option<usize>,
    hovered_lane_note: Option<(MidiLaneKind, usize)>,
    show_velocity_lane: bool,
    show_probability_lane: bool,
    vel_rand_amount: u8,
    prob_rand_amount: f32,
    active_lane_drag: Option<ActiveLaneDrag>,
    detail_playhead_beat: Option<f64>,
    clip_time_sel: Option<(f64, f64, bool)>,
    detail_insert_marker_beat: f64,
    marquee_rect: Option<(f32, f32, f32, f32)>,
    view_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    vscroll_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    grid_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    velocity_lane_bounds: Rc<Cell<Bounds<Pixels>>>,
    probability_lane_bounds: Rc<Cell<Bounds<Pixels>>>,
    overlay_layout: Rc<RefCell<OverlayLayout>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let clip_id = clip.id;
    let clip_color = clip.color;
    let beats_per_bar = grid_lines.1.max(1);
    let bpm = bpm.max(1.0);
    let px_per_sec = (px_per_beat as f64) * bpm / 60.0;
    let loop_beats = clip.loop_length_beats.max(0.0625);
    let region_start_beat = midi.offset_beats.max(0.0);
    let region_end_beat = region_start_beat + loop_beats;
    // Origin beat so `clip_origin_beat + content_beat == clip.start_beat + (content_beat - region_start_beat)`.
    let clip_origin_beat = clip.start_beat - region_start_beat;
    let region_x0 = (region_start_beat as f32) * px_per_beat - scroll_x;
    let region_x1 = (region_end_beat as f32) * px_per_beat - scroll_x;
    let total_rows = (MAX_PITCH - MIN_PITCH) as usize + 1;
    let total_h = (total_rows as f32) * PIANO_ROW_H;
    let playhead_x = detail_playhead_beat.map(|b| (b as f32) * px_per_beat - scroll_x);

    let raw_view_h = f32::from(vscroll_bounds_cell.get().size.height);
    let eff_view_h = if raw_view_h > 1.0 { raw_view_h } else { total_h };
    let max_scroll_y = if raw_view_h > 1.0 {
        (total_h - raw_view_h).max(0.0)
    } else {
        total_h
    };
    let clamped_scroll_y = scroll_y.clamp(0.0, max_scroll_y);

    let first_row = ((clamped_scroll_y / PIANO_ROW_H).floor().max(0.0) as usize)
        .saturating_sub(1)
        .min(total_rows);
    let last_row = (((clamped_scroll_y + eff_view_h) / PIANO_ROW_H).ceil().max(0.0) as usize + 1)
        .min(total_rows);

    let grid_bounds_paint = grid_bounds_cell.clone();
    let grid_bounds_hover = grid_bounds_cell.clone();
    let grid_bounds_click = grid_bounds_cell;

    let eff_view_w = if view_w > 1.0 { view_w } else { 1600.0 };
    let vis_start_beat = (scroll_x / px_per_beat).max(0.0) as f64;
    let vis_end_beat = ((scroll_x + eff_view_w + 48.0) / px_per_beat).max(0.0) as f64;

    // O(log N) horizontally + vertically culled notes (dimmed outside active Clip Region)
    let stats = midi.notes.stats();
    let max_dur = stats.max_duration_beats.max(0.0);
    let rel_lo = (vis_start_beat - max_dur).max(0.0);
    let p_start = stats.sorted.partition_point(|n| n.start_beat < rel_lo);
    let mut primary_notes: Vec<PianoPaintNote> = Vec::new();
    for note in &stats.sorted[p_start..] {
        if note.start_beat >= vis_end_beat {
            break;
        }
        if note.pitch < MIN_PITCH || note.pitch > MAX_PITCH {
            continue;
        }
        let row = (MAX_PITCH - note.pitch) as usize;
        if row < first_row || row >= last_row {
            continue;
        }
        let end_b = note.start_beat + note.duration_beats;
        if end_b < vis_start_beat {
            continue;
        }
        let x = (note.start_beat as f32) * px_per_beat - scroll_x;
        let w = ((note.duration_beats as f32) * px_per_beat).max(10.0);
        let y = (row as f32) * PIANO_ROW_H - clamped_scroll_y + 1.0;
        let in_region =
            note.start_beat >= region_start_beat - 1e-6 && note.start_beat < region_end_beat - 1e-6;
        let label = if w >= 26.0 {
            Some(note_name(note.pitch))
        } else {
            None
        };
        primary_notes.push(PianoPaintNote {
            x,
            y,
            w,
            velocity: note.velocity,
            probability: note.probability,
            in_region,
            label,
        });
    }

    // Cross-hover highlight when hovering a Velocity/Probability marker
    let hovered_note_rect: Option<(f32, f32, f32)> = hovered_lane_note
        .map(|(_, idx)| idx)
        .or_else(|| match active_lane_drag {
            Some(ActiveLaneDrag::Marker { note_idx, .. }) => Some(note_idx),
            _ => None,
        })
        .and_then(|idx| midi.notes.get(idx))
        .and_then(|note| {
            if note.pitch < MIN_PITCH || note.pitch > MAX_PITCH {
                return None;
            }
            let row = (MAX_PITCH - note.pitch) as usize;
            if row < first_row || row >= last_row {
                return None;
            }
            let end_b = note.start_beat + note.duration_beats;
            if end_b < vis_start_beat || note.start_beat >= vis_end_beat {
                return None;
            }
            let x = (note.start_beat as f32) * px_per_beat - scroll_x;
            let w = ((note.duration_beats as f32) * px_per_beat).max(10.0);
            let y = (row as f32) * PIANO_ROW_H - clamped_scroll_y + 1.0;
            Some((x, y, w))
        });

    let lane_h = if show_velocity_lane && show_probability_lane {
        MIDI_LANE_H_BOTH
    } else {
        MIDI_LANE_H_SINGLE
    };
    let cross_hovered_idx = hovered_piano_note_idx
        .or(hovered_lane_note.map(|(_, idx)| idx))
        .or_else(|| match active_lane_drag {
            Some(ActiveLaneDrag::Marker { note_idx, .. }) => Some(note_idx),
            _ => None,
        });

    let build_lane_markers = |lane: MidiLaneKind| -> Vec<MidiLaneMarker> {
        let mut markers = Vec::new();
        for (idx, note) in midi.notes.iter().enumerate() {
            if note.start_beat < vis_start_beat - 0.1 || note.start_beat >= vis_end_beat {
                continue;
            }
            let x = (note.start_beat as f32) * px_per_beat - scroll_x;
            let norm = match lane {
                MidiLaneKind::Velocity => (note.velocity.clamp(1, 127) as f32) / 127.0,
                MidiLaneKind::Probability => note.probability.clamp(0.0, 1.0),
            };
            let in_region = note.start_beat >= region_start_beat - 1e-6
                && note.start_beat < region_end_beat - 1e-6;
            markers.push(MidiLaneMarker {
                x,
                norm,
                in_region,
                selected: selected_note_indices.contains(&idx),
                hovered: cross_hovered_idx == Some(idx),
            });
        }
        markers
    };
    let velocity_markers = if show_velocity_lane {
        build_lane_markers(MidiLaneKind::Velocity)
    } else {
        Vec::new()
    };
    let probability_markers = if show_probability_lane {
        build_lane_markers(MidiLaneKind::Probability)
    } else {
        Vec::new()
    };
    let lane_readout = |lane: MidiLaneKind| -> Option<SharedString> {
        if let Some(ActiveLaneDrag::Marker {
            lane: d_lane,
            current_norm,
            ..
        }) = active_lane_drag
        {
            if d_lane == lane {
                return Some(match lane {
                    MidiLaneKind::Velocity => {
                        let v = (current_norm * 126.0).round() as u8 + 1;
                        format!("Vel {v}").into()
                    }
                    MidiLaneKind::Probability => {
                        let pct = (current_norm * 100.0).round() as u8;
                        format!("Prob {pct}%").into()
                    }
                });
            }
        }
        let idx = hovered_lane_note
            .filter(|&(l, _)| l == lane)
            .map(|(_, i)| i)
            .or(hovered_piano_note_idx)?;
        let note = midi.notes.get(idx)?;
        Some(match lane {
            MidiLaneKind::Velocity => format!("Vel {}", note.velocity).into(),
            MidiLaneKind::Probability => {
                format!("Prob {}%", (note.probability * 100.0).round() as u8).into()
            }
        })
    };
    let vel_readout = if show_velocity_lane {
        lane_readout(MidiLaneKind::Velocity)
    } else {
        None
    };
    let prob_readout = if show_probability_lane {
        lane_readout(MidiLaneKind::Probability)
    } else {
        None
    };

    // Selected note highlights in O(|selected|) directly by index on `midi.notes`
    let mut selected_notes: Vec<(f32, f32, f32)> = Vec::new();
    for &idx in selected_note_indices {
        let Some(note) = midi.notes.get(idx) else {
            continue;
        };
        if note.pitch < MIN_PITCH || note.pitch > MAX_PITCH {
            continue;
        }
        let row = (MAX_PITCH - note.pitch) as usize;
        if row < first_row || row >= last_row {
            continue;
        }
        let end_b = note.start_beat + note.duration_beats;
        if end_b < vis_start_beat || note.start_beat >= vis_end_beat {
            continue;
        }
        let x = (note.start_beat as f32) * px_per_beat - scroll_x;
        let w = ((note.duration_beats as f32) * px_per_beat).max(10.0);
        let y = (row as f32) * PIANO_ROW_H - clamped_scroll_y + 1.0;
        selected_notes.push((x, y, w));
    }

    let show_vscroll = raw_view_h > 1.0 && total_h > raw_view_h + 0.5;
    let vscroll_geom = if show_vscroll {
        let rail_h = raw_view_h.max(24.0);
        let thumb_h = ((raw_view_h / total_h) * rail_h).clamp(24.0, rail_h);
        let travel = (rail_h - thumb_h).max(0.0);
        let thumb_y = if max_scroll_y > 0.0 {
            (clamped_scroll_y / max_scroll_y) * travel
        } else {
            0.0
        };
        Some((thumb_h, thumb_y, travel))
    } else {
        None
    };

    let overlay_detail_clip = overlay_layout;

    div()
        .id("clip-detail-midi-view")
        .relative()
        .flex_1()
        .w_full()
        .overflow_hidden()
        .flex()
        .flex_row()
        // Left gutter + Piano Keys column
        .child(
            div()
                .flex_none()
                .w(px(PIANO_KEY_W))
                .h_full()
                .bg(rgb(p.bg_dark))
                .flex()
                .flex_col()
                // Matching spacers for Time Ruler, Clip Region, and Scrub Area
                .child(
                    div()
                        .flex_none()
                        .h(px(RULER_H))
                        .w_full()
                        .bg(rgb(p.bg_dark))
                        .border_r_1()
                        .border_b_1()
                        .border_color(rgb(p.border)),
                )
                .child(
                    div()
                        .flex_none()
                        .h(px(MARKER_LANE_H))
                        .w_full()
                        .bg(rgb(0x1B1E24))
                        .border_r_1()
                        .border_b_1()
                        .border_color(rgb(0x2A2E37)),
                )
                .child(
                    div()
                        .flex_none()
                        .h(px(SCRUB_AREA_H))
                        .w_full()
                        .bg(rgb(0x191C22))
                        .border_r_1()
                        .border_b_1()
                        .border_color(rgb(p.border)),
                )
                // Virtualized Piano Keys canvas
                .child(
                    div()
                        .id("pr-keys-col")
                        .flex_1()
                        .w_full()
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                if is_pan_mod(&ev.modifiers) {
                                    this.start_pan(
                                        ActivePanel::ClipDetail,
                                        ev.position,
                                        true,
                                        cx,
                                    );
                                    return;
                                }
                                let ly = this.detail_content_y(ev.position.y);
                                let row_idx = (ly / PIANO_ROW_H).floor() as i32;
                                let pitch = (MAX_PITCH as i32 - row_idx)
                                    .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                                    as u8;
                                this.start_piano_audition(track_id, pitch, cx);
                            }),
                        )
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, cx| {
                                    paint_piano_keys_canvas(
                                        bounds,
                                        first_row,
                                        last_row,
                                        clamped_scroll_y,
                                        audition_pitch,
                                        window,
                                        cx,
                                    );
                                },
                            )
                            .size_full(),
                        ),
                )
                .when(show_velocity_lane, |el| {
                    el.child(render_midi_lane_gutter(
                        track_id,
                        clip_id,
                        MidiLaneKind::Velocity,
                        lane_h,
                        vel_rand_amount,
                        prob_rand_amount,
                        cx,
                    ))
                })
                .when(show_probability_lane, |el| {
                    el.child(render_midi_lane_gutter(
                        track_id,
                        clip_id,
                        MidiLaneKind::Probability,
                        lane_h,
                        vel_rand_amount,
                        prob_rand_amount,
                        cx,
                    ))
                }),
        )
        // Right timeline column: shared Time Ruler, Clip Region, Scrub Area + Piano Roll Grid
        .child(
            div()
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    canvas(
                        move |bounds, _w, _cx| {
                            overlay_detail_clip.borrow_mut().detail_clip = OverlayRect {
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
                .child(render_detail_time_ruler(
                    "clip-detail-midi-ruler",
                    true,
                    clip_origin_beat,
                    px_per_beat,
                    px_per_sec,
                    beats_per_bar,
                    scroll_x,
                    view_w,
                    playhead_x,
                    cx,
                ))
                .child(render_detail_clip_region_lane(
                    track_id,
                    clip_id,
                    clip_color,
                    true,
                    region_x0,
                    region_x1,
                    view_w,
                    cx,
                ))
                .child(render_detail_scrub_area(
                    "clip-detail-midi-scrub-area",
                    true,
                    clip_origin_beat,
                    beats_per_bar,
                    px_per_beat,
                    scroll_x,
                    clip_time_sel,
                    detail_insert_marker_beat,
                    cx,
                ))
                .child(
                    div()
                        .id("clip-detail-piano-roll-vscroll")
                        .relative()
                        .flex_1()
                        .w_full()
                        .overflow_hidden()
                        .bg(rgb(0x181A1F))
                        .child(
                            canvas(
                                move |bounds, _w, _cx| {
                                    vscroll_bounds_cell.set(bounds);
                                },
                                |_bounds, _, _w, _cx| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        // Stationary viewport-clipped piano roll canvas (vertical & horizontal virtualization)
                        .child(
                            div()
                                .id("clip-detail-piano-roll-grid")
                                .relative()
                                .size_full()
                                .overflow_hidden()
                                .when_some(grid_cursor, |el, c| el.cursor(c))
                                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
                                    if this.drag_state.is_some() {
                                        return;
                                    }
                                    let b = grid_bounds_hover.get();
                                    let lx_vis = f32::from(ev.position.x - b.origin.x);
                                    let content_y = this.detail_content_y(ev.position.y);
                                    let next = this
                                        .project
                                        .clip(track_id, clip_id)
                                        .and_then(|c| match &c.kind {
                                            ClipKind::Midi(m) => hit_test_piano_roll_note(
                                                m,
                                                lx_vis,
                                                content_y,
                                                this.detail_view.px_per_beat,
                                                this.detail_view.scroll_x,
                                            ),
                                            _ => None,
                                        })
                                        .map(|hit| (track_id, clip_id, hit.idx, hit.zone));
                                    if this.hovered_piano_note != next {
                                        this.hovered_piano_note = next;
                                        this.notify_clip_detail(cx);
                                    }
                                }))
                                .on_hover(cx.listener(|this, hovered: &bool, _w, cx| {
                                    if !*hovered && this.hovered_piano_note.is_some() {
                                        this.hovered_piano_note = None;
                                        this.notify_clip_detail(cx);
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.active_panel = ActivePanel::ClipDetail;
                                        if is_pan_mod(&ev.modifiers) {
                                            this.start_pan(
                                                ActivePanel::ClipDetail,
                                                ev.position,
                                                true,
                                                cx,
                                            );
                                            return;
                                        }
                                        let b = grid_bounds_click.get();
                                        let lx_vis = f32::from(ev.position.x - b.origin.x);
                                        let content_y = this.detail_content_y(ev.position.y);
                                        let hit = this
                                            .project
                                            .clip(track_id, clip_id)
                                            .and_then(|c| match &c.kind {
                                                ClipKind::Midi(m) => hit_test_piano_roll_note(
                                                    m,
                                                    lx_vis,
                                                    content_y,
                                                    this.detail_view.px_per_beat,
                                                    this.detail_view.scroll_x,
                                                ),
                                                _ => None,
                                            });

                                        if let Some(hit) = hit {
                                            let idx = hit.idx;
                                            if let Some(edge) = hit.zone.resize_edge() {
                                                if !this.selected_note_indices.contains(&idx) {
                                                    this.selected_note_indices.clear();
                                                    this.selected_note_indices.insert(idx);
                                                }
                                                this.snapshot_selected_notes_for_drag(track_id, clip_id);
                                                let sel_indices: Vec<usize> =
                                                    this.selected_note_indices.iter().copied().collect();
                                                let label = if sel_indices.len() > 1 {
                                                    "Resize MIDI Notes"
                                                } else {
                                                    "Resize MIDI Note"
                                                };
                                                this.begin_drag_undo(
                                                    label,
                                                    daw_core::FocusTarget::MidiNote {
                                                        track_id,
                                                        clip_id,
                                                        pitch: hit.pitch,
                                                        start_beat: hit.start_beat,
                                                        note_indices: sel_indices,
                                                    },
                                                );
                                                this.drag_state = Some(DragState::ResizeMidiNote {
                                                    track_id,
                                                    clip_id,
                                                    note_idx: idx,
                                                    orig_pitch: hit.pitch,
                                                    orig_start_beat: hit.start_beat,
                                                    orig_duration_beats: hit.duration_beats,
                                                    edge,
                                                    start_x: ev.position.x,
                                                    has_dragged: false,
                                                });
                                                this.notify_clip_detail(cx);
                                                return;
                                            }

                                            if ev.modifiers.shift {
                                                if this.selected_note_indices.contains(&idx) {
                                                    this.selected_note_indices.remove(&idx);
                                                } else {
                                                    this.selected_note_indices.insert(idx);
                                                }
                                                this.time_selection = None;
                                                this.notify_clip_detail(cx);
                                                this.notify_arrangement(cx);
                                                return;
                                            }
                                            if !this.selected_note_indices.contains(&idx) {
                                                this.selected_note_indices.clear();
                                                this.selected_note_indices.insert(idx);
                                            }
                                            this.time_selection = None;
                                            this.snapshot_selected_notes_for_drag(track_id, clip_id);
                                            let sel_indices: Vec<usize> =
                                                this.selected_note_indices.iter().copied().collect();
                                            let label = if sel_indices.len() > 1 {
                                                "Move MIDI Notes"
                                            } else {
                                                "Move MIDI Note"
                                            };
                                            this.begin_drag_undo(
                                                label,
                                                daw_core::FocusTarget::MidiNote {
                                                    track_id,
                                                    clip_id,
                                                    pitch: hit.pitch,
                                                    start_beat: hit.start_beat,
                                                    note_indices: sel_indices,
                                                },
                                            );
                                            this.drag_state = Some(DragState::MoveMidiNote {
                                                track_id,
                                                clip_id,
                                                note_idx: idx,
                                                orig_pitch: hit.pitch,
                                                orig_start_beat: hit.start_beat,
                                                orig_duration_beats: hit.duration_beats,
                                                start_x: ev.position.x,
                                                start_y: ev.position.y,
                                                has_dragged: false,
                                            });
                                            this.notify_clip_detail(cx);
                                            return;
                                        }

                                        let effective_write = this.piano_roll_draw_mode ^ ev.modifiers.alt;
                                        if effective_write {
                                            let lx = lx_vis.max(0.0) + this.detail_view.scroll_x;
                                            let raw_beat = (lx / px_per_beat.max(1.0)) as f64;
                                            let snapped_beat =
                                                snap_to_grid_floor(raw_beat, this.detail_snap_beats())
                                                    .max(0.0);
                                            let row_idx = (content_y / PIANO_ROW_H).floor() as i32;
                                            let pitch = (MAX_PITCH as i32 - row_idx)
                                                .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                                                as u8;
                                            this.start_draw_midi_note(
                                                track_id,
                                                clip_id,
                                                pitch,
                                                snapped_beat,
                                                ev.position.x,
                                                cx,
                                            );
                                        } else {
                                            this.start_marquee_select_notes(
                                                track_id,
                                                clip_id,
                                                ev.position,
                                                ev.modifiers.shift,
                                                cx,
                                            );
                                        }
                                    }),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.active_panel = ActivePanel::ClipDetail;
                                        let b = grid_bounds_click_r(&this.detail_grid_bounds);
                                        let lx_vis = f32::from(ev.position.x - b.origin.x);
                                        let content_y = this.detail_content_y(ev.position.y);
                                        let hit = this
                                            .project
                                            .clip(track_id, clip_id)
                                            .and_then(|c| match &c.kind {
                                                ClipKind::Midi(m) => hit_test_piano_roll_note(
                                                    m,
                                                    lx_vis,
                                                    content_y,
                                                    this.detail_view.px_per_beat,
                                                    this.detail_view.scroll_x,
                                                ),
                                                _ => None,
                                            });
                                        if let Some(hit) = hit {
                                            this.delete_midi_note(track_id, clip_id, hit.idx, cx);
                                        }
                                    }),
                                )
                                // Single unified Piano Roll canvas (rows + grid + Clip Region dimming/boundaries + notes + marquee + time sel + playhead)
                                .child(
                                    canvas(
                                        move |bounds, _window, _cx| {
                                            view_bounds_cell.set(bounds);
                                            grid_bounds_paint.set(bounds);
                                        },
                                        move |bounds, _, window, cx| {
                                            paint_piano_roll_canvas(
                                                bounds,
                                                first_row,
                                                last_row,
                                                clamped_scroll_y,
                                                px_per_beat,
                                                scroll_x,
                                                grid_lines,
                                                region_x0,
                                                region_x1,
                                                clip_color,
                                                &primary_notes,
                                                &selected_notes,
                                                hovered_note_rect,
                                                marquee_rect,
                                                playhead_x,
                                                clip_time_sel,
                                                window,
                                                cx,
                                            );
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                ),
                        )
                        .when_some(vscroll_geom, |el, (thumb_h, thumb_y, travel)| {
                            el.child(
                                div()
                                    .id("pr-vscroll-rail")
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .w(px(7.0))
                                    .bg(rgba(0x0D0F12AA))
                                    .child(
                                        div()
                                            .id("pr-vscroll-thumb")
                                            .absolute()
                                            .left(px(1.0))
                                            .right(px(1.0))
                                            .top(px(thumb_y))
                                            .h(px(thumb_h))
                                            .rounded(px(3.0))
                                            .bg(rgba(0x8B949E88))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                                    cx.stop_propagation();
                                                    this.drag_state = Some(DragState::ScrollPianoY {
                                                        start_y: ev.position.y,
                                                        start_scroll_y: this.piano_roll_scroll_y,
                                                        travel_px: travel.max(1.0),
                                                        max_scroll_y,
                                                    });
                                                }),
                                            ),
                                    ),
                            )
                        }),
                )
                .when(show_velocity_lane, |el| {
                    el.child(render_midi_lane_canvas(
                        track_id,
                        clip_id,
                        MidiLaneKind::Velocity,
                        lane_h,
                        px_per_beat,
                        scroll_x,
                        grid_lines,
                        region_x0,
                        region_x1,
                        clip_color,
                        velocity_markers,
                        vel_readout,
                        active_lane_drag,
                        playhead_x,
                        velocity_lane_bounds,
                        cx,
                    ))
                })
                .when(show_probability_lane, |el| {
                    el.child(render_midi_lane_canvas(
                        track_id,
                        clip_id,
                        MidiLaneKind::Probability,
                        lane_h,
                        px_per_beat,
                        scroll_x,
                        grid_lines,
                        region_x0,
                        region_x1,
                        clip_color,
                        probability_markers,
                        prob_readout,
                        active_lane_drag,
                        playhead_x,
                        probability_lane_bounds,
                        cx,
                    ))
                })
                .child(render_detail_clip_region_lines(region_x0, region_x1)),
        )
}

fn render_midi_lane_gutter<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip_id: ClipId,
    lane: MidiLaneKind,
    lane_h: f32,
    vel_rand_amount: u8,
    prob_rand_amount: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let (id_prefix, title, accent_hex, amt_text) = match lane {
        MidiLaneKind::Velocity => (
            "vel-lane",
            "VEL",
            p.accent,
            format!("±{vel_rand_amount}"),
        ),
        MidiLaneKind::Probability => (
            "prob-lane",
            "PROB",
            0x6BB5D8,
            format!("±{}%", (prob_rand_amount * 100.0).round() as u8),
        ),
    };

    div()
        .id((id_prefix, 0u32))
        .flex_none()
        .h(px(lane_h))
        .w_full()
        .bg(rgb(0x191C22))
        .border_t_1()
        .border_r_1()
        .border_color(rgb(p.border))
        .px(px(3.0))
        .py(px(3.0))
        .flex()
        .flex_col()
        .justify_between()
        .items_center()
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(8.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(accent_hex))
                .child(title),
        )
        .child(
            div()
                .id((id_prefix, 1u32))
                .w_full()
                .h(px(16.0))
                .rounded(px(2.5))
                .bg(rgb(p.bg_surface))
                .hover(|s| s.bg(rgb(0x363B46)))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(8.5))
                .text_color(rgb(p.text_primary))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::ClipDetail;
                        this.randomize_midi_lane(track_id, clip_id, lane, cx);
                    }),
                )
                .child("Rand"),
        )
        .child(
            div()
                .id((id_prefix, 2u32))
                .w_full()
                .h(px(15.0))
                .rounded(px(2.0))
                .bg(rgb(0x14171C))
                .border_1()
                .border_color(rgb(0x2A2E37))
                .flex()
                .items_center()
                .justify_center()
                .cursor_ns_resize()
                .text_size(px(8.0))
                .text_color(rgb(p.text_muted))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::ClipDetail;
                        this.start_adjust_midi_lane_random_amount(lane, ev.position);
                    }),
                )
                .child(amt_text),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_midi_lane_canvas<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip_id: ClipId,
    lane: MidiLaneKind,
    lane_h: f32,
    px_per_beat: f32,
    scroll_x: f32,
    grid_lines: (f64, u32),
    region_x0: f32,
    region_x1: f32,
    clip_color: TrackColor,
    markers: Vec<MidiLaneMarker>,
    readout: Option<SharedString>,
    active_lane_drag: Option<ActiveLaneDrag>,
    playhead_x: Option<f32>,
    lane_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let id = match lane {
        MidiLaneKind::Velocity => "clip-detail-velocity-lane",
        MidiLaneKind::Probability => "clip-detail-probability-lane",
    };
    let bounds_paint = lane_bounds_cell.clone();
    let bounds_hover = lane_bounds_cell.clone();
    let bounds_click = lane_bounds_cell;

    let ramp_line = match active_lane_drag {
        Some(ActiveLaneDrag::Draw {
            lane: d_lane,
            start_x,
            start_y,
            current_x,
            current_y,
            ramp: true,
        }) if d_lane == lane => Some((start_x, start_y, current_x, current_y)),
        _ => None,
    };

    div()
        .id(id)
        .flex_none()
        .relative()
        .h(px(lane_h))
        .w_full()
        .overflow_hidden()
        .bg(rgb(0x16181D))
        .border_t_1()
        .border_color(rgb(p.border))
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
            if this.drag_state.is_some() {
                return;
            }
            let b = bounds_hover.get();
            let lx = f32::from(ev.position.x - b.origin.x);
            let ly = f32::from(ev.position.y - b.origin.y);
            let h = f32::from(b.size.height);
            let next = this
                .project
                .clip(track_id, clip_id)
                .and_then(|c| match &c.kind {
                    ClipKind::Midi(m) => hit_test_midi_lane_marker(
                        m,
                        lane,
                        lx,
                        ly,
                        h,
                        this.detail_view.px_per_beat,
                        this.detail_view.scroll_x,
                        &this.selected_note_indices,
                    ),
                    _ => None,
                })
                .map(|idx| (track_id, clip_id, lane, idx));
            if this.hovered_midi_lane_note != next {
                this.hovered_midi_lane_note = next;
                this.notify_clip_detail(cx);
            }
        }))
        .on_hover(cx.listener(move |this, hovered: &bool, _w, cx| {
            if !*hovered {
                if let Some((_, _, l, _)) = this.hovered_midi_lane_note {
                    if l == lane {
                        this.hovered_midi_lane_note = None;
                        this.notify_clip_detail(cx);
                    }
                }
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.active_panel = ActivePanel::ClipDetail;
                if is_pan_mod(&ev.modifiers) {
                    this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                    return;
                }
                if ev.modifiers.alt {
                    this.start_draw_midi_lane(track_id, clip_id, lane, ev.position, true, cx);
                    return;
                }
                let b = bounds_click.get();
                let lx = f32::from(ev.position.x - b.origin.x);
                let ly = f32::from(ev.position.y - b.origin.y);
                let h = f32::from(b.size.height);
                let hit = this
                    .project
                    .clip(track_id, clip_id)
                    .and_then(|c| match &c.kind {
                        ClipKind::Midi(m) => hit_test_midi_lane_marker(
                            m,
                            lane,
                            lx,
                            ly,
                            h,
                            this.detail_view.px_per_beat,
                            this.detail_view.scroll_x,
                            &this.selected_note_indices,
                        ),
                        _ => None,
                    });

                if let Some(idx) = hit {
                    if ev.click_count >= 2 {
                        this.reset_midi_lane_note(track_id, clip_id, lane, idx, cx);
                        return;
                    }
                    if !this.piano_roll_draw_mode {
                        if ev.modifiers.shift {
                            if this.selected_note_indices.contains(&idx) {
                                this.selected_note_indices.remove(&idx);
                            } else {
                                this.selected_note_indices.insert(idx);
                            }
                            this.time_selection = None;
                            this.notify_clip_detail(cx);
                            return;
                        }
                        this.start_edit_midi_lane_marker(
                            track_id,
                            clip_id,
                            lane,
                            idx,
                            ev.position.y,
                            cx,
                        );
                        return;
                    }
                }
                this.start_draw_midi_lane(track_id, clip_id, lane, ev.position, false, cx);
            }),
        )
        .child(
            canvas(
                move |bounds, _w, _cx| {
                    bounds_paint.set(bounds);
                },
                move |bounds, _, window, cx| {
                    paint_midi_lane_canvas(
                        bounds,
                        lane,
                        px_per_beat,
                        scroll_x,
                        grid_lines,
                        region_x0,
                        region_x1,
                        clip_color,
                        &markers,
                        readout.as_ref(),
                        ramp_line,
                        playhead_x,
                        window,
                        cx,
                    );
                },
            )
            .size_full(),
        )
}

#[allow(clippy::too_many_arguments)]
fn paint_midi_lane_canvas(
    bounds: Bounds<Pixels>,
    lane: MidiLaneKind,
    px_per_beat: f32,
    scroll_x: f32,
    grid_lines: (f64, u32),
    region_x0: f32,
    region_x1: f32,
    clip_color: TrackColor,
    markers: &[MidiLaneMarker],
    readout: Option<&SharedString>,
    ramp_line: Option<(Pixels, Pixels, Pixels, Pixels)>,
    playhead_x: Option<f32>,
    window: &mut Window,
    cx: &mut App,
) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        // 1. Beat grid + horizontal reference guides (25%, 50%, 75%)
        let (step_beats, bpb) = grid_lines;
        paint_timeline_grid(
            window, bounds, None, px_per_beat, bpb, scroll_x, step_beats, &PALETTE,
        );
        for &ref_norm in &[0.25f32, 0.5, 0.75] {
            let gy = oy + midi_lane_y_for_norm(ref_norm, h);
            let col = if (ref_norm - 0.5).abs() < 0.01 {
                rgba(0xFFFFFF18)
            } else {
                rgba(0xFFFFFF0D)
            };
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(gy)), size(px(w), px(1.0))),
                col,
            ));
        }

        // 2. Dim outside active Clip Region
        let active_left = region_x0.clamp(0.0, w);
        let active_right = region_x1.clamp(active_left, w);
        let outside_dim = rgba(0x00000059);
        if active_left > 0.0 {
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(oy)), size(px(active_left), px(h))),
                outside_dim,
            ));
        }
        if active_right < w {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox + active_right), px(oy)),
                    size(px(w - active_right), px(h)),
                ),
                outside_dim,
            ));
        }

        // 3. Lollipop markers (unselected -> selected -> hovered for clean chord stacking)
        let base_color: Hsla = match lane {
            MidiLaneKind::Velocity => track_rgb(clip_color).into(),
            MidiLaneKind::Probability => rgb(0x6BB5D8).into(),
        };
        let mut dim_color = base_color;
        dim_color.a *= 0.35;
        let sel_ring: Hsla = rgb(0xFFFFFF).into();
        let hover_ring: Hsla = rgb(0xFFE082).into();
        let y_base = oy + h - MIDI_LANE_BOT_PAD;

        let paint_one = |m: &MidiLaneMarker, window: &mut Window| {
            let mx = ox + m.x;
            if mx < ox - 10.0 || mx > ox + w + 10.0 {
                return;
            }
            let my = oy + midi_lane_y_for_norm(m.norm, h);
            let stem_w = if m.selected || m.hovered { 2.4 } else { 1.8 };
            let head_r = if m.hovered {
                4.2
            } else if m.selected {
                3.8
            } else {
                3.2
            };
            let mut col = if m.in_region { base_color } else { dim_color };
            if m.in_region && !m.selected && !m.hovered {
                col.a *= 0.65 + 0.35 * m.norm;
            }

            // Stem
            let stem_h = (y_base - my).max(1.0);
            window.paint_quad(fill(
                Bounds::new(
                    point(px(mx - stem_w * 0.5), px(my)),
                    size(px(stem_w), px(stem_h)),
                ),
                col,
            ));

            // Head
            let mut head = fill(
                Bounds::new(
                    point(px(mx - head_r), px(my - head_r)),
                    size(px(head_r * 2.0), px(head_r * 2.0)),
                ),
                col,
            );
            head.corner_radii = Corners::all(px(head_r));
            if m.hovered {
                head.border_widths = Edges::all(px(1.5));
                head.border_color = hover_ring;
            } else if m.selected {
                head.border_widths = Edges::all(px(1.5));
                head.border_color = sel_ring;
            }
            window.paint_quad(head);
        };

        for m in markers.iter().filter(|m| !m.selected && !m.hovered) {
            paint_one(m, window);
        }
        for m in markers.iter().filter(|m| m.selected && !m.hovered) {
            paint_one(m, window);
        }
        for m in markers.iter().filter(|m| m.hovered) {
            paint_one(m, window);
        }

        // 4. Linear ramp preview line (Alt+Drag)
        if let Some((sx, sy, cx_p, cy_p)) = ramp_line {
            let p0 = point(sx, sy);
            let p1 = point(cx_p, cy_p);
            let mut pb = PathBuilder::stroke(px(1.5));
            pb.move_to(p0);
            pb.line_to(p1);
            if let Ok(path) = pb.build() {
                let ramp_col: Hsla = rgb(0xFFE082).into();
                window.paint_path(path, ramp_col);
            }
            for pt in [p0, p1] {
                let mut dot = fill(
                    Bounds::new(
                        point(pt.x - px(3.0), pt.y - px(3.0)),
                        size(px(6.0), px(6.0)),
                    ),
                    rgb(0xFFE082),
                );
                dot.corner_radii = Corners::all(px(3.0));
                window.paint_quad(dot);
            }
        }

        // 5. Live value readout pill (top-right corner)
        if let Some(label) = readout {
            let pill_w = 58.0;
            let pill_h = 15.0;
            let px0 = ox + w - pill_w - 6.0;
            let py0 = oy + 4.0;
            let mut pill = fill(
                Bounds::new(point(px(px0), px(py0)), size(px(pill_w), px(pill_h))),
                rgba(0x0E1014D8),
            );
            pill.corner_radii = Corners::all(px(3.0));
            pill.border_widths = Edges::all(px(1.0));
            pill.border_color = rgb(PALETTE.border).into();
            window.paint_quad(pill);
            let txt_hsla: Hsla = rgb(PALETTE.text_primary).into();
            paint_text_cached(
                window,
                cx,
                label,
                9.0,
                PALETTE.text_primary,
                txt_hsla,
                point(px(px0), px(py0 + 2.0)),
                pill_h - 2.0,
                TextAlign::Center,
                Some(px(pill_w)),
            );
        }

        // 6. GPUI Playhead fallback (when LiveOverlay is inactive)
        if let Some(px_pos) = playhead_x {
            if px_pos >= 0.0 && px_pos <= w {
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + px_pos), px(oy)), size(px(1.5), px(h))),
                    rgb(PALETTE.accent),
                ));
            }
        }
    });
}

#[inline]
fn grid_bounds_click_r(cell: &Rc<Cell<Bounds<Pixels>>>) -> Bounds<Pixels> {
    cell.get()
}

fn paint_piano_keys_canvas(
    bounds: Bounds<Pixels>,
    first_row: usize,
    last_row: usize,
    scroll_y: f32,
    audition_pitch: Option<u8>,
    window: &mut Window,
    cx: &mut App,
) {
    let p = PALETTE;
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width).max(1.0);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        let dark_pri: Hsla = rgb(p.bg_dark).into();
        let light_pri: Hsla = rgb(p.text_primary).into();
        for row_idx in first_row..last_row {
            let pitch = MAX_PITCH.saturating_sub(row_idx as u8);
            let ry = oy + (row_idx as f32) * PIANO_ROW_H - scroll_y;
            let black = is_black_key(pitch);
            let is_c = pitch % 12 == 0;
            let is_pressed = audition_pitch == Some(pitch);
            let bg = if is_pressed {
                rgb(p.accent)
            } else if black {
                rgb(0x181A1F)
            } else {
                rgb(0x2F333C)
            };
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(ry)), size(px(w), px(PIANO_ROW_H))),
                bg,
            ));
            let sep = if is_c { rgb(0x4A505C) } else { rgb(0x22252C) };
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox), px(ry + PIANO_ROW_H - 1.0)),
                    size(px(w), px(1.0)),
                ),
                sep,
            ));
            if is_c {
                let label = note_name(pitch);
                let (hex, hsla) = if is_pressed {
                    (p.bg_dark, dark_pri)
                } else {
                    (p.text_primary, light_pri)
                };
                paint_text_cached(
                    window,
                    cx,
                    &label,
                    8.5,
                    hex,
                    hsla,
                    point(px(ox), px(ry + 1.5)),
                    PIANO_ROW_H - 2.0,
                    TextAlign::Right,
                    Some(px((w - 4.0).max(1.0))),
                );
            }
        }
        window.paint_quad(fill(
            Bounds::new(
                point(px(ox + w - 1.0), px(oy)),
                size(px(1.0), bounds.size.height),
            ),
            rgb(0x22252C),
        ));
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_piano_roll_canvas(
    bounds: Bounds<Pixels>,
    first_row: usize,
    last_row: usize,
    scroll_y: f32,
    px_per_beat: f32,
    scroll_x: f32,
    grid_lines: (f64, u32),
    region_x0: f32,
    region_x1: f32,
    clip_color: TrackColor,
    primary_notes: &[PianoPaintNote],
    selected_notes: &[(f32, f32, f32)],
    hovered_note_rect: Option<(f32, f32, f32)>,
    marquee_rect: Option<(f32, f32, f32, f32)>,
    playhead_x: Option<f32>,
    clip_time_sel: Option<(f64, f64, bool)>,
    window: &mut Window,
    cx: &mut App,
) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        // 1. Virtualized visible pitch row bands
        for row_idx in first_row..last_row {
            let pitch = MAX_PITCH.saturating_sub(row_idx as u8);
            let ry = oy + (row_idx as f32) * PIANO_ROW_H - scroll_y;
            let row_bg = if is_black_key(pitch) {
                rgb(0x202328)
            } else {
                rgb(PALETTE.bg_lane)
            };
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(ry)), size(px(w), px(PIANO_ROW_H))),
                row_bg,
            ));
            let sep_color = if pitch % 12 == 0 {
                rgb(0x363B46)
            } else {
                rgb(0x262A32)
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox), px(ry + PIANO_ROW_H - 1.0)),
                    size(px(w), px(1.0)),
                ),
                sep_color,
            ));
        }

        // 2. Zebra bar columns + grid lines
        let (step_beats, bpb) = grid_lines;
        paint_timeline_grid(
            window, bounds, None, px_per_beat, bpb, scroll_x, step_beats, &PALETTE,
        );

        // 3. Dim outside the active Clip Region (matches Audio Clip Detail)
        let active_left = region_x0.clamp(0.0, w);
        let active_right = region_x1.clamp(active_left, w);
        let outside_dim = rgba(0x00000059);
        if active_left > 0.0 {
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(oy)), size(px(active_left), px(h))),
                outside_dim,
            ));
        }
        if active_right < w {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox + active_right), px(oy)),
                    size(px(w - active_right), px(h)),
                ),
                outside_dim,
            ));
        }

        // 4. MIDI notes (velocity-shaded inside Clip Region, dimmed outside, with probability dog-ear)
        let note_h = (PIANO_ROW_H - 2.0).max(2.0);
        let note_bg: Hsla = track_rgb(clip_color).into();
        let mut dim_note_bg = note_bg;
        dim_note_bg.a *= 0.38;
        let note_border: Hsla = rgb(0x141619).into();
        let mut dim_note_border = note_border;
        dim_note_border.a *= 0.55;
        let dog_ear_col: Hsla = rgb(0x141619).into();
        let text_hsla: Hsla = rgb(PALETTE.bg_dark).into();
        for note in primary_notes {
            let vel_norm = (note.velocity.clamp(1, 127) as f32) / 127.0;
            let mut fill_col = if note.in_region { note_bg } else { dim_note_bg };
            if note.in_region {
                // Subtle Ableton-style velocity opacity shading (soft notes look visibly gentler)
                fill_col.a *= 0.42 + 0.58 * vel_norm;
            }
            let mut q = fill(
                Bounds::new(
                    point(px(ox + note.x), px(oy + note.y)),
                    size(px(note.w), px(note_h)),
                ),
                fill_col,
            );
            q.corner_radii = Corners::all(px(2.0));
            q.border_widths = Edges::all(px(1.0));
            q.border_color = if note.in_region {
                note_border
            } else {
                dim_note_border
            };
            window.paint_quad(q);
            // Upper-left dog-ear triangle when probability < 100% (Ableton Live 12 §11.5.13)
            if note.probability < 0.999 && note_h >= 6.0 && note.w >= 6.0 {
                let tri = 5.5_f32.min(note_h * 0.55).min(note.w * 0.45);
                let x0 = ox + note.x + 1.0;
                let y0 = oy + note.y + 1.0;
                let mut pb = PathBuilder::fill();
                pb.move_to(point(px(x0), px(y0)));
                pb.line_to(point(px(x0 + tri), px(y0)));
                pb.line_to(point(px(x0), px(y0 + tri)));
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, dog_ear_col);
                }
            }
            if note.in_region {
                if let Some(ref label) = note.label {
                    let left = (ox + note.x + 3.0).max(ox);
                    let right = (ox + note.x + note.w - 2.0).min(ox + w);
                    if right > left + 6.0 {
                        let label_x = if note.probability < 0.999 {
                            ox + note.x + 6.5
                        } else {
                            ox + note.x + 3.0
                        };
                        paint_text_cached(
                            window,
                            cx,
                            label,
                            8.5,
                            PALETTE.bg_dark,
                            text_hsla,
                            point(px(label_x), px(oy + note.y + 1.0)),
                            note_h,
                            TextAlign::Left,
                            None,
                        );
                    }
                }
            }
        }

        // 5. Selected note borders drawn cleanly on top in O(|selected|)
        let sel_border: Hsla = rgb(0xFFFFFF).into();
        for &(sx, sy, sw) in selected_notes {
            let mut q = fill(
                Bounds::new(
                    point(px(ox + sx), px(oy + sy)),
                    size(px(sw), px(note_h)),
                ),
                rgba(0x00000000),
            );
            q.corner_radii = Corners::all(px(2.0));
            q.border_widths = Edges::all(px(2.0));
            q.border_color = sel_border;
            window.paint_quad(q);
        }

        // 6. Cross-hover outline when hovering a Velocity/Probability marker
        if let Some((hx, hy, hw)) = hovered_note_rect {
            let mut q = fill(
                Bounds::new(
                    point(px(ox + hx), px(oy + hy)),
                    size(px(hw), px(note_h)),
                ),
                rgba(0xFFE08222),
            );
            q.corner_radii = Corners::all(px(2.0));
            q.border_widths = Edges::all(px(1.5));
            q.border_color = rgb(0xFFE082).into();
            window.paint_quad(q);
        }

        // 7. Active thin snapped highlight line / solid time selection
        paint_time_selection_overlay(ox, oy, w, h, px_per_beat, scroll_x, clip_time_sel, window);

        // 8. Active marquee selection rectangle
        if let Some((mx, my, mw, mh)) = marquee_rect {
            let mut mq = fill(
                Bounds::new(point(px(ox + mx), px(oy + my)), size(px(mw), px(mh))),
                rgba(0x7CB8FF33),
            );
            mq.border_widths = Edges::all(px(1.0));
            mq.border_color = rgb(0x7CB8FF).into();
            window.paint_quad(mq);
        }

        // 9. GPUI Playhead fallback (when LiveOverlay is inactive)
        if let Some(px_pos) = playhead_x {
            if px_pos >= 0.0 && px_pos <= w {
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + px_pos), px(oy)), size(px(1.5), px(h))),
                    rgb(PALETTE.accent),
                ));
            }
        }
    });
}

// ============================================================================
// Audio Clip Warp, Pitch & Gain Controls + Warp Marker Lane
// ============================================================================

/// Helper: compact vertically-draggable numeric pill (`Seg. BPM`, `Pitch`, `Gain`, mode params).
#[allow(clippy::too_many_arguments)]
fn render_clip_drag_param_pill<H: PluginHost + Send + Sync + 'static>(
    id: &'static str,
    label: &'static str,
    value_text: String,
    track_id: TrackId,
    clip_id: ClipId,
    kind: ClipParamDragKind,
    enabled: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    div()
        .id(id)
        .flex_none()
        .h(px(18.0))
        .px(px(6.0))
        .rounded(px(3.0))
        .bg(rgb(p.bg_dark))
        .border_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .when(enabled, |el| {
            el.cursor_ns_resize()
                .hover(|s| s.border_color(rgb(p.accent)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::ClipDetail;
                        if ev.click_count >= 2 {
                            this.reset_clip_param(track_id, clip_id, kind, cx);
                        } else {
                            this.start_drag_clip_param(track_id, clip_id, kind, ev.position.y, cx);
                        }
                    }),
                )
        })
        .when(!enabled, |el| el.opacity(0.45))
        .child(
            div()
                .text_size(px(9.0))
                .text_color(rgb(p.text_muted))
                .child(label),
        )
        .child(
            div()
                .text_size(px(9.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text_primary))
                .child(value_text),
        )
}

/// Secondary 26 px Audio Clip controls bar:
/// `Warp` toggle · `Seg. BPM` (`÷2` / `×2`) · `Warp Mode` + mode params · `Pitch` · `Gain` · Render status.
fn render_audio_warp_controls_bar<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip_id: ClipId,
    audio: &AudioClip,
    selected_warp_marker: Option<usize>,
    is_rendering: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let warp_on = audio.warp.enabled;
    let mode = audio.warp.mode;
    let repitch_locks_pitch = warp_on && mode.is_repitch();
    let mode_btn_bounds: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
    let mode_btn_bounds_click = Rc::clone(&mode_btn_bounds);

    let left_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        // 1. Warp On/Off toggle
        .child(
            div()
                .id("clip-warp-toggle")
                .flex_none()
                .h(px(18.0))
                .px(px(7.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .bg(if warp_on {
                    rgb(0xE8A85A)
                } else {
                    rgb(p.bg_dark)
                })
                .border_1()
                .border_color(if warp_on {
                    rgb(0xF2C94C)
                } else {
                    rgb(p.border)
                })
                .flex()
                .items_center()
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if warp_on {
                    rgb(0x111317)
                } else {
                    rgb(p.text_muted)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::ClipDetail;
                        this.toggle_audio_clip_warp(track_id, clip_id, cx);
                    }),
                )
                .child("Warp"),
        )
        // 2. Seg. BPM + ÷2 / ×2
        .child(render_clip_drag_param_pill(
            "clip-seg-bpm",
            "Seg. BPM",
            format!("{:.1}", audio.warp.segment_bpm_for_marker(selected_warp_marker)),
            track_id,
            clip_id,
            ClipParamDragKind::SegBpm,
            warp_on,
            cx,
        ))
        .child(
            div()
                .id("clip-seg-bpm-half")
                .flex_none()
                .h(px(18.0))
                .px(px(5.0))
                .rounded(px(3.0))
                .bg(rgb(p.bg_dark))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .items_center()
                .text_size(px(9.0))
                .text_color(rgb(p.text_primary))
                .when(warp_on, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.border_color(rgb(p.accent)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                this.scale_audio_clip_seg_bpm(track_id, clip_id, 0.5, cx);
                            }),
                        )
                })
                .when(!warp_on, |el| el.opacity(0.45))
                .child("÷2"),
        )
        .child(
            div()
                .id("clip-seg-bpm-double")
                .flex_none()
                .h(px(18.0))
                .px(px(5.0))
                .rounded(px(3.0))
                .bg(rgb(p.bg_dark))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .items_center()
                .text_size(px(9.0))
                .text_color(rgb(p.text_primary))
                .when(warp_on, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.border_color(rgb(p.accent)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                this.scale_audio_clip_seg_bpm(track_id, clip_id, 2.0, cx);
                            }),
                        )
                })
                .when(!warp_on, |el| el.opacity(0.45))
                .child("×2"),
        )
        // 3. Warp Mode dropdown button
        .child(
            div()
                .id("clip-warp-mode-btn")
                .relative()
                .flex_none()
                .h(px(18.0))
                .px(px(7.0))
                .rounded(px(3.0))
                .bg(rgb(p.bg_dark))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .when(warp_on, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.border_color(rgb(p.accent)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                let b = mode_btn_bounds_click.get();
                                let anchor = point(b.origin.x, b.origin.y + b.size.height + px(2.0));
                                this.toggle_warp_mode_menu(track_id, clip_id, anchor, cx);
                            }),
                        )
                })
                .when(!warp_on, |el| el.opacity(0.45))
                .child(
                    canvas(
                        move |bounds, _w, _cx| {
                            mode_btn_bounds.set(bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text_primary))
                        .child(mode.label()),
                )
                .child(
                    div()
                        .text_size(px(8.5))
                        .text_color(rgb(p.text_muted))
                        .child("▾"),
                ),
        )
        // 4. Mode-specific inline parameters
        .child(match mode {
            WarpMode::Beats {
                preserve,
                loop_mode,
                envelope,
            } => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .id("clip-beats-preserve")
                        .flex_none()
                        .h(px(18.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .bg(rgb(p.bg_dark))
                        .border_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .text_size(px(9.0))
                        .text_color(rgb(p.text_primary))
                        .when(warp_on, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.border_color(rgb(p.accent)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.cycle_audio_clip_beats_preserve(track_id, clip_id, cx);
                                    }),
                                )
                        })
                        .when(!warp_on, |el| el.opacity(0.45))
                        .child(format!("Pres: {}", preserve.label())),
                )
                .child(
                    div()
                        .id("clip-beats-loop")
                        .flex_none()
                        .h(px(18.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .bg(rgb(p.bg_dark))
                        .border_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .text_size(px(9.0))
                        .text_color(rgb(p.text_primary))
                        .when(warp_on, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.border_color(rgb(p.accent)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.cycle_audio_clip_beats_loop_mode(
                                            track_id, clip_id, cx,
                                        );
                                    }),
                                )
                        })
                        .when(!warp_on, |el| el.opacity(0.45))
                        .child(loop_mode.label()),
                )
                .child(render_clip_drag_param_pill(
                    "clip-beats-env",
                    "Env",
                    format!("{}", (envelope * 100.0).round() as i32),
                    track_id,
                    clip_id,
                    ClipParamDragKind::BeatsEnvelope,
                    warp_on,
                    cx,
                ))
                .into_any_element(),
            WarpMode::Tones { grain_size_ms } => render_clip_drag_param_pill(
                "clip-tones-grain",
                "Grain",
                format!("{}ms", grain_size_ms.round() as i32),
                track_id,
                clip_id,
                ClipParamDragKind::TonesGrainMs,
                warp_on,
                cx,
            )
            .into_any_element(),
            WarpMode::Texture { grain_size, flux } => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(render_clip_drag_param_pill(
                    "clip-texture-grain",
                    "Grain",
                    format!("{}", grain_size.round() as i32),
                    track_id,
                    clip_id,
                    ClipParamDragKind::TextureGrain,
                    warp_on,
                    cx,
                ))
                .child(render_clip_drag_param_pill(
                    "clip-texture-flux",
                    "Flux",
                    format!("{}", (flux * 100.0).round() as i32),
                    track_id,
                    clip_id,
                    ClipParamDragKind::TextureFlux,
                    warp_on,
                    cx,
                ))
                .into_any_element(),
            WarpMode::RePitch => div()
                .text_size(px(9.0))
                .text_color(rgb(p.text_muted))
                .when(!warp_on, |el| el.opacity(0.45))
                .child("Pitch linked")
                .into_any_element(),
            WarpMode::Complex => div().into_any_element(),
            WarpMode::ComplexPro { formants, envelope } => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(render_clip_drag_param_pill(
                    "clip-cpro-formants",
                    "Formants",
                    format!("{}%", (formants * 100.0).round() as i32),
                    track_id,
                    clip_id,
                    ClipParamDragKind::ComplexProFormants,
                    warp_on,
                    cx,
                ))
                .child(render_clip_drag_param_pill(
                    "clip-cpro-env",
                    "Env",
                    format!("{}", envelope.round() as i32),
                    track_id,
                    clip_id,
                    ClipParamDragKind::ComplexProEnvelope,
                    warp_on,
                    cx,
                ))
                .into_any_element(),
        })
        // Separator
        .child(div().w(px(1.0)).h(px(14.0)).bg(rgb(p.border)))
        // 5. Clip Pitch (Transpose)
        .child(render_clip_drag_param_pill(
            "clip-pitch-transpose",
            "Pitch",
            format_transpose_semitones(audio.effective_transpose_semitones()),
            track_id,
            clip_id,
            ClipParamDragKind::Transpose,
            !repitch_locks_pitch,
            cx,
        ))
        // 6. Clip Gain (RT zero-cost)
        .child(render_clip_drag_param_pill(
            "clip-gain-db",
            "Gain",
            format_clip_gain_db(audio.effective_gain()),
            track_id,
            clip_id,
            ClipParamDragKind::GainDb,
            true,
            cx,
        ));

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
        .gap(px(8.0))
        .child(left_group)
        .when(is_rendering, |el| {
            el.child(
                div()
                    .flex_none()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .bg(rgba(0xE8A85A26))
                    .border_1()
                    .border_color(rgb(0xE8A85A))
                    .text_size(px(9.0))
                    .text_color(rgb(0xF2C94C))
                    .child("Rendering…"),
            )
        })
}

/// Visual handle left X for a Warp Marker at `mx` (keeps the `1.1.1` handle unclipped at `x = 0`).
#[inline]
fn warp_marker_handle_left(mx: f32, handle_w: f32) -> f32 {
    if mx >= -1.0 && mx < handle_w * 0.5 {
        0.0
    } else {
        mx - handle_w * 0.5
    }
}

/// Mathematical hit-test for Warp Markers in the Warp Marker lane (`±8 px` horizontal radius).
fn hit_test_warp_marker(
    markers: &[WarpMarker],
    local_x: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<usize> {
    const HIT_RADIUS_PX: f32 = 8.0;
    const HANDLE_W: f32 = 10.0;
    let mut best: Option<(usize, f32)> = None;
    for (idx, m) in markers.iter().enumerate() {
        let mx = (m.beat as f32) * px_per_beat - scroll_x;
        let handle_center = warp_marker_handle_left(mx, HANDLE_W) + HANDLE_W * 0.5;
        let dist = (local_x - mx).abs().min((local_x - handle_center).abs());
        if dist <= HIT_RADIUS_PX && best.is_none_or(|(_, d)| dist < d) {
            best = Some((idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Single-canvas interactive Warp Marker lane mounted above the waveform when `warp.enabled == true`.
#[allow(clippy::too_many_arguments)]
fn render_audio_warp_marker_lane<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip_id: ClipId,
    markers: Vec<WarpMarker>,
    px_per_beat: f32,
    grid_lines: (f64, u32),
    scroll_x: f32,
    selected_marker: Option<usize>,
    hovered_marker: Option<usize>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let lane_bounds: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
    let lane_bounds_down = Rc::clone(&lane_bounds);
    let lane_bounds_right = Rc::clone(&lane_bounds);
    let lane_bounds_move = Rc::clone(&lane_bounds);
    let markers_down = markers.clone();
    let markers_right = markers.clone();
    let markers_move = markers.clone();

    div()
        .id("clip-detail-warp-lane")
        .flex_none()
        .h(px(WARP_LANE_H))
        .w_full()
        .bg(rgb(0x181B21))
        .border_b_1()
        .border_color(rgb(0x2A2F39))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.active_panel = ActivePanel::ClipDetail;
                this.update_snap_bypass(&ev.modifiers);
                if is_pan_mod(&ev.modifiers) {
                    this.start_pan(ActivePanel::ClipDetail, ev.position, false, cx);
                    return;
                }
                let b = lane_bounds_down.get();
                let local_x = f32::from(ev.position.x - b.origin.x);
                if let Some(idx) = hit_test_warp_marker(
                    &markers_down,
                    local_x,
                    px_per_beat,
                    scroll_x,
                ) {
                    if ev.click_count >= 2 {
                        this.delete_audio_warp_marker(track_id, clip_id, idx, cx);
                    } else {
                        this.start_drag_warp_marker(
                            track_id,
                            clip_id,
                            idx,
                            ev.position.x,
                            ev.modifiers.shift,
                            cx,
                        );
                    }
                } else if ev.click_count >= 2 {
                    let abs_x = local_x + scroll_x;
                    let raw_beat = (abs_x as f64) / (px_per_beat.max(1.0) as f64);
                    let snap = this.detail_snap_beats();
                    let beat = if snap > 0.0 {
                        snap_to_grid(raw_beat, snap)
                    } else {
                        raw_beat
                    };
                    this.insert_audio_warp_marker(track_id, clip_id, beat, raw_beat, cx);
                } else {
                    this.selected_warp_marker = None;
                    this.notify_clip_detail(cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                let b = lane_bounds_right.get();
                let local_x = f32::from(ev.position.x - b.origin.x);
                if let Some(idx) = hit_test_warp_marker(
                    &markers_right,
                    local_x,
                    px_per_beat,
                    scroll_x,
                ) {
                    this.delete_audio_warp_marker(track_id, clip_id, idx, cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
            let b = lane_bounds_move.get();
            let local_x = f32::from(ev.position.x - b.origin.x);
            let next_hover = hit_test_warp_marker(
                &markers_move,
                local_x,
                px_per_beat,
                scroll_x,
            )
            .map(|idx| (track_id, clip_id, idx));
            if this.hovered_warp_marker != next_hover {
                this.hovered_warp_marker = next_hover;
                this.notify_clip_detail(cx);
            }
        }))
        .child(
            canvas(
                move |bounds, _w, _cx| {
                    lane_bounds.set(bounds);
                    bounds
                },
                move |bounds, _, window, cx| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width).max(1.0);
                    let h = f32::from(bounds.size.height).max(1.0);

                    // Subtle grid ticks aligned with the waveform below so snap targets are visible.
                    let (grid_step, bpb) = grid_lines;
                    if grid_step > 1e-6 && px_per_beat > 0.5 {
                        let first_idx = ((scroll_x as f64 / px_per_beat as f64) / grid_step)
                            .floor()
                            .max(0.0) as u64;
                        let last_idx = ((((scroll_x + w) as f64) / px_per_beat as f64) / grid_step)
                            .ceil()
                            .max(0.0) as u64;
                        let bar_beats = (bpb.max(1)) as f64;
                        for idx in first_idx..=last_idx.min(first_idx + 512) {
                            let beat = (idx as f64) * grid_step;
                            let gx = (beat as f32) * px_per_beat - scroll_x;
                            if gx < 0.0 || gx > w {
                                continue;
                            }
                            let is_bar = (beat % bar_beats).abs() < 1e-5
                                || (bar_beats - (beat % bar_beats)).abs() < 1e-5;
                            let is_beat = (beat - beat.round()).abs() < 1e-5;
                            let tick_h = if is_bar {
                                h
                            } else if is_beat {
                                6.0
                            } else {
                                3.0
                            };
                            let tick_col = if is_bar {
                                rgba(0xFFFFFF1C)
                            } else if is_beat {
                                rgba(0xFFFFFF14)
                            } else {
                                rgba(0xFFFFFF0D)
                            };
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox + gx), px(oy + h - tick_h)),
                                    size(px(1.0), px(tick_h)),
                                ),
                                tick_col,
                            ));
                        }
                    }

                    if markers.len() <= 2 {
                        let hint = SharedString::from(
                            "Double-click to add Warp Marker · Drag to stretch · Shift+Drag to slide",
                        );
                        paint_text_cached(
                            window,
                            cx,
                            &hint,
                            9.0,
                            0x636B7A,
                            rgb(0x636B7A).into(),
                            point(px(ox + 16.0), px(oy + 3.0)),
                            11.0,
                            TextAlign::Left,
                            None,
                        );
                    }

                    const HANDLE_W: f32 = 10.0;
                    const HANDLE_H: f32 = 10.0;
                    for (idx, m) in markers.iter().enumerate() {
                        let mx = (m.beat as f32) * px_per_beat - scroll_x;
                        if mx < -12.0 || mx > w + 12.0 {
                            continue;
                        }
                        let is_sel = selected_marker == Some(idx);
                        let is_hov = hovered_marker == Some(idx);
                        let fill_col = if is_sel {
                            rgb(0xFFD54F)
                        } else if is_hov {
                            rgb(0xFFE082)
                        } else {
                            rgb(0xE8A85A)
                        };
                        let handle_left = warp_marker_handle_left(mx, HANDLE_W);
                        // Top rectangular handle + downward pointer tip (Ableton-style warp marker flag).
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + handle_left), px(oy + 2.0)),
                                size(px(HANDLE_W), px(HANDLE_H)),
                            ),
                            fill_col,
                        ));
                        // Downward stem to bottom of lane aligned strictly at `mx`
                        let stem_left = if mx >= -1.0 && mx < 1.0 { 0.0 } else { mx - 1.0 };
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + stem_left), px(oy + 2.0 + HANDLE_H)),
                                size(px(2.0), px((h - 2.0 - HANDLE_H).max(2.0))),
                            ),
                            fill_col,
                        ));
                        if is_sel {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox + handle_left), px(oy + 1.0)),
                                    size(px(HANDLE_W), px(1.5)),
                                ),
                                rgb(0xFFFFFF),
                            ));
                        }
                    }
                },
            )
            .size_full(),
        )
}

/// Root-anchored floating dropdown overlay for selecting any of the 6 Ableton Warp Modes.
pub fn render_warp_mode_dropdown_overlay<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    menu: WarpModeMenuState,
    viewport: Size<Pixels>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let current_kind = app
        .project
        .clip(menu.track_id, menu.clip_id)
        .and_then(|c| match &c.kind {
            ClipKind::Audio(a) => Some(a.warp.mode.kind_index()),
            _ => None,
        });

    let menu_w = 136.0f32;
    let menu_h = (WarpMode::KIND_LABELS.len() as f32) * 24.0 + 8.0;
    let vw = f32::from(viewport.width).max(320.0);
    let vh = f32::from(viewport.height).max(240.0);
    let left = f32::from(menu.anchor.x).clamp(6.0, (vw - menu_w - 6.0).max(6.0));
    let raw_top = f32::from(menu.anchor.y);
    let top = if raw_top + menu_h > vh - 6.0 {
        (raw_top - menu_h - 24.0).max(6.0)
    } else {
        raw_top.max(6.0)
    };

    div()
        .id("warp-mode-dropdown-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _ev: &MouseDownEvent, _w, cx| {
                this.open_warp_mode_menu = None;
                cx.notify();
            }),
        )
        .child(
            div()
                .id("warp-mode-dropdown-card")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(menu_w))
                .py(px(4.0))
                .rounded(px(5.0))
                .bg(rgb(p.bg_panel))
                .border_1()
                .border_color(rgb(p.border))
                .shadow_md()
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(WarpMode::KIND_LABELS.iter().enumerate().map(|(idx, &label)| {
                    let is_active = current_kind == Some(idx);
                    div()
                        .id(("warp-mode-opt", idx))
                        .h(px(24.0))
                        .px(px(10.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .bg(if is_active {
                            rgba(0xE8A85A2A)
                        } else {
                            rgba(0x00000000)
                        })
                        .hover(|s| s.bg(rgb(p.bg_elevated)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                this.set_audio_clip_warp_mode(
                                    menu.track_id,
                                    menu.clip_id,
                                    WarpMode::default_for_kind(idx),
                                    cx,
                                );
                            }),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_active {
                                    rgb(0xF2C94C)
                                } else {
                                    rgb(p.text_primary)
                                })
                                .child(label),
                        )
                        .when(is_active, |el| {
                            el.child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(rgb(0xF2C94C))
                                    .child("✓"),
                            )
                        })
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PITCH, PIANO_ROW_H, PianoNoteHoverZone, hit_test_piano_roll_note,
        piano_roll_grid_cursor,
    };
    use daw_core::{MidiClip, MidiNote};
    use gpui_kit::CursorStyle;

    fn row_center_y(pitch: u8) -> f32 {
        ((MAX_PITCH - pitch) as f32) * PIANO_ROW_H + PIANO_ROW_H * 0.5
    }

    #[test]
    fn hit_test_piano_roll_note_detects_left_body_and_right_edges() {
        let midi = MidiClip::new(vec![MidiNote {
            pitch: 60,
            start_beat: 1.0,
            duration_beats: 1.0,
            velocity: 100,
            probability: 1.0,
        }]);
        let px_per_beat = 64.0;
        let y = row_center_y(60);

        // Note spans x in [64.0, 128.0], edge_w = 6.0.
        assert_eq!(hit_test_piano_roll_note(&midi, 63.0, y, px_per_beat, 0.0), None);
        assert_eq!(
            hit_test_piano_roll_note(&midi, 65.0, y, px_per_beat, 0.0).map(|h| h.zone),
            Some(PianoNoteHoverZone::ResizeLeft)
        );
        assert_eq!(
            hit_test_piano_roll_note(&midi, 96.0, y, px_per_beat, 0.0).map(|h| h.zone),
            Some(PianoNoteHoverZone::Body)
        );
        assert_eq!(
            hit_test_piano_roll_note(&midi, 126.0, y, px_per_beat, 0.0).map(|h| h.zone),
            Some(PianoNoteHoverZone::ResizeRight)
        );
        assert_eq!(hit_test_piano_roll_note(&midi, 129.0, y, px_per_beat, 0.0), None);
    }

    #[test]
    fn hit_test_narrow_note_preserves_left_body_and_right_zones() {
        // Duration 0.0625 * 64 = 4px, clamped to visual min width 10px -> edge_w = 3px.
        let midi = MidiClip::new(vec![MidiNote {
            pitch: 64,
            start_beat: 1.0,
            duration_beats: 0.0625,
            velocity: 100,
            probability: 1.0,
        }]);
        let px_per_beat = 64.0;
        let y = row_center_y(64);

        assert_eq!(
            hit_test_piano_roll_note(&midi, 65.0, y, px_per_beat, 0.0).map(|h| h.zone),
            Some(PianoNoteHoverZone::ResizeLeft)
        );
        assert_eq!(
            hit_test_piano_roll_note(&midi, 69.0, y, px_per_beat, 0.0).map(|h| h.zone),
            Some(PianoNoteHoverZone::Body)
        );
        assert_eq!(
            hit_test_piano_roll_note(&midi, 73.0, y, px_per_beat, 0.0).map(|h| h.zone),
            Some(PianoNoteHoverZone::ResizeRight)
        );
    }

    #[test]
    fn hit_test_touching_adjacent_notes_resolves_right_and_left_edges() {
        let midi = MidiClip::new(vec![
            MidiNote {
                pitch: 60,
                start_beat: 0.0,
                duration_beats: 1.0,
                velocity: 100,
                probability: 1.0,
            },
            MidiNote {
                pitch: 60,
                start_beat: 1.0,
                duration_beats: 1.0,
                velocity: 100,
                probability: 1.0,
            },
        ]);
        let px_per_beat = 64.0;
        let y = row_center_y(60);

        let left_hit = hit_test_piano_roll_note(&midi, 62.0, y, px_per_beat, 0.0).unwrap();
        assert_eq!(left_hit.idx, 0);
        assert_eq!(left_hit.zone, PianoNoteHoverZone::ResizeRight);

        let right_hit = hit_test_piano_roll_note(&midi, 66.0, y, px_per_beat, 0.0).unwrap();
        assert_eq!(right_hit.idx, 1);
        assert_eq!(right_hit.zone, PianoNoteHoverZone::ResizeLeft);
    }

    #[test]
    fn piano_roll_grid_cursor_shows_resize_cursor_with_and_without_draw_mode() {
        for draw_mode in [false, true] {
            assert_eq!(
                piano_roll_grid_cursor(
                    false,
                    false,
                    false,
                    false,
                    Some(PianoNoteHoverZone::ResizeLeft),
                    draw_mode,
                ),
                Some(CursorStyle::ResizeLeftRight)
            );
            assert_eq!(
                piano_roll_grid_cursor(
                    false,
                    false,
                    false,
                    false,
                    Some(PianoNoteHoverZone::ResizeRight),
                    draw_mode,
                ),
                Some(CursorStyle::ResizeLeftRight)
            );
            assert_eq!(
                piano_roll_grid_cursor(
                    false,
                    false,
                    false,
                    false,
                    Some(PianoNoteHoverZone::Body),
                    draw_mode,
                ),
                Some(CursorStyle::OpenHand)
            );
            assert_eq!(
                piano_roll_grid_cursor(false, true, false, false, None, draw_mode),
                Some(CursorStyle::ResizeLeftRight)
            );
            assert_eq!(
                piano_roll_grid_cursor(false, false, true, false, None, draw_mode),
                Some(CursorStyle::ClosedHand)
            );
        }

        // Empty space depends on draw mode.
        assert_eq!(
            piano_roll_grid_cursor(false, false, false, false, None, false),
            None
        );
        assert_eq!(
            piano_roll_grid_cursor(false, false, false, false, None, true),
            Some(CursorStyle::Crosshair)
        );
    }

    #[test]
    fn hit_test_midi_lane_marker_disambiguates_stacked_chord_notes_by_y() {
        use super::{MidiLaneKind, hit_test_midi_lane_marker, midi_lane_y_for_norm};
        use std::collections::BTreeSet;

        let midi = MidiClip::new(vec![
            MidiNote {
                pitch: 60,
                start_beat: 1.0,
                duration_beats: 0.5,
                velocity: 40,
                probability: 0.25,
            },
            MidiNote {
                pitch: 64,
                start_beat: 1.0,
                duration_beats: 0.5,
                velocity: 115,
                probability: 0.90,
            },
        ]);
        let lane_h = 76.0;
        let px_per_beat = 64.0;
        let x = 64.0; // beat 1.0
        let empty = BTreeSet::new();

        let y_low_vel = midi_lane_y_for_norm(40.0 / 127.0, lane_h);
        let y_high_vel = midi_lane_y_for_norm(115.0 / 127.0, lane_h);
        assert_eq!(
            hit_test_midi_lane_marker(
                &midi,
                MidiLaneKind::Velocity,
                x,
                y_low_vel,
                lane_h,
                px_per_beat,
                0.0,
                &empty
            ),
            Some(0)
        );
        assert_eq!(
            hit_test_midi_lane_marker(
                &midi,
                MidiLaneKind::Velocity,
                x,
                y_high_vel,
                lane_h,
                px_per_beat,
                0.0,
                &empty
            ),
            Some(1)
        );

        let y_low_prob = midi_lane_y_for_norm(0.25, lane_h);
        let y_high_prob = midi_lane_y_for_norm(0.90, lane_h);
        assert_eq!(
            hit_test_midi_lane_marker(
                &midi,
                MidiLaneKind::Probability,
                x,
                y_low_prob,
                lane_h,
                px_per_beat,
                0.0,
                &empty
            ),
            Some(0)
        );
        assert_eq!(
            hit_test_midi_lane_marker(
                &midi,
                MidiLaneKind::Probability,
                x,
                y_high_prob,
                lane_h,
                px_per_beat,
                0.0,
                &empty
            ),
            Some(1)
        );
        // Far horizontally -> miss
        assert_eq!(
            hit_test_midi_lane_marker(
                &midi,
                MidiLaneKind::Velocity,
                x + 30.0,
                y_low_vel,
                lane_h,
                px_per_beat,
                0.0,
                &empty
            ),
            None
        );
    }
}
