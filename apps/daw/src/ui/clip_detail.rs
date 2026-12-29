//! Resizable Clip Detail Panel (located directly above the Mixer):
//! - Audio clips: high-resolution bipolar waveform canvas with beat grid,
//!   vertical loop repeat lines, live playhead, progressive zoom, and pan.
//! - MIDI clips: interactive editable piano roll with left keyboard,
//!   click-to-add notes, drag-to-move (pitch & time), drag left or right edge to resize,
//!   right-click (or Delete/Backspace) to remove, snap grid, looped ghost repeats,
//!   progressive zoom (`+`/`-` or `Ctrl/Cmd + scroll`), and pan (`Ctrl+Alt` / `Cmd+Option + drag`).

mod clip_bars;
mod expression;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use daw_core::{
    AudioBuffer, AudioClip, Clip, ClipId, ClipKind, ClipTimeline, DawHost, ExpressionKind,
    MIN_LENGTH_BEATS, MidiClip, MidiNote, NoteKey, TrackColor, TrackId, WarpMap, WarpMarker, WarpMode,
    format_clip_gain_db, format_transpose_semitones,
};
use daw_host::{OverlayLayout, OverlayRect};
use daw_ui::{
    Chooser, GridSelect, GridSettings, KindLabel, OverlayScrollbar, RegionHandle,
    RegionHandles, RegionPress, TimeRuler, TogglePill, WaveformTiles, button, control_field, header_end_inset,
    disabled_chooser, field_value, fine_ticks, is_pan_mod, paint_outside_regions, paint_playhead,
    paint_region_edges, paint_region_marker_triangle, paint_scrub_area_canvas, paint_text_cached,
    paint_time_selection_overlay, paint_timeline_grid, paint_waveform_segment, panel_header,
    panel_message, panel_title, snap_to_grid, snap_to_grid_floor, swatch, theme, tint, track_rgb,
    vertical_rule,
};
use gpui_kit::{
    component::{
        Disableable as _,
        button::Button,
        menu::{PopupMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};

use crate::app::{
    ActivePanel, ClipParamDragKind, DawApp, DragState, EditedClip, EnvelopeTarget, MPE_ON, MidiLane,
    MidiLaneKind, MidiNoteResizeEdge, Scrollbar, has_envelope,
};
use crate::ui::widgets::{
    ResizableSpan, UNMEASURED_W, measured_or, selected_edge_at, value_menu,
};
use clip_bars::{
    is_over_clip_bars, render_clip_bars, render_clip_bars_edge,
    render_clip_bars_gutter, render_title_bar,
};
use expression::{Envelopes, envelope_cursor, expression_menu, render_envelope_lane};

pub const MIN_PITCH: u8 = 24; // C1
pub const MAX_PITCH: u8 = 96; // C7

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

impl From<MidiNoteResizeEdge> for PianoNoteHoverZone {
    fn from(edge: MidiNoteResizeEdge) -> Self {
        match edge {
            MidiNoteResizeEdge::Start => Self::ResizeLeft,
            MidiNoteResizeEdge::End => Self::ResizeRight,
        }
    }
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

/// Left and right of a note in the grid.
fn note_extent((start, end): (f64, f64), px_per_beat: f32, scroll_x: f32) -> (f32, f32) {
    let left = (start as f32) * px_per_beat - scroll_x;
    (left, left + (((end - start) as f32) * px_per_beat).max(theme().piano_roll.note_min_w))
}

/// Width of the zones at both ends of a note that resize it.
fn note_edge_w(width: f32) -> f32 {
    6.0_f32.min(width * 0.3)
}

fn hit_test_piano_roll_note(
    clip: &EditedClip,
    local_x: f32,
    content_y: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<(NoteKey, PianoNoteHoverZone)> {
    if content_y < 0.0 || px_per_beat <= 0.0 {
        return None;
    }
    let hit_row = (content_y / theme().piano_roll.row_h).floor() as i32;
    let hit_pitch = MAX_PITCH as i32 - hit_row;
    if hit_pitch < MIN_PITCH as i32 {
        return None;
    }
    for (idx, note) in clip.midi.notes.iter().enumerate().rev() {
        if i32::from(note.pitch) != hit_pitch {
            continue;
        }
        let Some(span) = clip.span_at(idx, note) else { continue };
        let (left, right) = note_extent(span, px_per_beat, scroll_x);
        if local_x >= left && local_x <= right {
            let edge_w = note_edge_w(right - left);
            let zone = if local_x <= left + edge_w {
                PianoNoteHoverZone::ResizeLeft
            } else if local_x >= right - edge_w {
                PianoNoteHoverZone::ResizeRight
            } else {
                PianoNoteHoverZone::Body
            };
            return Some((clip.key(idx), zone));
        }
    }
    None
}

/// The note of `clips` that a press resizes or moves. Where notes overlap or meet, that is the
/// selected one at its edges.
fn hit_test_selected_first(
    clips: &[EditedClip],
    local_x: f32,
    content_y: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<(NoteKey, PianoNoteHoverZone)> {
    let (key, zone) = clips.iter().find_map(|clip| {
        hit_test_piano_roll_note(clip, local_x, content_y, px_per_beat, scroll_x)
    })?;
    let clip = clips.iter().find(|clip| clip.id() == (key.track_id, key.clip_id))?;
    let pitch = clip.midi.notes.get(key.index)?.pitch;
    let selected = clips.iter().flat_map(|clip| {
        let in_row = clip.selected_notes().filter(|(_, note)| note.pitch == pitch);
        in_row.filter_map(|(key, note)| {
            let span = clip.span_at(key.index, note)?;
            let (left, right) = note_extent(span, px_per_beat, scroll_x);
            let edge_w = note_edge_w(right - left);
            Some(ResizableSpan { item: key, left, right, edges: (edge_w, edge_w) })
        })
    });
    let on_edge = zone.resize_edge().is_some();
    let edge = selected_edge_at(selected, local_x, on_edge);
    Some(edge.map_or((key, zone), |(key, edge)| (key, edge.into())))
}

/// What a press at a position in the window is about, if that is an editable note.
fn note_to_press<H: DawHost>(
    app: &DawApp<H>,
    position: Point<Pixels>,
) -> Option<(NoteKey, PianoNoteHoverZone)> {
    let local_x = f32::from(position.x - app.detail.bounds.get().origin.x);
    let content_y = app.detail_content_y(position.y);
    let view = &app.detail.view;
    hit_test_selected_first(&app.editable_clips(), local_x, content_y, view.px_per_beat, view.scroll_x)
}

/// The editable note at a position in the window. The active clip is in front of the others.
fn note_under<H: DawHost>(
    app: &DawApp<H>,
    position: Point<Pixels>,
) -> Option<(NoteKey, PianoNoteHoverZone)> {
    note_of(&app.editable_clips(), app, position)
}

fn note_of<H: DawHost>(
    clips: &[EditedClip],
    app: &DawApp<H>,
    position: Point<Pixels>,
) -> Option<(NoteKey, PianoNoteHoverZone)> {
    let local_x = f32::from(position.x - app.detail.bounds.get().origin.x);
    let content_y = app.detail_content_y(position.y);
    let view = &app.detail.view;
    clips.iter().find_map(|clip| {
        hit_test_piano_roll_note(clip, local_x, content_y, view.px_per_beat, view.scroll_x)
    })
}

/// The Pitch Bend at a position in the window, if it is shown.
fn bend_under<H: DawHost>(
    app: &DawApp<H>,
    position: Point<Pixels>,
    note: Option<(NoteKey, PianoNoteHoverZone)>,
) -> Option<EnvelopeTarget> {
    // With Alt, a press is about the note.
    let is_shown = app.midi_lanes.pitch_bend.shown && !app.is_draw_inverted();
    is_shown.then(|| app.envelope_under(ExpressionKind::PitchBend, position, note)).flatten()
}

fn piano_roll_grid_cursor(
    hovered_zone: Option<PianoNoteHoverZone>,
    is_drawing: bool,
) -> Option<CursorStyle> {
    match hovered_zone {
        Some(PianoNoteHoverZone::ResizeLeft | PianoNoteHoverZone::ResizeRight) => {
            Some(CursorStyle::ResizeLeftRight)
        }
        Some(PianoNoteHoverZone::Body) => Some(CursorStyle::OpenHand),
        None => is_drawing.then_some(CursorStyle::Crosshair),
    }
}

pub fn render_clip_detail_panel<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let t = theme();
    let p = &t.colors;
    let overlay_active = app.overlay_active();
    let overlay_layout = Rc::clone(&app.overlay_layout);

    let selected = app
        .project
        .selected_clip
        .and_then(|(tid, cid)| Some((app.project.track(tid)?, app.project.clip(tid, cid)?)))
        .zip(app.detail_timeline());

    let Some(((track, clip), timeline)) = selected else {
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
                    this.activate_panel(ActivePanel::ClipDetail, cx);
                    this.clear_time_selection(cx);
                }),
            )
            .child(
                panel_header()
                    .child(panel_title("Clip Detail")),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        panel_message(
                            "Select an audio or MIDI clip in the arrangement to view its waveform or edit notes",
                        ),
                    ),
            )
            .into_any_element();
    };

    let track_id = track.id;
    let edited_clips = app.edited_clips();
    let playhead_beat = timeline.playing_at(app.current_playhead_beat());

    let px_per_beat = app.detail.view.px_per_beat;
    let scroll_x = app.detail.view.scroll_x;
    let view_w = app.detail.view.width();
    let bpb = app.project.beats_per_bar.max(1);
    let grid = app.detail.grid;
    let grid_step = app.detail_grid_step();
    // (visible line spacing in beats, beats per bar) for grid painting.
    let grid_lines = (grid.line_step_beats(px_per_beat, bpb), bpb);
    let bpm = app.project.bpm.max(1.0);
    let is_midi = matches!(clip.kind, ClipKind::Midi(_));
    let clip_time_sel = app
        .detail_time_selection()
        .filter(|s| s.end() >= timeline.start_beat - 1e-4)
        .map(|s| {
            let s0 = timeline.to_content(s.start()).max(0.0);
            let s1 = timeline.to_content(s.end()).max(0.0);
            (s0, s1, s.is_range() && (s1 - s0) > 1e-4)
        });
    let marquee_rect = match app.drag.state {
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
            let b = app.detail.bounds.get();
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
    let hovered_piano_zone = app
        .hover.note
        .filter(|(key, _)| edited_clips.iter().any(|c| c.clip.id == key.clip_id))
        .map(|(_, zone)| zone);
    let hovered_piano_note_idx = app
        .hover.note
        .filter(|(key, _)| key.clip_id == clip.id)
        .map(|(key, _)| key.index);
    let hovered_lane_note = app
        .hover.lane_note
        .filter(|&(tid, cid, _, _)| tid == track_id && cid == clip.id)
        .map(|(_, _, lane, idx)| (lane, idx));
    let active_lane_drag = match app.drag.state {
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
    let view_bounds_cell = app.detail.view.bounds.clone();

    let lengths =
        format!("Region: {:.2}b · Span: {:.2}b", clip.loop_length_beats, clip.length_beats);

    let header = render_detail_header(
        clip,
        track.color,
        &edited_clips,
        is_midi,
        app,
        &lengths,
        grid,
        grid_step,
        bpb,
        cx,
    );

    let insert_marker_beat = timeline.to_content(app.effective_insert_marker_beat());
    // The overlay draws the moving playhead itself.
    let playhead_beat = playhead_beat.filter(|_| !overlay_active);
    {
        let mut ov = overlay_layout.borrow_mut();
        ov.detail_open = true;
        ov.detail_clip_start_beat = timeline.start_beat;
        ov.detail_clip_length_beats = timeline.length_beats;
        ov.detail_clip_loop_beats = timeline.loop_beats;
        ov.detail_clip_cut_beats = timeline.cut_beats;
        ov.detail_wrap_loop = timeline.repeats();
        ov.detail_px_per_beat = px_per_beat;
        ov.detail_scroll_x = scroll_x - (timeline.content_start as f32) * px_per_beat;
    }
    let body = match &clip.kind {
        ClipKind::Audio(audio) => {
            let buf_dur_beats = if audio.warp.enabled {
                audio.timeline_end_beat(bpm).max(timeline.content_end())
            } else {
                audio.timeline_end_beat(bpm)
            };
            let is_rendering = app.is_audio_clip_rendering(track_id, clip.id);
            let selected_warp_marker = app
                .selection.warp_marker
                .filter(|&(tid, cid, _)| tid == track_id && cid == clip.id)
                .map(|(_, _, idx)| idx);
            let hovered_warp_marker = app
                .hover.warp_marker
                .filter(|&(tid, cid, _)| tid == track_id && cid == clip.id)
                .map(|(_, _, idx)| idx);
            let audio_playhead_beat = playhead_beat.map(|b| b.clamp(0.0, buf_dur_beats));
            let audio_time_sel = clip_time_sel.map(|(s0, s1, is_range)| {
                (s0.min(buf_dur_beats), s1.min(buf_dur_beats), is_range)
            });
            render_audio_waveform_detail(
                track_id,
                track.color,
                clip,
                audio,
                bpm,
                px_per_beat,
                grid_lines,
                scroll_x,
                view_w,
                audio_playhead_beat,
                audio_time_sel,
                insert_marker_beat,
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
            render_midi_piano_roll(
                app,
                track_id,
                track.color,
                clip,
                midi,
                &edited_clips,
                timeline,
                bpm,
                px_per_beat,
                scroll_x,
                app.detail.scroll_y,
                view_w,
                grid_lines,
                app.detail_grid_shift().unwrap_or(0.0),
                envelope_cursor(app, ExpressionKind::PitchBend)
                    .or(piano_roll_grid_cursor(hovered_piano_zone, app.is_drawing())),
                audition_pitch,
                hovered_piano_note_idx,
                hovered_lane_note,
                active_lane_drag,
                playhead_beat,
                clip_time_sel,
                insert_marker_beat,
                marquee_rect,
                view_bounds_cell,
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
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                this.activate_panel(ActivePanel::ClipDetail, cx);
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
fn render_detail_header<H: DawHost>(
    clip: &Clip,
    clip_color: TrackColor,
    edited: &[EditedClip],
    is_midi: bool,
    app: &DawApp<H>,
    lengths: &str,
    grid: GridSettings,
    grid_step: f64,
    beats_per_bar: u32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let app_snap = cx.entity().downgrade();
    let draw_mode = app.piano_roll_draw_mode;
    let without_mpe = app.track_without_mpe();
    let title = match edited {
        [active, _, ..] => active.title(),
        _ => &clip.name,
    };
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

    panel_header()
        .pr(px(header_end_inset()))
        .gap(px(t.space.s12))
        // Left: color swatch, clip name, kind badge, metadata
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(t.space.s8))
                .overflow_hidden()
                .child(swatch(track_rgb(clip_color)))
                .child(panel_title(title.to_string()).truncate())
                .child(KindLabel::new(badge_text))
                .when(edited.len() > 1, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(px(t.text.label))
                            .text_color(rgb(p.text_primary))
                            .child(format!("{} clips", edited.len())),
                    )
                })
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.text.label))
                        .text_color(rgb(p.text_muted))
                        .child(format!("{extra_info} · {lengths}")),
                ),
        )
        // Right: Write toggle (MIDI) + Reusable Snap Grid + Zoom controls
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(t.space.s12))
                .when(is_midi, |el| {
                    el.child(
                        div()
                            .text_size(px(t.text.label))
                            .text_color(rgb(if without_mpe.is_some() { p.warning } else { p.text_muted }))
                            .child(match (without_mpe, draw_mode) {
                                (Some(_), _) => "Expression is not heard without MPE",
                                (_, true) if app.midi_lanes.pitch_bend.shown => {
                                    "Double-click a note: bend it · Drag its line: draw · Alt+Drag: select"
                                }
                                (_, false) if app.midi_lanes.pitch_bend.shown => {
                                    "Double-click a note: bend it · Shift+Drag: between semitones"
                                }
                                (_, true) => "Drag: draw note · Alt+Drag: select · Right-click: delete",
                                (_, false) => "Drag: select · Alt+Drag: draw note · Right-click: delete",
                            }),
                    )
                    .when_some(without_mpe, |el, track_id| {
                        el.child(button("detail-mpe-on", MPE_ON).on_click(cx.listener(
                            move |this, _, _w, cx| {
                                this.activate_panel(ActivePanel::ClipDetail, cx);
                                this.toggle_mpe(track_id, cx);
                            },
                        )))
                    })
                    .child(
                        TogglePill::new("detail-vel-lane", "Vel", app.midi_lanes.velocity.shown)
                            .quiet()
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.toggle_midi_lane(MidiLane::Values(MidiLaneKind::Velocity), cx);
                            })),
                    )
                    .child(
                        TogglePill::new("detail-prob-lane", "Prob", app.midi_lanes.probability.shown)
                            .active_bg(t.colors.probability)
                            .quiet()
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.toggle_midi_lane(MidiLane::Values(MidiLaneKind::Probability), cx);
                            })),
                    )
                    .child(expression_menu(cx))
                    .child(
                        TogglePill::new("detail-draw-mode", "Draw", draw_mode)
                            .quiet()
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.toggle_piano_roll_draw_mode(cx);
                            })),
                    )
                })
                .child(
                    GridSelect::new("detail-grid", grid, grid_step, beats_per_bar).on_change(
                        move |next, _w, cx| {
                            let _ = app_snap.update(cx, |this, cx| {
                                this.activate_panel(ActivePanel::ClipDetail, cx);
                                this.set_detail_grid(next, cx);
                            });
                        },
                    ),
                ),
        )
}

