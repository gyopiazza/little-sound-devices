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
    format_mm_ss_mmm,
};
use daw_host::{OverlayLayout, OverlayRect};
use daw_ui::{
    GridSelect, GridSettings, TogglePill, is_pan_mod, paint_region_marker_triangle,
    paint_scrub_area_canvas, paint_scrub_selection_markers, paint_text_cached,
    paint_time_selection_overlay, paint_timeline_grid, paint_waveform_segment, snap_to_grid_floor,
    track_rgb,
};
use gpui_kit::{prelude::FluentBuilder, *};

use crate::app::{ActivePanel, DawApp, DragState, MidiNoteResizeEdge};
use crate::ui::widgets::PALETTE;

pub const PIANO_KEY_W: f32 = 44.0;
pub const PIANO_ROW_H: f32 = 14.0;
pub const MIN_PITCH: u8 = 24; // C1
pub const MAX_PITCH: u8 = 96; // C7
const RULER_H: f32 = 20.0;
const MARKER_LANE_H: f32 = 16.0;
const SCRUB_AREA_H: f32 = 16.0;
const MAX_GHOST_LOOP_ITERS: usize = 128;

#[inline]
fn is_black_key(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

fn note_name(pitch: u8) -> SharedString {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let octave = (pitch as i32 / 12) - 1;
    let name = NAMES[(pitch % 12) as usize];
    format!("{name}{octave}").into()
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
        Some(DragState::DragAudioRegionStart { .. } | DragState::DragAudioRegionEnd { .. })
    );
    let is_sliding_region = matches!(app.drag_state, Some(DragState::DragAudioRegionSlide { .. }));
    let is_resizing_note = matches!(app.drag_state, Some(DragState::ResizeMidiNote { .. }));
    let is_moving_note = matches!(app.drag_state, Some(DragState::MoveMidiNote { .. }));
    let is_drawing_note = matches!(app.drag_state, Some(DragState::DrawMidiNote { .. }));
    let hovered_piano_zone = app
        .hovered_piano_note
        .filter(|&(tid, cid, _)| tid == track_id && cid == clip.id)
        .map(|(_, _, zone)| zone);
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
        clip, is_midi, draw_mode, &loop_info, grid, grid_step, bpb, cx,
    );

    let insert_marker_beat = app.effective_insert_marker_beat();
    let body = match &clip.kind {
        ClipKind::Audio(audio) => {
            let buf_dur_beats = audio.buffer.duration_secs() * bpm / 60.0;
            let region_start_beat = (audio.offset_secs * bpm / 60.0).clamp(0.0, buf_dur_beats);
            let audio_playhead_beat = if overlay_active {
                None
            } else {
                rel_playhead_beat.map(|rel| {
                    let loop_b = clip.loop_length_beats.max(1e-4);
                    let in_loop = if clip.length_beats > loop_b + 1e-4 {
                        rel % loop_b
                    } else {
                        rel
                    };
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
                let loop_b = clip.loop_length_beats.max(1e-4);
                let mut ov = overlay_layout.borrow_mut();
                ov.detail_open = true;
                ov.detail_clip_start_beat = clip.start_beat;
                ov.detail_clip_length_beats = clip.length_beats;
                ov.detail_clip_loop_beats = loop_b;
                ov.detail_wrap_loop = clip.length_beats > loop_b + 1e-4;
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
                view_bounds_cell,
                Rc::clone(&overlay_layout),
                cx,
            )
            .into_any_element()
        }
        ClipKind::Midi(midi) => {
            {
                let mut ov = overlay_layout.borrow_mut();
                ov.detail_open = true;
                ov.detail_clip_start_beat = clip.start_beat;
                ov.detail_clip_length_beats = clip.length_beats;
                ov.detail_clip_loop_beats = clip.loop_length_beats.max(0.25);
                ov.detail_wrap_loop = false;
                ov.detail_px_per_beat = px_per_beat;
                ov.detail_scroll_x = scroll_x;
            }
            render_midi_piano_roll(
                track_id,
                clip,
                midi,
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
                if overlay_active { None } else { rel_playhead_beat },
                clip_time_sel,
                insert_marker_beat - clip.start_beat,
                marquee_rect,
                view_bounds_cell,
                app.detail_vscroll_bounds.clone(),
                app.detail_grid_bounds.clone(),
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
        .when(is_drawing_note, |el| el.cursor_crosshair())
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

fn render_detail_header<H: PluginHost + Send + Sync + 'static>(
    clip: &Clip,
    is_midi: bool,
    draw_mode: bool,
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
                .child(
                    div()
                        .flex_none()
                        .px(px(4.0))
                        .rounded(px(2.0))
                        .bg(rgb(p.bg_dark))
                        .text_size(px(9.0))
                        .text_color(rgb(p.text_muted))
                        .child(badge_text),
                )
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
    view_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    overlay_layout: Rc<RefCell<OverlayLayout>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let clip_id: ClipId = clip.id;
    let bpm = bpm.max(1.0);
    let secs_per_beat = 60.0 / bpm;
    let px_per_sec = (px_per_beat as f64) / secs_per_beat;
    let buf_dur_secs = audio.buffer.duration_secs();
    let buf_dur_beats = buf_dur_secs / secs_per_beat;
    let region_start_beat = (audio.offset_secs / secs_per_beat).clamp(0.0, buf_dur_beats);
    let region_end_beat = (region_start_beat + clip.loop_length_beats.max(0.01))
        .clamp(region_start_beat, buf_dur_beats);
    // Origin beat so `clip_origin_beat + buf_beat == clip.start_beat + (buf_beat - region_start_beat)`.
    let clip_origin_beat = clip.start_beat - region_start_beat;

    let region_x0 = (region_start_beat as f32) * px_per_beat - scroll_x;
    let region_x1 = (region_end_beat as f32) * px_per_beat - scroll_x;
    let buf_end_x = (buf_dur_beats as f32) * px_per_beat - scroll_x;
    let clip_color = clip.color;
    let playhead_x = buf_playhead_beat.map(|b| (b as f32) * px_per_beat - scroll_x);
    let buffer = std::sync::Arc::clone(&audio.buffer);

    let ruler_ticks: Vec<(f32, bool, SharedString)> =
        build_audio_ruler_ticks(px_per_beat, px_per_sec, scroll_x, view_w)
            .into_iter()
            .map(|(x, is_major, label)| (x, is_major, label.into()))
            .collect();
    let brace_left = region_x0.max(0.0);
    let brace_right = region_x1.min(view_w + 40.0);
    let brace_w = (brace_right - brace_left).max(0.0);
    let detail_bounds_layout = overlay_layout;

    div()
        .id("clip-detail-audio-view")
        .relative()
        .flex_1()
        .w_full()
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
        // Top beat/time ruler (single-canvas; click & drag to scrub playhead within clip)
        .child(
            div()
                .id("clip-detail-audio-ruler")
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
                            this.start_pan(ActivePanel::ClipDetail, ev.position, false, cx);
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
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                let major_line = rgb(p.border_strong);
                                let minor_line = rgb(0x2B2E35);
                                let pri_hsla: Hsla = rgb(p.text_primary).into();
                                let mut_hsla: Hsla = rgb(p.text_muted).into();
                                for (x, is_major, label) in &ruler_ticks {
                                    if *x > bw + 90.0 {
                                        break;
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
                ),
        )
        // Clip Region marker lane (start/end region markers + draggable slide brace)
        .child(
            div()
                .id("audio-region-marker-lane")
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
                            .id(("audio-region-slide", clip_id.0))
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
                                        this.start_pan(
                                            ActivePanel::ClipDetail,
                                            ev.position,
                                            false,
                                            cx,
                                        );
                                        return;
                                    }
                                    this.start_drag_audio_region(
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
                .when(region_x0 >= -18.0 && region_x0 <= view_w + 18.0, |el| {
                    el.child(
                        div()
                            .id(("audio-region-start-marker", clip_id.0))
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
                                    this.start_drag_audio_region(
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
                .when(region_x1 >= -18.0 && region_x1 <= view_w + 18.0, |el| {
                    el.child(
                        div()
                            .id(("audio-region-end-marker", clip_id.0))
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
                                    this.start_drag_audio_region(
                                        track_id,
                                        clip_id,
                                        1,
                                        ev.position.x,
                                        cx,
                                    );
                                }),
                            ),
                    )
                }),
        )
        // Scrub Area below Clip Region (shared with Arrangement; shows start/end or Insert Marker ▼)
        .child(
            div()
                .id("clip-detail-audio-scrub-area")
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
                            this.start_pan(ActivePanel::ClipDetail, ev.position, false, cx);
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
                                Some((audio_insert_marker_beat as f32) * px_per_beat - scroll_x);
                            paint_scrub_area_canvas(
                                bounds,
                                grid_lines.1,
                                px_per_beat,
                                scroll_x,
                                range_x,
                                point_x,
                                window,
                            );
                        },
                    )
                    .size_full(),
                ),
        )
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
                                bounds,
                                &buffer,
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
}

/// Build adaptive visible ruler ticks for the Audio Clip Detail panel:
/// - Normal zoom: bars & beats (`1.1`, `1.2`, `2.1`)
/// - Medium-high zoom: 16th-note subdivisions (`1.1.2`, `1.1.3`)
/// - Deep zoom (`px_per_beat >= 600`): millisecond timestamps (`0:02.900`)
fn build_audio_ruler_ticks(
    px_per_beat: f32,
    px_per_sec: f64,
    scroll_x: f32,
    view_w: f32,
) -> Vec<(f32, bool, String)> {
    let mut ticks = Vec::new();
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
            let bar = whole_beat / 4 + 1;
            let beat_in_bar = whole_beat % 4 + 1;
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
        let bar = b / 4 + 1;
        let beat_in_bar = b % 4 + 1;
        ticks.push((x, beat_in_bar == 1, format!("{bar}.{beat_in_bar}")));
        b += beat_step;
    }
    ticks
}

#[allow(clippy::too_many_arguments)]
fn paint_audio_waveform_detail(
    bounds: Bounds<Pixels>,
    buffer: &AudioBuffer,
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
    let vis_buf_end = buf_end_x.clamp(0.0, w);
    if vis_buf_end > 0.0 && px_per_sec > 1e-6 {
        let scroll_secs = (scroll_x as f64) / px_per_sec;
        let grey_color: Hsla = rgba(0x7A829058).into();
        let active_color: Hsla = track_rgb(clip_color).into();

        // Left cropped-out (greyed-out) segment
        let left_end = region_x0.clamp(0.0, vis_buf_end);
        if left_end > 0.0 {
            paint_waveform_segment(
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

    // 6. Region Start & End vertical boundary lines
    let boundary_color = rgba(0xE8ECF2AA);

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

    // 7. Active thin snapped highlight line / time selection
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

struct PianoPaintNote {
    x: f32,
    y: f32,
    w: f32,
    label: Option<SharedString>,
}

#[allow(clippy::too_many_arguments)]
fn render_midi_piano_roll<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip: &Clip,
    midi: &MidiClip,
    px_per_beat: f32,
    scroll_x: f32,
    scroll_y: f32,
    view_w: f32,
    grid_lines: (f64, u32),
    grid_cursor: Option<CursorStyle>,
    audition_pitch: Option<u8>,
    selected_note_indices: &BTreeSet<usize>,
    rel_playhead_beat: Option<f64>,
    clip_time_sel: Option<(f64, f64, bool)>,
    rel_insert_marker_beat: f64,
    marquee_rect: Option<(f32, f32, f32, f32)>,
    view_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    vscroll_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    grid_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    overlay_layout: Rc<RefCell<OverlayLayout>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let clip_id = clip.id;
    let clip_start_beat = clip.start_beat;
    let clip_color = clip.color;
    let beats_per_bar = grid_lines.1.max(1);
    let length_beats = clip.length_beats.max(0.25);
    let loop_beats = clip.loop_length_beats.max(0.25);
    let total_rows = (MAX_PITCH - MIN_PITCH) as usize + 1;
    let total_h = (total_rows as f32) * PIANO_ROW_H;
    let loop_w = ((loop_beats as f32) * px_per_beat).max(16.0);
    let playhead_x = rel_playhead_beat.map(|b| (b as f32) * px_per_beat - scroll_x);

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

    // O(log N) horizontally + vertically culled primary notes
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
        let label = if w >= 26.0 {
            Some(note_name(note.pitch))
        } else {
            None
        };
        primary_notes.push(PianoPaintNote { x, y, w, label });
    }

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

    // O(log N) dimmed ghost copies for looped repetitions (tile_idx >= 1)
    let repeat_count = ((length_beats / loop_beats).ceil() as usize).clamp(1, 100_000);
    let first_ghost = ((vis_start_beat / loop_beats).floor().max(1.0)) as usize;
    let last_ghost = repeat_count.min(first_ghost + MAX_GHOST_LOOP_ITERS);
    let mut ghost_rects: Vec<(f32, f32, f32)> = Vec::new();
    for tile_idx in first_ghost..last_ghost {
        let tile_start = (tile_idx as f64) * loop_beats;
        if tile_start >= vis_end_beat {
            break;
        }
        let iter_lo = (vis_start_beat - tile_start - max_dur).max(0.0);
        let iter_hi = (vis_end_beat - tile_start).min(loop_beats);
        let gi = stats.sorted.partition_point(|n| n.start_beat < iter_lo);
        for note in &stats.sorted[gi..] {
            if note.start_beat >= loop_beats || note.start_beat >= iter_hi {
                break;
            }
            if note.pitch < MIN_PITCH || note.pitch > MAX_PITCH {
                continue;
            }
            let row = (MAX_PITCH - note.pitch) as usize;
            if row < first_row || row >= last_row {
                continue;
            }
            let end_b = (note.start_beat + note.duration_beats).min(loop_beats);
            if tile_start + end_b < vis_start_beat {
                continue;
            }
            let x = ((tile_start + note.start_beat) as f32) * px_per_beat - scroll_x;
            let w = (((end_b - note.start_beat) as f32) * px_per_beat).max(6.0);
            let y = (row as f32) * PIANO_ROW_H - clamped_scroll_y + 1.0;
            ghost_rects.push((x, y, w));
        }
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

    // Build visible beat/bar ticks for the Piano Roll top ruler / scrub bar
    let mut midi_ruler_ticks: Vec<(f32, bool, SharedString)> = Vec::new();
    {
        let bpb = beats_per_bar as f32;
        let px_per_bar = px_per_beat * bpb;
        let mut bar_step = 1usize;
        while (bar_step as f32) * px_per_bar < 44.0 {
            bar_step *= 2;
        }
        let first_bar = ((scroll_x / px_per_bar).floor().max(0.0) as usize / bar_step) * bar_step;
        let visible_bars = ((eff_view_w + 160.0) / px_per_bar).ceil() as usize + bar_step;
        let end_bar = first_bar + visible_bars;
        let mut bar = first_bar;
        while bar <= end_bar {
            let beat = (bar * beats_per_bar as usize) as f32;
            let x = beat * px_per_beat - scroll_x;
            midi_ruler_ticks.push((x, true, SharedString::from(format!("{}", bar + 1))));
            if bar_step == 1 && px_per_beat >= 36.0 {
                for sub in 1..beats_per_bar {
                    let sx = (beat + sub as f32) * px_per_beat - scroll_x;
                    midi_ruler_ticks.push((
                        sx,
                        false,
                        SharedString::from(format!("{}.{}", bar + 1, sub + 1)),
                    ));
                }
            }
            bar += bar_step;
        }
    }

    div()
        .relative()
        .flex_1()
        .w_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        // Top beat-time ruler / scrub bar (aligned with Piano Roll grid)
        .child(
            div()
                .id("clip-detail-midi-ruler-row")
                .flex_none()
                .h(px(RULER_H))
                .w_full()
                .bg(rgb(p.bg_dark))
                .border_b_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .child(
                    div()
                        .flex_none()
                        .w(px(PIANO_KEY_W))
                        .h_full()
                        .border_r_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(8.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text_muted))
                        .child("SCRUB"),
                )
                .child(
                    div()
                        .id("clip-detail-midi-ruler")
                        .relative()
                        .flex_1()
                        .h_full()
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x232833)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                this.active_panel = ActivePanel::ClipDetail;
                                if is_pan_mod(&ev.modifiers) {
                                    cx.stop_propagation();
                                    this.start_pan(
                                        ActivePanel::ClipDetail,
                                        ev.position,
                                        true,
                                        cx,
                                    );
                                    return;
                                }
                                cx.stop_propagation();
                                this.clear_time_selection(cx);
                                this.start_scrub(
                                    ActivePanel::ClipDetail,
                                    clip_start_beat,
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
                                        for (x, is_major, label) in &midi_ruler_ticks {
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
                                        let range_x = match clip_time_sel {
                                            Some((s0, s1, true)) => Some((
                                                (s0 as f32) * px_per_beat - scroll_x,
                                                (s1 as f32) * px_per_beat - scroll_x,
                                            )),
                                            _ => None,
                                        };
                                        let point_x = Some(
                                            (rel_insert_marker_beat as f32) * px_per_beat
                                                - scroll_x,
                                        );
                                        paint_scrub_selection_markers(
                                            ox, oy, bw, bh, 8.0, 5.5, range_x, point_x, window,
                                        );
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
                        ),
                ),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .w_full()
                .overflow_hidden()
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
                .child(
            div()
                .id("clip-detail-piano-roll-vscroll")
                .relative()
                .size_full()
                .overflow_hidden()
                .bg(rgb(0x181A1F))
                .flex()
                .flex_row()
                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
                    this.handle_viewport_scroll(ActivePanel::ClipDetail, ev, cx);
                }))
                // Left single-canvas piano keys column (virtualized visible rows)
                .child(
                    div()
                        .id("pr-keys-col")
                        .flex_none()
                        .w(px(PIANO_KEY_W))
                        .h_full()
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
                // Right stationary viewport-clipped piano roll canvas (vertical & horizontal virtualization)
                .child(
                    div()
                        .id("clip-detail-piano-roll-grid")
                        .relative()
                        .flex_1()
                        .h_full()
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
                                .map(|hit| (track_id, clip_id, hit.zone));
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
                                    let mut snapped_beat =
                                        snap_to_grid_floor(raw_beat, this.detail_snap_beats());
                                    if snapped_beat >= loop_beats {
                                        snapped_beat %= loop_beats;
                                    }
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
                        // Single unified Piano Roll canvas (rows + grid + loop lines + ghost & primary notes + marquee + time sel + playhead)
                        .child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    view_bounds_cell.set(bounds);
                                    grid_bounds_paint.set(bounds);
                                    overlay_detail_clip.borrow_mut().detail_clip = OverlayRect {
                                        x: f32::from(bounds.origin.x),
                                        y: f32::from(bounds.origin.y),
                                        w: f32::from(bounds.size.width),
                                        h: f32::from(bounds.size.height),
                                    };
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
                                        loop_w,
                                        length_beats,
                                        clip_color,
                                        &primary_notes,
                                        &selected_notes,
                                        &ghost_rects,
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
            ),
        )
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
    loop_w: f32,
    length_beats: f64,
    clip_color: TrackColor,
    primary_notes: &[PianoPaintNote],
    selected_notes: &[(f32, f32, f32)],
    ghost_rects: &[(f32, f32, f32)],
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

        // 3. Vertical loop repeat divider lines
        let clip_px = (length_beats as f32) * px_per_beat;
        let first_k = ((scroll_x / loop_w).floor().max(1.0)) as usize;
        let mut k = first_k;
        loop {
            let tx = (k as f32) * loop_w;
            if tx >= clip_px - 1.0 {
                break;
            }
            let sx = tx - scroll_x;
            if sx > w {
                break;
            }
            if sx >= 0.0 {
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + sx), px(oy)), size(px(1.5), px(h))),
                    rgba(0xFFFFFF99),
                ));
            }
            k += 1;
        }

        // 4. Looped ghost notes
        let mut ghost_bg: Hsla = track_rgb(clip_color).into();
        ghost_bg.a *= 0.38;
        let note_h = (PIANO_ROW_H - 2.0).max(2.0);
        for &(gx, gy, gw) in ghost_rects {
            let mut q = fill(
                Bounds::new(point(px(ox + gx), px(oy + gy)), size(px(gw), px(note_h))),
                ghost_bg,
            );
            q.corner_radii = Corners::all(px(2.0));
            window.paint_quad(q);
        }

        // 5. Primary editable notes
        let note_bg = track_rgb(clip_color);
        let note_border: Hsla = rgb(0x141619).into();
        let text_hsla: Hsla = rgb(PALETTE.bg_dark).into();
        for note in primary_notes {
            let mut q = fill(
                Bounds::new(
                    point(px(ox + note.x), px(oy + note.y)),
                    size(px(note.w), px(note_h)),
                ),
                note_bg,
            );
            q.corner_radii = Corners::all(px(2.0));
            q.border_widths = Edges::all(px(1.0));
            q.border_color = note_border;
            window.paint_quad(q);
            if let Some(ref label) = note.label {
                let left = (ox + note.x + 3.0).max(ox);
                let right = (ox + note.x + note.w - 2.0).min(ox + w);
                if right > left + 6.0 {
                    paint_text_cached(
                        window,
                        cx,
                        label,
                        8.5,
                        PALETTE.bg_dark,
                        text_hsla,
                        point(px(ox + note.x + 3.0), px(oy + note.y + 1.0)),
                        note_h,
                        TextAlign::Left,
                        None,
                    );
                }
            }
        }

        // 6. Selected note borders drawn cleanly on top in O(|selected|)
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