/// Click or drag to move the playhead.
#[allow(clippy::too_many_arguments)]
fn render_detail_time_ruler<H: DawHost>(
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
    let t = theme();
    let view_w = measured_or(view_w, UNMEASURED_W);
    let ticks = fine_ticks(px_per_beat, px_per_sec, beats_per_bar, scroll_x, view_w);
    div()
        .flex_none()
        .h(px(t.timeline.ruler_h))
        .w_full()
        .bg(rgb(t.colors.bg_dark))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(t.colors.border))
        .child(TimeRuler::new(id, ticks).playhead(playhead_x).on_press(cx.listener(
            move |this, ev: &MouseDownEvent, _w, cx| {
                this.press_time_ruler(ActivePanel::ClipDetail, clip_origin_beat, is_midi, ev, cx);
            },
        )))
}

/// Shared Clip Region marker lane (start/end region markers + draggable slide brace) for both
/// Audio and MIDI clips.
#[allow(clippy::too_many_arguments)]
fn render_detail_clip_region_lane<H: DawHost>(
    track_id: TrackId,
    clip_id: ClipId,
    clip_color: TrackColor,
    is_midi: bool,
    region_x0: f32,
    region_x1: f32,
    view_w: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let eff_view_w = measured_or(view_w, UNMEASURED_W);

    div()
        .id("clip-region-marker-lane")
        .flex_none()
        .relative()
        .h(px(t.timeline.lane_h))
        .w_full()
        .overflow_hidden()
        .bg(rgb(t.colors.bg_ruler))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(t.colors.border_faint))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    let ox = f32::from(bounds.origin.x);
                    let w = f32::from(bounds.size.width).max(1.0);
                    let bh = f32::from(bounds.size.height).max(1.0);
                    let oy = f32::from(bounds.origin.y);
                    let marker_h = (bh - 2.0 * t.space.s2).max(1.0);
                    let active_left = region_x0.clamp(0.0, w);
                    let active_right = region_x1.clamp(active_left, w);
                    if active_right > active_left {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + active_left), px(oy)),
                                size(px(active_right - active_left), px(bh)),
                            ),
                            tint(t.colors.bright, t.opacity.region_fill),
                        ));
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + active_left), px(oy)),
                                size(px(active_right - active_left), px(t.stroke.thick)),
                            ),
                            track_rgb(clip_color),
                        ));
                    }
                    let marker_color: Hsla = rgb(t.colors.region_edge).into();
                    if region_x0 >= -12.0 && region_x0 <= w + 12.0 {
                        paint_region_marker_triangle(
                            ox + region_x0,
                            oy + t.space.s2,
                            t.timeline.handle_w,
                            marker_h,
                            true,
                            marker_color,
                            window,
                        );
                    }
                    if region_x1 >= -12.0 && region_x1 <= w + 12.0 {
                        paint_region_marker_triangle(
                            ox + region_x1,
                            oy + t.space.s2,
                            t.timeline.handle_w,
                            marker_h,
                            false,
                            marker_color,
                            window,
                        );
                    }
                },
            )
            .size_full(),
        )
        .child(RegionHandles::new(
            ("clip-region", clip_id.0),
            (region_x0, region_x1),
            eff_view_w,
            cx.processor(move |this, press: RegionPress, _w, cx| {
                let ev = &press.event;
                if press.handle == RegionHandle::Whole && is_pan_mod(&ev.modifiers) {
                    this.start_pan(ActivePanel::ClipDetail, ev.position, is_midi, cx);
                    return;
                }
                this.start_drag_clip_region(track_id, clip_id, press.handle, ev.position.x, cx);
            }),
        ))
}

/// Shared Clip Detail Scrub Area below the Clip Region lane (click/drag to jump & launch playback,
/// showing start/end selection markers or the Insert Marker `▼`).
#[allow(clippy::too_many_arguments)]
fn render_detail_scrub_area<H: DawHost>(
    id: &'static str,
    is_midi: bool,
    clip_origin_beat: f64,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    clip_time_sel: Option<(f64, f64, bool)>,
    detail_insert_marker_beat: f64,
    title: Option<AnyElement>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    div()
        .id(id)
        .flex_none()
        .relative()
        .h(px(t.timeline.lane_h))
        .w_full()
        .overflow_hidden()
        .bg(rgb(t.colors.bg_ruler))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(p.border))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(t.colors.bg_ruler_hover)))
        .active(|s| s.bg(rgb(t.colors.bg_ruler_hover)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                this.activate_panel(ActivePanel::ClipDetail, cx);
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
        .children(title)
}

/// Shared uninterrupted vertical Clip Region boundary lines running from the `▶`/`◀` region
/// markers, which end at `top`, continuously through the Scrub Area and into the Waveform / Piano
/// Roll content.
fn render_detail_clip_region_lines(
    region_x0: f32,
    region_x1: f32,
    top: f32,
) -> Div {
    let t = theme();
    let lines = canvas(
        |_, _, _| {},
        move |bounds, _, window, _cx| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let boundary_color = tint(t.colors.region_edge, t.opacity.region_edge);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint_region_edges(window, bounds, (region_x0, region_x1), boundary_color);
            });
        },
    );
    div().absolute().top(px(top)).bottom_0().left_0().right_0().child(lines.size_full())
}

/// Name of a row above the waveform, left of it.
fn gutter_label(title: &'static str, height: f32) -> impl IntoElement {
    let t = theme();
    div()
        .flex_none()
        .h(px(height))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(t.colors.border))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(t.text.caption))
        .text_color(rgb(t.colors.text_muted))
        .child(title)
}

#[allow(clippy::too_many_arguments)]
fn render_audio_waveform_detail<H: DawHost>(
    track_id: TrackId,
    clip_color: TrackColor,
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
    let t = theme();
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
        let end_b = start_b + clip.loop_length_beats.max(MIN_LENGTH_BEATS);
        let dur_b = map.end_beat().max(end_b).max(0.0);
        (dur_b, start_b, end_b)
    } else {
        let dur_b = audio.buffer.duration_secs() / secs_per_beat;
        let start_b = (audio.playback_offset_secs(bpm) / secs_per_beat).clamp(0.0, dur_b);
        let end_b = (start_b + clip.loop_length_beats.max(MIN_LENGTH_BEATS)).clamp(start_b, dur_b);
        (dur_b, start_b, end_b)
    };
    // Arrangement beat of the start of the audio file.
    let clip_origin_beat = clip.start_beat - clip.cut_beats - region_start_beat;

    let region_x0 = (region_start_beat as f32) * px_per_beat - scroll_x;
    let region_x1 = (region_end_beat as f32) * px_per_beat - scroll_x;
    let buf_end_x = (buf_dur_beats as f32) * px_per_beat - scroll_x;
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
    let p = &t.colors;

    // Left gutter (36 px) keeps beat 0.0 clear of macOS window resize chrome so
    // Warp Markers at the very start of the clip can be added and dragged freely.
    let audio_left_gutter = div()
        .flex_none()
        .w(px(t.clip_detail.gutter_w))
        .h_full()
        .bg(rgb(p.bg_panel))
        .border_r(px(t.stroke.thin))
        .border_color(rgb(p.border))
        .flex()
        .flex_col()
        .child(gutter_label("BARS", t.timeline.ruler_h))
        .child(gutter_label("LOOP", t.timeline.lane_h))
        .child(gutter_label("SCRUB", t.timeline.lane_h))
        .when(warp_enabled, |el| {
            el.child(
                div()
                    .id("clip-detail-warp-gutter")
                    .flex_none()
                    .h(px(t.timeline.lane_h))
                    .border_b(px(t.stroke.thin))
                    .border_color(rgb(t.colors.border_faint))
                    .bg(rgb(t.colors.bg_ruler))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(t.text.caption))
                    .font_weight(t.weight.strong)
                    .text_color(rgb(t.colors.accent))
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
        .bg(rgb(t.colors.bg_inset))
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
                        .bg(rgb(t.colors.bg_inset))
                        .flex()
                        .flex_col()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                                this.activate_panel(ActivePanel::ClipDetail, cx);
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
                            None,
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
                                        this.activate_panel(ActivePanel::ClipDetail, cx);
                                        if is_pan_mod(&ev.modifiers) {
                                            this.start_pan(ActivePanel::ClipDetail, ev.position, false, cx);
                                            return;
                                        }
                                        this.selection.warp_marker = None;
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
                        .child(render_detail_clip_region_lines(
                            region_x0,
                            region_x1,
                            t.timeline.lane_h,
                        )),
                ),
        )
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
    let t = theme();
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
        Some(rgb(t.colors.bg_lane)),
        px_per_beat,
        bpb,
        scroll_x,
        grid_step,
    );

    // 2. Dim outside the active playback region so the active part matches the arrangement.
    paint_outside_regions(window, bounds, &[(region_x0, region_x1)]);

    // 4. Center zero line
    window.paint_quad(fill(
        Bounds::new(point(px(ox), px(mid_y)), size(px(w), px(t.stroke.thin))),
        rgb(t.colors.border_faint),
    ));

    // 5. Full-buffer continuous LOD waveform:
    //    - Greyed out outside [region_x0, region_x1]
    //    - Full clip color inside [region_x0, region_x1]
    //    When warped, paint piecewise-linear segments directly from `source` so dragging
    //    Warp Markers stretches the waveform smoothly at display refresh rate.
    let grey_color: Hsla = tint(t.colors.wave_outside, t.opacity.outside_wave).into();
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
                    tint(t.colors.warp, t.opacity.warp_line)
                } else {
                    tint(t.colors.warp, t.opacity.warp_line_off)
                };
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + mx), px(wave_oy)), size(px(t.stroke.thin), px(wave_h))),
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
    paint_playhead(window, bounds, playhead_x);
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

/// What the lanes below the grid have in common.
#[derive(Clone, Copy)]
struct LaneBackdrop {
    px_per_beat: f32,
    grid_scroll_x: f32,
    grid_lines: (f64, u32),
    region: (f32, f32),
    playhead_x: Option<f32>,
}

impl LaneBackdrop {
    /// Beat grid + horizontal reference guides (25%, 50%, 75%), dimmed outside the Clip Region.
    fn paint(&self, window: &mut Window, bounds: Bounds<Pixels>) {
        let t = theme();
        let (step_beats, bpb) = self.grid_lines;
        paint_timeline_grid(
            window, bounds, None, self.px_per_beat, bpb, self.grid_scroll_x, step_beats,
        );
        for ref_norm in [0.25, 0.5, 0.75] {
            let gy = midi_lane_y_for_norm(ref_norm, f32::from(bounds.size.height));
            let col = rgba(if ref_norm == 0.5 { t.colors.grid_beat } else { t.colors.grid_sub });
            window.paint_quad(fill(
                Bounds::new(
                    bounds.origin + point(px(0.0), px(gy)),
                    size(bounds.size.width, px(t.stroke.thin)),
                ),
                col,
            ));
        }
        paint_outside_regions(window, bounds, &[self.region]);
    }
}

struct PianoPaintNote {
    x: f32,
    y: f32,
    w: f32,
    probability: f32,
    fill: Hsla,
    /// Not played, or a repeat.
    faint: bool,
    label: Option<SharedString>,
}

struct MidiLaneMarker {
    x: f32,
    norm: f32,
    in_region: bool,
    selected: bool,
    hovered: bool,
}

/// The part of a value from 0 to 1, for a distance from the top of a lane.
pub(crate) fn midi_lane_norm_at(local_y: f32, lane_h: f32) -> f32 {
    let padding = theme().piano_roll.lane_padding;
    (1.0 - (local_y - padding) / (lane_h - 2.0 * padding).max(1.0)).clamp(0.0, 1.0)
}

#[inline]
pub(crate) fn midi_lane_y_for_norm(norm: f32, lane_h: f32) -> f32 {
    let usable = (lane_h - 2.0 * theme().piano_roll.lane_padding).max(1.0);
    theme().piano_roll.lane_padding + (1.0 - norm.clamp(0.0, 1.0)) * usable
}