#[cfg(test)]
mod tests {
    use super::{
        MAX_PITCH, PIANO_ROW_H, PianoNoteHoverZone, hit_test_piano_roll_note,
        piano_roll_grid_cursor,
    };
    use daw_core::{MidiClip, MidiNote, SharedNotes};
    use gpui_kit::CursorStyle;

    fn row_center_y(pitch: u8) -> f32 {
        ((MAX_PITCH - pitch) as f32) * PIANO_ROW_H + PIANO_ROW_H * 0.5
    }

    #[test]
    fn hit_test_piano_roll_note_detects_left_body_and_right_edges() {
        let midi = MidiClip {
            notes: SharedNotes::from(vec![MidiNote {
                pitch: 60,
                start_beat: 1.0,
                duration_beats: 1.0,
                velocity: 100,
            }]),
        };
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
        let midi = MidiClip {
            notes: SharedNotes::from(vec![MidiNote {
                pitch: 64,
                start_beat: 1.0,
                duration_beats: 0.0625,
                velocity: 100,
            }]),
        };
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
        let midi = MidiClip {
            notes: SharedNotes::from(vec![
                MidiNote {
                    pitch: 60,
                    start_beat: 0.0,
                    duration_beats: 1.0,
                    velocity: 100,
                },
                MidiNote {
                    pitch: 60,
                    start_beat: 1.0,
                    duration_beats: 1.0,
                    velocity: 100,
                },
            ]),
        };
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
}