fn hit_test_midi_lane_marker(
    clip: &EditedClip,
    lane: MidiLaneKind,
    local_x: f32,
    local_y: f32,
    lane_h: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<usize> {
    if px_per_beat <= 0.0 || lane_h <= 1.0 {
        return None;
    }
    let mut best: Option<(usize, f32, bool)> = None; // (idx, score, is_selected)
    for (idx, note) in clip.midi.notes.iter().enumerate() {
        let nx = ((clip.offset + note.start_beat) as f32) * px_per_beat - scroll_x;
        let dx = (local_x - nx).abs();
        if dx > 8.0 {
            continue;
        }
        let ny = midi_lane_y_for_norm(lane.norm(note), lane_h);
        let dy_head = (local_y - ny).abs();
        let on_head = dx <= 8.0 && dy_head <= 8.0;
        let on_stem = dx <= 4.5 && local_y >= ny - 2.0 && local_y <= lane_h;
        if !on_head && !on_stem {
            continue;
        }
        let dist = if on_head {
            (dx * dx + dy_head * dy_head).sqrt()
        } else {
            10.0 + dx + (local_y - ny).abs() * 0.1
        };
        let is_sel = clip.selected.contains(&clip.key(idx));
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
fn render_midi_piano_roll<H: DawHost>(
    app: &DawApp<H>,
    track_id: TrackId,
    clip_color: TrackColor,
    clip: &Clip,
    midi: &MidiClip,
    clips: &[EditedClip],
    timeline: ClipTimeline,
    bpm: f64,
    px_per_beat: f32,
    scroll_x: f32,
    scroll_y: f32,
    view_w: f32,
    grid_lines: (f64, u32),
    grid_shift: f64,
    grid_cursor: Option<CursorStyle>,
    audition_pitch: Option<u8>,
    hovered_piano_note_idx: Option<usize>,
    hovered_lane_note: Option<(MidiLaneKind, usize)>,
    active_lane_drag: Option<ActiveLaneDrag>,
    detail_playhead_beat: Option<f64>,
    clip_time_sel: Option<(f64, f64, bool)>,
    detail_insert_marker_beat: f64,
    marquee_rect: Option<(f32, f32, f32, f32)>,
    view_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    overlay_layout: Rc<RefCell<OverlayLayout>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let vscroll_bounds_cell = app.detail_vscroll_bounds.clone();
    let grid_bounds_cell = app.detail.bounds.clone();
    let clip_id = clip.id;
    let has_bars = clips.len() > 1;
    let beats_per_bar = grid_lines.1.max(1);
    let bpm = bpm.max(1.0);
    let px_per_sec = (px_per_beat as f64) * bpm / 60.0;
    let clip_origin_beat = timeline.origin();
    let offset = clips.first().map_or(0.0, |active| active.offset);
    let grid_scroll_x = scroll_x + (grid_shift as f32) * px_per_beat;
    // The bars of several clips are those of the arrangement.
    let first_bar_beat = if has_bars { clip_origin_beat } else { 0.0 };
    let bars_scroll_x = scroll_x + (first_bar_beat as f32) * px_per_beat;
    let own_timeline = clip.timeline(bpm);
    let region_start_beat = offset + own_timeline.content_start;
    let region_end_beat = offset + own_timeline.content_end();
    let region_x0 = (region_start_beat as f32) * px_per_beat - scroll_x;
    let region_x1 = (region_end_beat as f32) * px_per_beat - scroll_x;
    let total_rows = (MAX_PITCH - MIN_PITCH) as usize + 1;
    let total_h = (total_rows as f32) * t.piano_roll.row_h;
    let playhead_x = detail_playhead_beat.map(|b| (b as f32) * px_per_beat - scroll_x);

    let raw_view_h = f32::from(vscroll_bounds_cell.get().size.height);
    let eff_view_h = if raw_view_h > 1.0 { raw_view_h } else { total_h };
    let max_scroll_y = if raw_view_h > 1.0 {
        (total_h - raw_view_h).max(0.0)
    } else {
        total_h
    };
    let clamped_scroll_y = scroll_y.clamp(0.0, max_scroll_y);

    let first_row = ((clamped_scroll_y / t.piano_roll.row_h).floor().max(0.0) as usize)
        .saturating_sub(1)
        .min(total_rows);
    let last_row = (((clamped_scroll_y + eff_view_h) / t.piano_roll.row_h).ceil().max(0.0) as usize + 1)
        .min(total_rows);

    let eff_view_w = measured_or(view_w, UNMEASURED_W);
    let vis_start_beat = (scroll_x / px_per_beat).max(0.0) as f64;
    let vis_end_beat = ((scroll_x + eff_view_w + 48.0) / px_per_beat).max(0.0) as f64;

    // Where a note is on screen, if it is.
    let note_rect = |pitch: u8, (start, end): (f64, f64)| -> Option<(f32, f32, f32)> {
        let row = (MIN_PITCH..=MAX_PITCH).contains(&pitch).then(|| (MAX_PITCH - pitch) as usize)?;
        if row < first_row || row >= last_row || end < vis_start_beat || start >= vis_end_beat {
            return None;
        }
        let x = (start as f32) * px_per_beat - scroll_x;
        let w = (((end - start) as f32) * px_per_beat).max(t.piano_roll.note_min_w);
        let y = (row as f32) * t.piano_roll.row_h - clamped_scroll_y + t.stroke.thin;
        Some((x, y, w))
    };

    let pointed = app.pointed_clip_bar().and_then(|id| clips.iter().find(|c| c.id() == id));
    let is_pointed = |c: &EditedClip| pointed.is_some_and(|pointed| pointed.id() == c.id());

    // O(log N) horizontally + vertically culled notes. Those of the active clip come last, in
    // front of the others, and those of a clip whose bar is pointed at after them.
    let mut notes: Vec<PianoPaintNote> = Vec::new();
    for edited in clips.iter().rev().filter(|c| !is_pointed(c)).chain(pointed) {
        let is_editable = edited.is_active || !app.focus_mode;
        let shows_bend = is_editable && app.midi_lanes.pitch_bend.shown;
        let color = app.note_color(edited);
        let mut push = |note: &MidiNote, span: (f64, f64), faint: bool| {
            // The line of its Pitch Bend would strike the name out.
            let is_bent = shows_bend && has_envelope(note, ExpressionKind::PitchBend);
            let velocity = f32::from(note.velocity.clamp(1, 127)) / 127.0;
            // Soft notes look visibly gentler.
            let softest = t.opacity.note_softest;
            let opacity = match color {
                _ if faint => t.opacity.outside_note,
                Some(_) => softest + (1.0 - softest) * velocity,
                None => 1.0,
            };
            let mut fill =
                Hsla::from(color.map_or(rgb(t.colors.clip_receded), track_rgb)).opacity(opacity);
            if has_bars {
                // Nothing of another clip shines through.
                fill = Hsla::from(rgb(t.colors.bg_lane)).blend(fill);
            }
            notes.extend(note_rect(note.pitch, span).map(|(x, y, w)| PianoPaintNote {
                x,
                y,
                w,
                probability: note.probability,
                fill,
                faint,
                label: (w >= t.piano_roll.note_named_w && !is_bent && color.is_some())
                    .then(|| note_name(note.pitch)),
            }));
        };
        let stats = edited.midi.notes.stats();
        let max_dur = stats.max_duration_beats.max(0.0);
        // Notes that start between two beats of the clip.
        let starting = |from: f64, to: f64| {
            let first = stats.sorted.partition_point(|n| n.start_beat < from);
            stats.sorted[first..].iter().take_while(move |n| n.start_beat < to)
        };
        let own = edited.timeline;
        let region = own.content_start - 1e-6..own.content_end() - 1e-6;

        if has_bars && own.repeats() {
            let region_start = edited.offset + own.content_start;
            let clip_end = edited.offset + own.first_content() + own.length_beats;
            let first_pass = ((vis_start_beat - region_start) / own.loop_beats).floor().max(1.0);
            let passes = (first_pass as usize..).map(|pass| pass as f64 * own.loop_beats);
            for shift in passes.take_while(|s| region_start + s < clip_end.min(vis_end_beat)) {
                let shift = edited.offset + shift;
                let from = region.start.max(vis_start_beat - shift - max_dur);
                let to = region.end.min(vis_end_beat.min(clip_end) - shift);
                for note in starting(from, to) {
                    let end = (note.start_beat + note.duration_beats).min(own.content_end());
                    push(note, (shift + note.start_beat, (shift + end).min(clip_end)), true);
                }
            }
        }
        let from = vis_start_beat - edited.offset - max_dur;
        for note in starting(from, vis_end_beat - edited.offset) {
            if let Some(span) = edited.span_of(note) {
                push(note, span, !region.contains(&note.start_beat));
            }
        }
        // What only shows because it is selected.
        for (key, note) in edited.selected_notes().filter(|(_, note)| edited.span_of(note).is_none()) {
            if let Some(span) = edited.span_at(key.index, note) {
                push(note, span, true);
            }
        }
    }

    // Cross-hover highlight when hovering a Velocity/Probability marker
    let hovered_note_rect: Option<(f32, f32, f32)> = hovered_lane_note
        .map(|(_, idx)| idx)
        .or_else(|| match active_lane_drag {
            Some(ActiveLaneDrag::Marker { note_idx, .. }) => Some(note_idx),
            _ => None,
        })
        .and_then(|idx| {
            let note = midi.notes.get(idx)?;
            note_rect(note.pitch, clips.first()?.span_at(idx, note)?)
        });

    let cross_hovered_idx = hovered_piano_note_idx
        .or(hovered_lane_note.map(|(_, idx)| idx))
        .or_else(|| match active_lane_drag {
            Some(ActiveLaneDrag::Marker { note_idx, .. }) => Some(note_idx),
            _ => None,
        });

    let build_lane_markers = |lane: MidiLaneKind| -> Vec<MidiLaneMarker> {
        let mut markers = Vec::new();
        for (idx, note) in midi.notes.iter().enumerate() {
            let start = offset + note.start_beat;
            if start < vis_start_beat - 0.1 || start >= vis_end_beat {
                continue;
            }
            let x = (start as f32) * px_per_beat - scroll_x;
            let norm = lane.norm(note);
            let in_region =
                start >= region_start_beat - 1e-6 && start < region_end_beat - 1e-6;
            markers.push(MidiLaneMarker {
                x,
                norm,
                in_region,
                selected: clips.first().is_some_and(|c| c.selected.contains(&c.key(idx))),
                hovered: cross_hovered_idx == Some(idx),
            });
        }
        markers
    };
    let lane_readout = |lane: MidiLaneKind| -> Option<SharedString> {
        if let Some(ActiveLaneDrag::Marker {
            lane: d_lane,
            current_norm,
            ..
        }) = active_lane_drag
        {
            if d_lane == lane {
                return Some(lane_label(lane, current_norm));
            }
        }
        let idx = hovered_lane_note
            .filter(|&(l, _)| l == lane)
            .map(|(_, i)| i)
            .or(hovered_piano_note_idx)?;
        let note = midi.notes.get(idx)?;
        Some(lane_label(lane, lane.norm(note)))
    };
    let backdrop = LaneBackdrop {
        px_per_beat,
        grid_scroll_x,
        grid_lines,
        region: (region_x0, region_x1),
        playhead_x,
    };
    let mut lane_gutters = Vec::new();
    let mut lanes = Vec::new();
    for lane in app.midi_lanes.below() {
        let bounds = app.midi_lanes.get(lane).bounds.clone();
        match lane {
            MidiLane::Values(kind) => {
                let amount = app.midi_lanes.amount(kind);
                lane_gutters.push(
                    render_midi_lane_gutter(track_id, clip_id, kind, amount, cx).into_any_element(),
                );
                lanes.push(
                    render_midi_lane_canvas(
                        track_id,
                        clip_id,
                        kind,
                        backdrop,
                        clip_color,
                        build_lane_markers(kind),
                        lane_readout(kind),
                        active_lane_drag,
                        bounds,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            MidiLane::Envelopes(kind) => {
                let title = expression_title(kind);
                lane_gutters.push(lane_gutter(title, title, t.colors.expression).into_any_element());
                lanes.push(render_envelope_lane(app, kind, backdrop, bounds, cx).into_any_element());
            }
        }
    }
    let lane_scroll = &app.midi_lanes.scroll;
    let lanes_view_h = f32::from(lane_scroll.bounds().size.height);
    let lane_strip = |id: &'static str| {
        div()
            .id(id)
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .track_scroll(lane_scroll)
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| this.scroll_midi_lanes(ev, cx)))
    };
    let (gutter_strip, strip) = (lane_strip("clip-detail-lane-gutters"), lane_strip("clip-detail-lanes"));
    let bend = app.midi_lanes.pitch_bend.shown.then(|| {
        let mut bend = Envelopes::new(app, ExpressionKind::PitchBend);
        bend.scale.scroll_y = clamped_scroll_y;
        bend
    });

    // Selected note highlights in O(|selected|)
    let selected_notes: Vec<(f32, f32, f32)> = clips
        .iter()
        .flat_map(|edited| edited.selected_notes().map(move |note| (edited, note)))
        .filter_map(|(edited, (key, note))| note_rect(note.pitch, edited.span_at(key.index, note)?))
        .collect();

    let x_of = |beat: f64| (beat as f32) * px_per_beat - scroll_x;
    // What is not dimmed: the clips that notes can be in.
    let mut lit = vec![(region_x0, region_x1)];
    if has_bars {
        let clips = clips.iter().filter(|c| c.is_active || !app.focus_mode);
        lit = clips.map(|c| c.span()).map(|(start, end)| (x_of(start), x_of(end))).collect();
        lit.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    }
    let region_lines = (!has_bars).then(|| {
        let top = t.timeline.ruler_h + t.timeline.lane_h - t.space.s4;
        render_detail_clip_region_lines(region_x0, region_x1, top)
    });
    // Those of several clips only show in the notes, while their bar is pointed at. The lanes below
    // are about the active clip.
    let pointed_lines = pointed.filter(|_| has_bars).map(EditedClip::region).map(|(start, end)| {
        render_detail_clip_region_lines(x_of(start), x_of(end), 0.0)
            .debug_selector(|| "pointed-region-lines".into())
    });
    let title = pointed.or(clips.first()).filter(|_| has_bars);
    let title = title.map(|clip| render_title_bar(clip).into_any_element());

    let overlay_detail_clip = overlay_layout;
    let resized_app = cx.entity().downgrade();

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
                .w(px(t.clip_detail.gutter_w))
                .h_full()
                .bg(rgb(p.bg_dark))
                .flex()
                .flex_col()
                // Matching spacers for Time Ruler, Clip Region, and Scrub Area
                .child(
                    div()
                        .flex_none()
                        .h(px(t.timeline.ruler_h))
                        .w_full()
                        .bg(rgb(p.bg_dark))
                        .border_r(px(t.stroke.thin))
                        .border_b(px(t.stroke.thin))
                        .border_color(rgb(p.border)),
                )
                .map(|el| {
                    if has_bars {
                        return el.child(render_clip_bars_gutter(app, cx));
                    }
                    let spacer = |border: u32| {
                        div()
                            .flex_none()
                            .h(px(t.timeline.lane_h))
                            .w_full()
                            .bg(rgb(t.colors.bg_ruler))
                            .border_r(px(t.stroke.thin))
                            .border_b(px(t.stroke.thin))
                            .border_color(rgb(border))
                    };
                    el.child(spacer(t.colors.border_faint)).child(spacer(p.border))
                })
                // Virtualized Piano Keys canvas
                .child(
                    div()
                        .id("pr-keys-col")
                        .flex_1()
                        .min_h(px(t.piano_roll.grid_min_h))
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
                                let row_idx = (ly / t.piano_roll.row_h).floor() as i32;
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
                .child(gutter_strip.max_h(relative(t.piano_roll.lanes_max)).children(lane_gutters)),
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
                // A press beside the clip bars deselects them.
                .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    if !is_over_clip_bars(this, ev.position.y) {
                        this.deselect_clip_bars(cx);
                    }
                }))
                .child(
                    canvas(
                        move |bounds, _w, cx| {
                            let detail_clip = OverlayRect {
                                x: f32::from(bounds.origin.x),
                                y: f32::from(bounds.origin.y),
                                w: f32::from(bounds.size.width),
                                h: f32::from(bounds.size.height),
                            };
                            let old = &mut overlay_detail_clip.borrow_mut().detail_clip;
                            // The clip bars take a part of the height.
                            if has_bars && old.h != detail_clip.h {
                                let app = resized_app.clone();
                                cx.defer(move |cx| {
                                    let _ = app.update(cx, |app, cx| app.notify_clip_detail(cx));
                                });
                            }
                            *old = detail_clip;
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
                    bars_scroll_x,
                    view_w,
                    playhead_x,
                    cx,
                ))
                .child(if has_bars {
                    render_clip_bars(app, clips, view_w, cx).into_any_element()
                } else {
                    render_detail_clip_region_lane(
                        track_id, clip_id, clip_color, true, region_x0, region_x1, view_w, cx,
                    )
                    .into_any_element()
                })
                .child(render_detail_scrub_area(
                    "clip-detail-midi-scrub-area",
                    true,
                    clip_origin_beat,
                    beats_per_bar,
                    px_per_beat,
                    bars_scroll_x,
                    clip_time_sel.map(|(s0, s1, is_range)| {
                        (first_bar_beat + s0, first_bar_beat + s1, is_range)
                    }),
                    first_bar_beat + detail_insert_marker_beat,
                    title,
                    cx,
                ))
                .child(
                    div()
                        .id("clip-detail-piano-roll-vscroll")
                        .relative()
                        .flex_1()
                        .min_h(px(t.piano_roll.grid_min_h))
                        .w_full()
                        .overflow_hidden()
                        .bg(rgb(t.colors.bg_ruler))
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
                                    if this.drag.state.is_some() {
                                        return;
                                    }
                                    this.update_draw_inversion(&ev.modifiers, cx);
                                    let next = note_to_press(this, ev.position);
                                    let bend = bend_under(this, ev.position, next);
                                    if this.hover.note != next || this.hover.envelope != bend {
                                        this.hover.note = next;
                                        this.hover.envelope = bend;
                                        this.notify_clip_detail(cx);
                                    }
                                }))
                                .on_hover(cx.listener(|this, hovered: &bool, _w, cx| {
                                    let hover = &mut this.hover;
                                    if !*hovered && (hover.note.is_some() || hover.envelope.is_some()) {
                                        hover.note = None;
                                        hover.envelope = None;
                                        this.notify_clip_detail(cx);
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.activate_panel(ActivePanel::ClipDetail, cx);
                                        if is_pan_mod(&ev.modifiers) {
                                            this.start_pan(
                                                ActivePanel::ClipDetail,
                                                ev.position,
                                                true,
                                                cx,
                                            );
                                            return;
                                        }
                                        let hit = note_to_press(this, ev.position);
                                        if this.midi_lanes.pitch_bend.shown
                                            && this.press_envelope(ExpressionKind::PitchBend, hit, ev, cx)
                                        {
                                            return;
                                        }
                                        let effective_write =
                                            this.piano_roll_draw_mode ^ ev.modifiers.alt;
                                        // In Focus Mode, a gray note leads to its clip.
                                        let hit = hit.or_else(|| {
                                            let clips = this.edited_clips();
                                            note_of(&clips, this, ev.position)
                                                .filter(|_| !effective_write)
                                        });
                                        if let Some((key, zone)) = hit {
                                            this.press_midi_note(
                                                key,
                                                zone.resize_edge(),
                                                ev.position,
                                                ev.modifiers.shift,
                                                cx,
                                            );
                                            return;
                                        }

                                        if effective_write {
                                            let b = this.detail.bounds.get();
                                            let lx_vis = f32::from(ev.position.x - b.origin.x);
                                            let content_y = this.detail_content_y(ev.position.y);
                                            let lx = lx_vis.max(0.0) + this.detail.view.scroll_x;
                                            let raw_beat = (lx / px_per_beat.max(1.0)) as f64;
                                            let snapped_beat = (snap_to_grid_floor(
                                                raw_beat + grid_shift,
                                                this.detail_snap_beats(),
                                            ) - grid_shift)
                                                .max(0.0);
                                            let row_idx = (content_y / t.piano_roll.row_h).floor() as i32;
                                            let pitch = (MAX_PITCH as i32 - row_idx)
                                                .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                                                as u8;
                                            this.start_draw_midi_note(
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
                                        this.activate_panel(ActivePanel::ClipDetail, cx);
                                        if let Some((key, _)) = note_under(this, ev.position)
                                        {
                                            this.delete_midi_notes(&[key].into(), cx);
                                        }
                                    }),
                                )
                                // Single unified Piano Roll canvas (rows + grid + Clip Region dimming/boundaries + notes + marquee + time sel + playhead)
                                .child(
                                    canvas(
                                        move |bounds, _window, _cx| {
                                            view_bounds_cell.set(bounds);
                                            grid_bounds_cell.set(bounds);
                                        },
                                        move |bounds, _, window, cx| {
                                            paint_piano_roll_canvas(
                                                bounds,
                                                first_row,
                                                last_row,
                                                clamped_scroll_y,
                                                px_per_beat,
                                                scroll_x,
                                                grid_scroll_x,
                                                grid_lines,
                                                &lit,
                                                &notes,
                                                &selected_notes,
                                                hovered_note_rect,
                                                bend.as_ref(),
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
                        .children(pointed_lines)
                        .child(
                            OverlayScrollbar::new(
                                "pr-vscroll",
                                Axis::Vertical,
                                raw_view_h,
                                total_h,
                                clamped_scroll_y,
                            )
                            .on_drag_start(cx.processor(|this, drag, _, _| {
                                this.drag.state = Some(DragState::Scroll {
                                    bar: Scrollbar::PianoRoll,
                                    drag,
                                });
                            })),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .min_h_0()
                        .max_h(relative(t.piano_roll.lanes_max))
                        .flex()
                        .flex_col()
                        .child(strip.children(lanes))
                        .child(
                            OverlayScrollbar::new(
                                "clip-detail-lanes-scroll",
                                Axis::Vertical,
                                lanes_view_h,
                                lanes_view_h + f32::from(lane_scroll.max_offset().y),
                                -f32::from(lane_scroll.offset().y),
                            )
                            .on_drag_start(cx.processor(|this, drag, _, _| {
                                this.drag.state = Some(DragState::Scroll {
                                    bar: Scrollbar::MidiLanes,
                                    drag,
                                });
                            })),
                        ),
                )
                .children(region_lines)
                .children(has_bars.then(|| render_clip_bars_edge(app, cx))),
        )
}

/// What is left of a lane: its short name, and room for controls.
fn lane_gutter(id: &'static str, title: &'static str, color: u32) -> Stateful<Div> {
    let t = theme();
    div()
        .id((id, 0u32))
        .flex_none()
        .h(px(t.piano_roll.lane_h))
        .w_full()
        .bg(rgb(t.colors.bg_ruler))
        .border_t(px(t.stroke.thin))
        .border_r(px(t.stroke.thin))
        .border_color(rgb(t.colors.border))
        .px(px(t.space.s4))
        .py(px(t.space.s4))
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
                .text_size(px(t.text.caption))
                .font_weight(t.weight.strong)
                .text_color(rgb(color))
                .child(title),
        )
}

fn expression_title(kind: ExpressionKind) -> &'static str {
    match kind {
        ExpressionKind::PitchBend => "BEND",
        ExpressionKind::Slide => "SLIDE",
        ExpressionKind::Pressure => "PRESS",
    }
}

fn lane_label(lane: MidiLaneKind, norm: f32) -> SharedString {
    let value = lane.value_of_norm(norm);
    match lane {
        MidiLaneKind::Velocity => format!("Vel {value:.0}"),
        MidiLaneKind::Probability => format!("Prob {:.0}%", value * 100.0),
        MidiLaneKind::ReleaseVelocity => format!("Rel {value:.0}"),
    }
    .into()
}

fn render_midi_lane_gutter<H: DawHost>(
    track_id: TrackId,
    clip_id: ClipId,
    lane: MidiLaneKind,
    amount: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let (id_prefix, title, color) = match lane {
        MidiLaneKind::Velocity => ("vel-lane", "VEL", p.accent),
        MidiLaneKind::Probability => ("prob-lane", "PROB", p.probability),
        MidiLaneKind::ReleaseVelocity => ("release-lane", "REL", p.expression),
    };
    let amt_text = match lane {
        MidiLaneKind::Probability => format!("±{:.0}%", amount * 100.0),
        MidiLaneKind::Velocity | MidiLaneKind::ReleaseVelocity => format!("±{amount:.0}"),
    };

    lane_gutter(id_prefix, title, color)
        .child(
            button((id_prefix, 1u32), "Rand").w_full().px(px(t.space.s4)).on_click(cx.listener(
                move |this, _, _w, cx| {
                    this.activate_panel(ActivePanel::ClipDetail, cx);
                    this.randomize_midi_lane(track_id, clip_id, lane, cx);
                },
            )),
        )
        .child(
            div()
                .id((id_prefix, 2u32))
                .w_full()
                .h(px(t.control.small))
                .rounded(px(t.radius.medium))
                .bg(rgb(t.colors.bg_inset))
                .border(px(t.stroke.thin))
                .border_color(rgb(t.colors.border_faint))
                .flex()
                .items_center()
                .justify_center()
                .cursor_ns_resize()
                .text_size(px(t.text.caption))
                .text_color(rgb(p.text_muted))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.activate_panel(ActivePanel::ClipDetail, cx);
                        this.start_adjust_midi_lane_random_amount(lane, ev.position);
                    }),
                )
                .child(amt_text),
        )
}

/// The strip that the values or envelopes of a lane are painted in.
fn lane_frame(id: &'static str) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .flex_none()
        .relative()
        .h(px(t.piano_roll.lane_h))
        .w_full()
        .overflow_hidden()
        .bg(rgb(t.colors.bg_inset))
        .border_t(px(t.stroke.thin))
        .border_color(rgb(t.colors.border))
}

#[allow(clippy::too_many_arguments)]
fn render_midi_lane_canvas<H: DawHost>(
    track_id: TrackId,
    clip_id: ClipId,
    lane: MidiLaneKind,
    backdrop: LaneBackdrop,
    clip_color: TrackColor,
    markers: Vec<MidiLaneMarker>,
    readout: Option<SharedString>,
    active_lane_drag: Option<ActiveLaneDrag>,
    lane_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let id = match lane {
        MidiLaneKind::Velocity => "clip-detail-velocity-lane",
        MidiLaneKind::Probability => "clip-detail-probability-lane",
        MidiLaneKind::ReleaseVelocity => "clip-detail-release-velocity-lane",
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

    lane_frame(id)
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
            if this.drag.state.is_some() {
                return;
            }
            let b = bounds_hover.get();
            let lx = f32::from(ev.position.x - b.origin.x);
            let ly = f32::from(ev.position.y - b.origin.y);
            let h = f32::from(b.size.height);
            let next = this
                .edited_clips()
                .first()
                .and_then(|clip| {
                    hit_test_midi_lane_marker(
                        clip,
                        lane,
                        lx,
                        ly,
                        h,
                        this.detail.view.px_per_beat,
                        this.detail.view.scroll_x,
                    )
                })
                .map(|idx| (track_id, clip_id, lane, idx));
            if this.hover.lane_note != next {
                this.hover.lane_note = next;
                this.notify_clip_detail(cx);
            }
        }))
        .on_hover(cx.listener(move |this, hovered: &bool, _w, cx| {
            if !*hovered {
                if let Some((_, _, l, _)) = this.hover.lane_note {
                    if l == lane {
                        this.hover.lane_note = None;
                        this.notify_clip_detail(cx);
                    }
                }
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.activate_panel(ActivePanel::ClipDetail, cx);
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
                let hit = this.edited_clips().first().and_then(|clip| {
                    hit_test_midi_lane_marker(
                        clip,
                        lane,
                        lx,
                        ly,
                        h,
                        this.detail.view.px_per_beat,
                        this.detail.view.scroll_x,
                    )
                });

                if let Some(idx) = hit {
                    if ev.click_count >= 2 {
                        this.reset_midi_lane_note(track_id, clip_id, lane, idx, cx);
                        return;
                    }
                    if !this.piano_roll_draw_mode {
                        if ev.modifiers.shift {
                            this.toggle_note(NoteKey { track_id, clip_id, index: idx }, cx);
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
                        backdrop,
                        clip_color,
                        &markers,
                        readout.as_ref(),
                        ramp_line,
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
    backdrop: LaneBackdrop,
    clip_color: TrackColor,
    markers: &[MidiLaneMarker],
    readout: Option<&SharedString>,
    ramp_line: Option<(Pixels, Pixels, Pixels, Pixels)>,
    window: &mut Window,
    cx: &mut App,
) {
    let t = theme();
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        // 1-2. Grid, guides, and Clip Region
        backdrop.paint(window, bounds);

        // 3. Lollipop markers (unselected -> selected -> hovered for clean chord stacking)
        let base_color: Hsla = match lane {
            MidiLaneKind::Velocity => track_rgb(clip_color).into(),
            MidiLaneKind::Probability => rgb(t.colors.probability).into(),
            MidiLaneKind::ReleaseVelocity => rgb(t.colors.expression).into(),
        };
        let mut dim_color = base_color;
        dim_color.a *= t.opacity.outside_values;
        let sel_ring: Hsla = rgb(t.colors.bright).into();
        let hover_ring: Hsla = rgb(t.colors.hover).into();

        let sizes = &t.piano_roll;
        let paint_one = |m: &MidiLaneMarker, window: &mut Window| {
            let mx = ox + m.x;
            if mx < ox - 10.0 || mx > ox + w + 10.0 {
                return;
            }
            let my = oy + midi_lane_y_for_norm(m.norm, h);
            let stem_w = t.stroke.thick;
            let head_r = if m.hovered || m.selected { sizes.head_active } else { sizes.head };
            let mut col = if m.in_region { base_color } else { dim_color };
            if m.in_region && !m.selected && !m.hovered {
                let lowest = t.opacity.value_lowest;
                col.a *= lowest + (1.0 - lowest) * m.norm;
            }

            // Stem, down to the bottom edge of the lane
            let stem_h = (oy + h - my).max(1.0);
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
                head.border_widths = Edges::all(px(t.stroke.thick));
                head.border_color = hover_ring;
            } else if m.selected {
                head.border_widths = Edges::all(px(t.stroke.thick));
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
            let mut pb = PathBuilder::stroke(px(t.stroke.thick));
            pb.move_to(p0);
            pb.line_to(p1);
            if let Ok(path) = pb.build() {
                let ramp_col: Hsla = rgb(t.colors.hover).into();
                window.paint_path(path, ramp_col);
            }
            let dot_w = t.parts.dot;
            for pt in [p0, p1] {
                let mut dot = fill(
                    Bounds::new(
                        point(pt.x - px(dot_w * 0.5), pt.y - px(dot_w * 0.5)),
                        size(px(dot_w), px(dot_w)),
                    ),
                    rgb(t.colors.hover),
                );
                dot.corner_radii = Corners::all(px(dot_w * 0.5));
                window.paint_quad(dot);
            }
        }

        // 5. Live value readout pill
        if let Some(label) = readout {
            paint_lane_readout(window, cx, bounds, label);
        }

        // 6. GPUI Playhead fallback (when LiveOverlay is inactive)
        paint_playhead(window, bounds, backdrop.playhead_x);
    });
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
    let t = theme();
    let p = &t.colors;
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width).max(1.0);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        let dark_pri: Hsla = rgb(p.bg_dark).into();
        let light_pri: Hsla = rgb(p.text_primary).into();
        for row_idx in first_row..last_row {
            let pitch = MAX_PITCH.saturating_sub(row_idx as u8);
            let ry = oy + (row_idx as f32) * t.piano_roll.row_h - scroll_y;
            let black = is_black_key(pitch);
            let is_c = pitch % 12 == 0;
            let is_pressed = audition_pitch == Some(pitch);
            let bg = if is_pressed {
                rgb(p.accent)
            } else if black {
                rgb(t.colors.key_black)
            } else {
                rgb(t.colors.key_white)
            };
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(ry)), size(px(w), px(t.piano_roll.row_h))),
                bg,
            ));
            let sep = if is_c { rgb(t.colors.key_octave) } else { rgb(t.colors.key_line) };
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox), px(ry + t.piano_roll.row_h - t.stroke.thin)),
                    size(px(w), px(t.stroke.thin)),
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
                    t.text.caption,
                    hex,
                    hsla,
                    point(px(ox), px(ry)),
                    t.piano_roll.row_h,
                    TextAlign::Right,
                    Some(px((w - t.space.s4).max(1.0))),
                );
            }
        }
        window.paint_quad(fill(
            Bounds::new(
                point(px(ox + w - t.stroke.thin), px(oy)),
                size(px(t.stroke.thin), bounds.size.height),
            ),
            rgb(t.colors.key_line),
        ));
    });
}

/// A value in the top right corner of a lane.
fn paint_lane_readout(window: &mut Window, cx: &mut App, bounds: Bounds<Pixels>, label: &SharedString) {
    let t = theme();
    let right = bounds.right() - px(t.piano_roll.value_w + t.scrollbar.thickness + t.space.s4);
    paint_value_pill(window, cx, point(right, bounds.top() + px(t.space.s4)), label);
}

fn paint_value_pill(window: &mut Window, cx: &mut App, origin: Point<Pixels>, label: &SharedString) {
    let t = theme();
    let (pill_w, pill_h) = (t.piano_roll.value_w, t.control.small);
    let mut pill = fill(
        Bounds::new(origin, size(px(pill_w), px(pill_h))),
        tint(t.colors.seam, t.opacity.value_pill),
    );
    pill.corner_radii = Corners::all(px(t.radius.medium));
    pill.border_widths = Edges::all(px(t.stroke.thin));
    pill.border_color = rgb(t.colors.border).into();
    window.paint_quad(pill);
    paint_text_cached(
        window,
        cx,
        label,
        t.text.caption,
        t.colors.text_primary,
        rgb(t.colors.text_primary).into(),
        origin,
        pill_h,
        TextAlign::Center,
        Some(px(pill_w)),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_piano_roll_canvas(
    bounds: Bounds<Pixels>,
    first_row: usize,
    last_row: usize,
    scroll_y: f32,
    px_per_beat: f32,
    scroll_x: f32,
    grid_scroll_x: f32,
    grid_lines: (f64, u32),
    lit: &[(f32, f32)],
    notes: &[PianoPaintNote],
    selected_notes: &[(f32, f32, f32)],
    hovered_note_rect: Option<(f32, f32, f32)>,
    bend: Option<&Envelopes>,
    marquee_rect: Option<(f32, f32, f32, f32)>,
    playhead_x: Option<f32>,
    clip_time_sel: Option<(f64, f64, bool)>,
    window: &mut Window,
    cx: &mut App,
) {
    let t = theme();
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        // 1. Virtualized visible pitch row bands
        for row_idx in first_row..last_row {
            let pitch = MAX_PITCH.saturating_sub(row_idx as u8);
            let ry = oy + (row_idx as f32) * t.piano_roll.row_h - scroll_y;
            let row_bg = if is_black_key(pitch) {
                rgb(t.colors.bg_panel)
            } else {
                rgb(t.colors.bg_lane)
            };
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(ry)), size(px(w), px(t.piano_roll.row_h))),
                row_bg,
            ));
            let sep_color = if pitch % 12 == 0 {
                rgb(t.colors.bg_selected_soft)
            } else {
                rgb(t.colors.border_faint)
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox), px(ry + t.piano_roll.row_h - t.stroke.thin)),
                    size(px(w), px(t.stroke.thin)),
                ),
                sep_color,
            ));
        }

        // 2. Zebra bar columns + grid lines
        let (step_beats, bpb) = grid_lines;
        paint_timeline_grid(
            window, bounds, None, px_per_beat, bpb, grid_scroll_x, step_beats,
        );

        // 3. Dim what is outside of the clips (matches Audio Clip Detail)
        paint_outside_regions(window, bounds, lit);

        // 4. MIDI notes (velocity-shaded inside Clip Region, dimmed outside, with probability dog-ear)
        let note_h = (t.piano_roll.row_h - 2.0 * t.stroke.thin).max(2.0);
        let note_border: Hsla = rgb(t.colors.bg_inset).into();
        let mut dim_note_border = note_border;
        dim_note_border.a *= t.opacity.outside_note_edge;
        let dog_ear_col: Hsla = rgb(t.colors.bg_inset).into();
        let text_hsla: Hsla = rgb(t.colors.bg_dark).into();
        for note in notes {
            let mut q = fill(
                Bounds::new(
                    point(px(ox + note.x), px(oy + note.y)),
                    size(px(note.w), px(note_h)),
                ),
                note.fill,
            );
            q.corner_radii = Corners::all(px(t.radius.small));
            q.border_widths = Edges::all(px(t.stroke.thin));
            q.border_color = if note.faint {
                dim_note_border
            } else {
                note_border
            };
            window.paint_quad(q);
            // Upper-left dog-ear triangle when probability < 100% (Ableton Live 12 §11.5.13)
            if note.probability < 0.999 && note_h >= 6.0 && note.w >= 6.0 {
                let tri = t.piano_roll.probability_corner.min(note_h * 0.55).min(note.w * 0.45);
                let x0 = ox + note.x + t.stroke.thin;
                let y0 = oy + note.y + t.stroke.thin;
                let mut pb = PathBuilder::fill();
                pb.move_to(point(px(x0), px(y0)));
                pb.line_to(point(px(x0 + tri), px(y0)));
                pb.line_to(point(px(x0), px(y0 + tri)));
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, dog_ear_col);
                }
            }
            if !note.faint {
                if let Some(ref label) = note.label {
                    let left = (ox + note.x + t.space.s4).max(ox);
                    let right = (ox + note.x + note.w - t.space.s2).min(ox + w);
                    if right > left + 6.0 {
                        let label_x = if note.probability < 0.999 {
                            ox + note.x + t.stroke.thin + t.piano_roll.probability_corner
                        } else {
                            ox + note.x + t.space.s4
                        };
                        paint_text_cached(
                            window,
                            cx,
                            label,
                            t.text.caption,
                            t.colors.bg_dark,
                            text_hsla,
                            point(px(label_x), px(oy + note.y)),
                            note_h,
                            TextAlign::Left,
                            None,
                        );
                    }
                }
            }
        }

        // 5. Selected note borders drawn cleanly on top in O(|selected|)
        let sel_border: Hsla = rgb(t.colors.bright).into();
        for &(sx, sy, sw) in selected_notes {
            let mut q = fill(
                Bounds::new(
                    point(px(ox + sx), px(oy + sy)),
                    size(px(sw), px(note_h)),
                ),
                gpui_kit::transparent_black(),
            );
            q.corner_radii = Corners::all(px(t.radius.small));
            q.border_widths = Edges::all(px(t.stroke.thick));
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
                tint(t.colors.hover, t.opacity.note_hover),
            );
            q.corner_radii = Corners::all(px(t.radius.small));
            q.border_widths = Edges::all(px(t.stroke.thick));
            q.border_color = rgb(t.colors.hover).into();
            window.paint_quad(q);
        }

        // 7. Pitch Bend, over the notes
        if let Some(bend) = bend {
            bend.paint(bounds, window, cx);
        }

        // 8. Active thin snapped highlight line / solid time selection
        paint_time_selection_overlay(
            ox, oy, w, h, px_per_beat, scroll_x, clip_time_sel, window,
        );

        // 9. Active marquee selection rectangle
        if let Some((mx, my, mw, mh)) = marquee_rect {
            let mut mq = fill(
                Bounds::new(point(px(ox + mx), px(oy + my)), size(px(mw), px(mh))),
                tint(t.colors.selection, t.opacity.marquee),
            );
            mq.border_widths = Edges::all(px(t.stroke.thin));
            mq.border_color = rgb(t.colors.selection).into();
            window.paint_quad(mq);
        }

        // 10. GPUI Playhead fallback (when LiveOverlay is inactive)
        paint_playhead(window, bounds, playhead_x);
    });
}

// ============================================================================
// Audio Clip Warp, Pitch & Gain Controls + Warp Marker Lane
// ============================================================================

/// Helper: compact vertically-draggable numeric pill (`Seg. BPM`, `Pitch`, `Gain`, mode params).
/// A value of the clip that is dragged up and down, and reset with a double-click.
#[allow(clippy::too_many_arguments)]
fn render_clip_drag_param_pill<H: DawHost>(
    id: &'static str,
    label: &'static str,
    value_text: String,
    track_id: TrackId,
    clip_id: ClipId,
    kind: ClipParamDragKind,
    enabled: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    control_field(id, enabled)
        .px(px(t.space.s6))
        .when(enabled, |el| {
            el.cursor_ns_resize().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    this.activate_panel(ActivePanel::ClipDetail, cx);
                    if ev.click_count >= 2 {
                        this.reset_clip_param(track_id, clip_id, kind, cx);
                    } else {
                        this.start_drag_clip_param(track_id, clip_id, kind, ev.position.y, cx);
                    }
                }),
            )
        })
        .child(div().text_color(rgb(t.colors.text_muted)).child(label))
        .child(field_value(value_text))
}

/// A button among the values of the clip.
fn clip_button<H: DawHost, F: Fn(&mut DawApp<H>, &mut Context<DawApp<H>>) + 'static>(
    id: &'static str,
    label: impl Into<SharedString>,
    enabled: bool,
    on_press: F,
    cx: &mut Context<DawApp<H>>,
) -> Button {
    button(id, label)
        .disabled(!enabled)
        .on_click(cx.listener(move |this, _, _w, cx| on_press(this, cx)))
}

/// Second bar of controls, for audio clips:
/// `Warp` toggle · `Seg. BPM` (`÷2` / `×2`) · `Warp Mode` + mode params · `Pitch` · `Gain` · Render status.
fn render_audio_warp_controls_bar<H: DawHost>(
    track_id: TrackId,
    clip_id: ClipId,
    audio: &AudioClip,
    selected_warp_marker: Option<usize>,
    is_rendering: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let warp_on = audio.warp.enabled;
    let mode = audio.warp.mode;
    let repitch_locks_pitch = warp_on && mode.is_repitch();

    let left_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(t.space.s6))
        // 1. Warp On/Off toggle
        .child(
            TogglePill::new("clip-warp-toggle", "Warp", warp_on).quiet().on_click(cx.listener(
                move |this, _, _w, cx| {
                    this.activate_panel(ActivePanel::ClipDetail, cx);
                    this.toggle_audio_clip_warp(track_id, clip_id, cx);
                },
            )),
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
        .child(clip_button(
            "clip-seg-bpm-half",
            "÷2",
            warp_on,
            move |this, cx| this.scale_audio_clip_seg_bpm(track_id, clip_id, 0.5, cx),
            cx,
        ))
        .child(clip_button(
            "clip-seg-bpm-double",
            "×2",
            warp_on,
            move |this, cx| this.scale_audio_clip_seg_bpm(track_id, clip_id, 2.0, cx),
            cx,
        ))
        // 3. Warp Mode
        .child(if warp_on {
            value_menu(
                Chooser::new("clip-warp-mode-btn", mode.label()),
                cx,
                |_, _| {},
                move |menu, _, entity| warp_mode_menu(menu, entity, track_id, clip_id, mode),
            )
            .into_any_element()
        } else {
            disabled_chooser("clip-warp-mode-btn", mode.label()).into_any_element()
        })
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
                .gap(px(t.space.s4))
                .child(clip_button(
                    "clip-beats-preserve",
                    format!("Pres: {}", preserve.label()),
                    warp_on,
                    move |this, cx| this.cycle_audio_clip_beats_preserve(track_id, clip_id, cx),
                    cx,
                ))
                .child(clip_button(
                    "clip-beats-loop",
                    loop_mode.label(),
                    warp_on,
                    move |this, cx| this.cycle_audio_clip_beats_loop_mode(track_id, clip_id, cx),
                    cx,
                ))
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
                .gap(px(t.space.s4))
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
                .text_size(px(t.text.caption))
                .text_color(rgb(p.text_muted))
                .when(!warp_on, |el| el.opacity(t.opacity.disabled))
                .child("Pitch linked")
                .into_any_element(),
            WarpMode::Complex => div().into_any_element(),
            WarpMode::ComplexPro { formants, envelope } => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(t.space.s4))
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
        .child(vertical_rule(t.control.small))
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

    panel_header()
        .pl(px(header_end_inset()))
        .gap(px(t.space.s8))
        .child(left_group)
        .when(is_rendering, |el| {
            el.child(
                div()
                    .flex_none()
                    .px(px(t.space.s6))
                    .py(px(t.space.s2))
                    .rounded(px(t.radius.medium))
                    .bg(tint(t.colors.accent, t.opacity.warp_status))
                    .border(px(t.stroke.thin))
                    .border_color(rgb(t.colors.accent))
                    .text_size(px(t.text.caption))
                    .text_color(rgb(t.colors.warp))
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
    let handle_w = theme().timeline.handle_w;
    let mut best: Option<(usize, f32)> = None;
    for (idx, m) in markers.iter().enumerate() {
        let mx = (m.beat as f32) * px_per_beat - scroll_x;
        let handle_center = warp_marker_handle_left(mx, handle_w) + handle_w * 0.5;
        let dist = (local_x - mx).abs().min((local_x - handle_center).abs());
        if dist <= HIT_RADIUS_PX && best.is_none_or(|(_, d)| dist < d) {
            best = Some((idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Single-canvas interactive Warp Marker lane mounted above the waveform when `warp.enabled == true`.
#[allow(clippy::too_many_arguments)]
fn render_audio_warp_marker_lane<H: DawHost>(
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
    let t = theme();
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
        .h(px(t.timeline.lane_h))
        .w_full()
        .bg(rgb(t.colors.bg_ruler))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(t.colors.border_faint))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.activate_panel(ActivePanel::ClipDetail, cx);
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
                    this.selection.warp_marker = None;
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
            if this.hover.warp_marker != next_hover {
                this.hover.warp_marker = next_hover;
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
                                t.clip_detail.warp_grid_beat
                            } else {
                                t.clip_detail.warp_grid_sub
                            };
                            let tick_col = rgba(if is_bar {
                                t.colors.grid_beat
                            } else {
                                t.colors.grid_sub
                            });
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox + gx), px(oy + h - tick_h)),
                                    size(px(t.stroke.thin), px(tick_h)),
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
                            t.text.caption,
                            t.colors.text_faint,
                            rgb(t.colors.text_faint).into(),
                            point(px(ox + t.space.s16), px(oy)),
                            h,
                            TextAlign::Left,
                            None,
                        );
                    }

                    let handle = t.timeline.handle_w;
                    let (stem, top) = (t.stroke.thick, t.space.s2);
                    for (idx, m) in markers.iter().enumerate() {
                        let mx = (m.beat as f32) * px_per_beat - scroll_x;
                        if mx < -12.0 || mx > w + 12.0 {
                            continue;
                        }
                        let is_sel = selected_marker == Some(idx);
                        let is_hov = hovered_marker == Some(idx);
                        let fill_col = if is_sel {
                            rgb(t.colors.warp)
                        } else if is_hov {
                            rgb(t.colors.hover)
                        } else {
                            rgb(t.colors.accent)
                        };
                        let handle_left = warp_marker_handle_left(mx, handle);
                        // Top rectangular handle + downward pointer tip (Ableton-style warp marker flag).
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + handle_left), px(oy + top)),
                                size(px(handle), px(handle)),
                            ),
                            fill_col,
                        ));
                        // Downward stem to bottom of lane aligned strictly at `mx`
                        let stem_left = if mx >= -1.0 && mx < 1.0 { 0.0 } else { mx - stem * 0.5 };
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + stem_left), px(oy + top + handle)),
                                size(px(stem), px((h - top - handle).max(2.0))),
                            ),
                            fill_col,
                        ));
                        if is_sel {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox + handle_left), px(oy)),
                                    size(px(handle), px(t.stroke.thick)),
                                ),
                                rgb(t.colors.bright),
                            ));
                        }
                    }
                },
            )
            .size_full(),
        )
}

/// The menu of the Warp Modes.
fn warp_mode_menu<H: DawHost>(
    menu: PopupMenu,
    entity: &WeakEntity<DawApp<H>>,
    track_id: TrackId,
    clip_id: ClipId,
    current: WarpMode,
) -> PopupMenu {
    let menu = menu.min_w(px(theme().menu.narrow_w));
    WarpMode::KIND_LABELS.iter().enumerate().fold(menu, |menu, (kind, &label)| {
        let entity = entity.clone();
        menu.item(PopupMenuItem::new(label).checked(current.kind_index() == kind).on_click(
            move |_, _w, cx| {
                let _ = entity.update(cx, |app, cx| {
                    let mode = WarpMode::default_for_kind(kind);
                    app.set_audio_clip_warp_mode(track_id, clip_id, mode, cx);
                });
            },
        ))
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        EditedClip, MAX_PITCH, PianoNoteHoverZone, hit_test_piano_roll_note, hit_test_selected_first,
        piano_roll_grid_cursor,
    };
    use daw_core::{ClipKind, MidiClip, MidiNote, NoteKey, Project};
    use daw_ui::theme;
    use gpui_kit::CursorStyle;

    /// A project with a clip of these notes on its first track.
    fn project_with(notes: Vec<MidiNote>) -> Project {
        let mut project = Project::new_default(48_000);
        let track = project.tracks[0].id;
        let midi = ClipKind::Midi(MidiClip::new(notes));
        let clip = project.add_clip(track, "Clip", 0.0, 4.0, midi).unwrap();
        project.selected_clip = Some((track, clip));
        project
    }

    fn active_clip(project: &Project) -> EditedClip<'_> {
        static NONE: BTreeSet<NoteKey> = BTreeSet::new();
        let (track_id, clip, midi) = project.edited_clips().next().unwrap();
        EditedClip {
            track_id,
            track: project.track(track_id).unwrap(),
            clip,
            midi,
            timeline: clip.timeline(project.bpm),
            offset: 0.0,
            is_active: true,
            selected: &NONE,
        }
    }

    fn row_center_y(pitch: u8) -> f32 {
        ((MAX_PITCH - pitch) as f32) * theme().piano_roll.row_h + theme().piano_roll.row_h * 0.5
    }

    #[test]
    fn hit_test_piano_roll_note_detects_left_body_and_right_edges() {
        let project = project_with(vec![MidiNote {
            pitch: 60,
            start_beat: 1.0,
            duration_beats: 1.0,
            velocity: 100,
            ..Default::default()
        }]);
        let clip = active_clip(&project);
        let px_per_beat = 64.0;
        let y = row_center_y(60);

        // Note spans x in [64.0, 128.0], edge_w = 6.0.
        assert_eq!(hit_test_piano_roll_note(&clip, 63.0, y, px_per_beat, 0.0), None);
        assert_eq!(
            hit_test_piano_roll_note(&clip, 65.0, y, px_per_beat, 0.0).map(|h| h.1),
            Some(PianoNoteHoverZone::ResizeLeft)
        );
        assert_eq!(
            hit_test_piano_roll_note(&clip, 96.0, y, px_per_beat, 0.0).map(|h| h.1),
            Some(PianoNoteHoverZone::Body)
        );
        assert_eq!(
            hit_test_piano_roll_note(&clip, 126.0, y, px_per_beat, 0.0).map(|h| h.1),
            Some(PianoNoteHoverZone::ResizeRight)
        );
        assert_eq!(hit_test_piano_roll_note(&clip, 129.0, y, px_per_beat, 0.0), None);
    }

    #[test]
    fn hit_test_narrow_note_preserves_left_body_and_right_zones() {
        // Duration 0.0625 * 64 = 4px, clamped to visual min width 10px -> edge_w = 3px.
        let project = project_with(vec![MidiNote {
            pitch: 64,
            start_beat: 1.0,
            duration_beats: 0.0625,
            velocity: 100,
            ..Default::default()
        }]);
        let clip = active_clip(&project);
        let px_per_beat = 64.0;
        let y = row_center_y(64);

        assert_eq!(
            hit_test_piano_roll_note(&clip, 65.0, y, px_per_beat, 0.0).map(|h| h.1),
            Some(PianoNoteHoverZone::ResizeLeft)
        );
        assert_eq!(
            hit_test_piano_roll_note(&clip, 69.0, y, px_per_beat, 0.0).map(|h| h.1),
            Some(PianoNoteHoverZone::Body)
        );
        assert_eq!(
            hit_test_piano_roll_note(&clip, 73.0, y, px_per_beat, 0.0).map(|h| h.1),
            Some(PianoNoteHoverZone::ResizeRight)
        );
    }

    #[test]
    fn hit_test_touching_adjacent_notes_resolves_right_and_left_edges() {
        let project = project_with(vec![
            MidiNote {
                pitch: 60,
                start_beat: 0.0,
                duration_beats: 1.0,
                velocity: 100,
                ..Default::default()
            },
            MidiNote {
                pitch: 60,
                start_beat: 1.0,
                duration_beats: 1.0,
                velocity: 100,
                ..Default::default()
            },
        ]);
        let clip = active_clip(&project);
        let px_per_beat = 64.0;
        let y = row_center_y(60);

        let left_hit = hit_test_piano_roll_note(&clip, 62.0, y, px_per_beat, 0.0).unwrap();
        assert_eq!(left_hit.0.index, 0);
        assert_eq!(left_hit.1, PianoNoteHoverZone::ResizeRight);

        let right_hit = hit_test_piano_roll_note(&clip, 66.0, y, px_per_beat, 0.0).unwrap();
        assert_eq!(right_hit.0.index, 1);
        assert_eq!(right_hit.1, PianoNoteHoverZone::ResizeLeft);
    }

    #[test]
    fn where_notes_overlap_the_selected_one_is_resized() {
        use PianoNoteHoverZone::{Body, ResizeLeft, ResizeRight};
        let note = |start, length| MidiNote {
            duration_beats: length,
            ..MidiNote::new(60, 100, start, 1.0)
        };
        // From 64 to 192, from 128 to 256, and from there to 320.
        let project = project_with(vec![note(1.0, 2.0), note(2.0, 2.0), note(4.0, 1.0)]);
        let clip = active_clip(&project);
        let hit = |x: f32, selected: &[usize]| {
            let selected = selected.iter().map(|&index| clip.key(index)).collect();
            let clips = [EditedClip { selected: &selected, ..clip }];
            hit_test_selected_first(&clips, x, row_center_y(60), 64.0, 0.0)
                .map(|(key, zone)| (key.index, zone))
        };
        // The end of the first is under the second.
        assert_eq!(hit(190.0, &[]), Some((1, Body)));
        assert_eq!(hit(190.0, &[0]), Some((0, ResizeRight)));
        // Only its edges are in front, so that the other one can still be selected.
        assert_eq!(hit(180.0, &[0]), Some((1, Body)));
        assert_eq!(hit(194.0, &[0]), Some((1, Body)));
        // Where two notes meet, the edge of the selected one reaches over the other.
        assert_eq!(hit(258.0, &[]), Some((2, ResizeLeft)));
        assert_eq!(hit(258.0, &[1]), Some((1, ResizeRight)));
        assert_eq!(hit(254.0, &[2]), Some((2, ResizeLeft)));
        assert_eq!(hit(258.0, &[1, 2]), Some((2, ResizeLeft)));
        assert_eq!(hit(270.0, &[1]), Some((2, Body)));
        // There is nothing to resize beside a note.
        assert_eq!(hit(322.0, &[2]), None);
    }

    #[test]
    fn piano_roll_grid_cursor_shows_resize_cursor_with_and_without_draw_mode() {
        for draw_mode in [false, true] {
            for (zone, cursor) in [
                (PianoNoteHoverZone::ResizeLeft, CursorStyle::ResizeLeftRight),
                (PianoNoteHoverZone::ResizeRight, CursorStyle::ResizeLeftRight),
                (PianoNoteHoverZone::Body, CursorStyle::OpenHand),
            ] {
                assert_eq!(piano_roll_grid_cursor(Some(zone), draw_mode), Some(cursor));
            }
        }

        // Empty space depends on draw mode.
        assert_eq!(piano_roll_grid_cursor(None, false), None);
        assert_eq!(piano_roll_grid_cursor(None, true), Some(CursorStyle::Crosshair));
    }

    #[test]
    fn hit_test_midi_lane_marker_disambiguates_stacked_chord_notes_by_y() {
        use super::{MidiLaneKind, hit_test_midi_lane_marker, midi_lane_y_for_norm};

        let project = project_with(vec![
            MidiNote {
                pitch: 60,
                start_beat: 1.0,
                duration_beats: 0.5,
                velocity: 40,
                probability: 0.25,
                ..Default::default()
            },
            MidiNote {
                pitch: 64,
                start_beat: 1.0,
                duration_beats: 0.5,
                velocity: 115,
                probability: 0.90,
                ..Default::default()
            },
        ]);
        let clip = active_clip(&project);
        let lane_h = 76.0;
        let px_per_beat = 64.0;
        let x = 64.0; // beat 1.0

        let y_low_vel = midi_lane_y_for_norm(40.0 / 127.0, lane_h);
        let y_high_vel = midi_lane_y_for_norm(115.0 / 127.0, lane_h);
        assert_eq!(
            hit_test_midi_lane_marker(
                &clip,
                MidiLaneKind::Velocity,
                x,
                y_low_vel,
                lane_h,
                px_per_beat,
                0.0,
            ),
            Some(0)
        );
        assert_eq!(
            hit_test_midi_lane_marker(
                &clip,
                MidiLaneKind::Velocity,
                x,
                y_high_vel,
                lane_h,
                px_per_beat,
                0.0,
            ),
            Some(1)
        );

        let y_low_prob = midi_lane_y_for_norm(0.25, lane_h);
        let y_high_prob = midi_lane_y_for_norm(0.90, lane_h);
        assert_eq!(
            hit_test_midi_lane_marker(
                &clip,
                MidiLaneKind::Probability,
                x,
                y_low_prob,
                lane_h,
                px_per_beat,
                0.0,
            ),
            Some(0)
        );
        assert_eq!(
            hit_test_midi_lane_marker(
                &clip,
                MidiLaneKind::Probability,
                x,
                y_high_prob,
                lane_h,
                px_per_beat,
                0.0,
            ),
            Some(1)
        );
        // The stem reaches the bottom edge of the lane
        assert_eq!(
            hit_test_midi_lane_marker(
                &clip,
                MidiLaneKind::Velocity,
                x,
                lane_h,
                lane_h,
                px_per_beat,
                0.0,
            ),
            Some(0)
        );
        // Far horizontally -> miss
        assert_eq!(
            hit_test_midi_lane_marker(
                &clip,
                MidiLaneKind::Velocity,
                x + 30.0,
                y_low_vel,
                lane_h,
                px_per_beat,
                0.0,
            ),
            None
        );
    }
}
