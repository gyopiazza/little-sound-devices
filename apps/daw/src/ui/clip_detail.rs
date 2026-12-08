//! Resizable Clip Detail Panel (located directly above the Mixer):
//! - Audio clips: high-resolution bipolar waveform canvas with beat grid,
//!   vertical loop repeat lines, and live playhead.
//! - MIDI clips: interactive editable piano roll with left keyboard,
//!   click-to-add notes, drag-to-move (pitch & time), drag right edge to resize,
//!   right-click (or Delete/Backspace) to remove, snap grid, and looped ghost repeats.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{
    AudioClip, Clip, ClipKind, MidiClip, MidiNote, PluginHost, TrackColor, TrackId,
    samples_to_beats,
};
use daw_ui::{TogglePill, track_rgb};
use gpui_kit::{prelude::FluentBuilder, *};

use crate::app::{DawApp, DragState};
use crate::ui::widgets::PALETTE;

pub const PIANO_KEY_W: f32 = 44.0;
pub const PIANO_ROW_H: f32 = 14.0;
pub const MIN_PITCH: u8 = 24; // C1
pub const MAX_PITCH: u8 = 96; // C7
const RULER_H: f32 = 20.0;

#[inline]
fn is_black_key(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

fn note_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let octave = (pitch as i32 / 12) - 1;
    let name = NAMES[(pitch % 12) as usize];
    format!("{name}{octave}")
}

pub fn render_clip_detail_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let selected = app
        .project
        .selected_clip
        .and_then(|(tid, cid)| app.project.clip(tid, cid).map(|c| (tid, c.clone())));

    let Some((track_id, clip)) = selected else {
        return div()
            .id("daw-clip-detail-panel")
            .size_full()
            .bg(rgb(p.bg_dark))
            .flex()
            .flex_col()
            .overflow_hidden()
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
                            .text_color(rgb(p.text_muted))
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

    let sr = app.transport.sample_rate.max(1) as f64;
    let bpm = app.project.bpm.max(1.0);
    let current_beat = samples_to_beats(app.transport.sample_position, sr, bpm);
    let rel_playhead_beat = if current_beat >= clip.start_beat
        && current_beat <= clip.start_beat + clip.length_beats
    {
        Some(current_beat - clip.start_beat)
    } else {
        None
    };

    let px_per_beat = app.detail_px_per_beat;
    let snap_beats = app.detail_snap_beats;
    let selected_note_idx = app.selected_note_idx;
    let is_midi = matches!(clip.kind, ClipKind::Midi(_));

    let loop_info = if clip.length_beats > clip.loop_length_beats + 0.01 {
        format!(
            "Loop: {:.2}b · Total: {:.2}b",
            clip.loop_length_beats, clip.length_beats
        )
    } else {
        format!("Length: {:.2}b", clip.length_beats)
    };

    let header = render_detail_header(&clip, is_midi, &loop_info, snap_beats, px_per_beat, cx);

    let body = match &clip.kind {
        ClipKind::Audio(audio) => render_audio_waveform_detail(
            &clip,
            audio,
            px_per_beat,
            rel_playhead_beat,
        )
        .into_any_element(),
        ClipKind::Midi(midi) => render_midi_piano_roll(
            track_id,
            &clip,
            midi,
            px_per_beat,
            snap_beats,
            selected_note_idx,
            rel_playhead_beat,
            &app.piano_roll_scroll,
            cx,
        )
        .into_any_element(),
    };

    div()
        .id("daw-clip-detail-panel")
        .size_full()
        .bg(rgb(p.bg_dark))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(body)
        .into_any_element()
}

fn render_detail_header<H: PluginHost + Send + Sync + 'static>(
    clip: &Clip,
    is_midi: bool,
    loop_info: &str,
    snap_beats: f64,
    px_per_beat: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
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
        // Right: Snap grid (MIDI only) + Zoom controls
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
                            .child("Click: add · Drag: move/resize · Right-click: delete"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .pr(px(3.0))
                                    .text_size(px(9.5))
                                    .text_color(rgb(p.text_muted))
                                    .child("Grid"),
                            )
                            .child(
                                TogglePill::new(
                                    "detail-snap-4",
                                    "1/4",
                                    (snap_beats - 1.0).abs() < 1e-4,
                                )
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .height(16.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_detail_snap(1.0, cx);
                                })),
                            )
                            .child(
                                TogglePill::new(
                                    "detail-snap-8",
                                    "1/8",
                                    (snap_beats - 0.5).abs() < 1e-4,
                                )
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .height(16.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_detail_snap(0.5, cx);
                                })),
                            )
                            .child(
                                TogglePill::new(
                                    "detail-snap-16",
                                    "1/16",
                                    (snap_beats - 0.25).abs() < 1e-4,
                                )
                                .active_bg(p.accent)
                                .inactive_bg(p.bg_surface)
                                .height(16.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_detail_snap(0.25, cx);
                                })),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            TogglePill::new("detail-zoom-out", "-", false)
                                .inactive_bg(p.bg_surface)
                                .width(18.0)
                                .height(16.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.detail_zoom_out(cx);
                                })),
                        )
                        .child(
                            div()
                                .px(px(4.0))
                                .text_size(px(9.5))
                                .text_color(rgb(p.text_muted))
                                .child(format!("{:.0}px", px_per_beat)),
                        )
                        .child(
                            TogglePill::new("detail-zoom-in", "+", false)
                                .inactive_bg(p.bg_surface)
                                .width(18.0)
                                .height(16.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.detail_zoom_in(cx);
                                })),
                        ),
                ),
        )
}

fn render_audio_waveform_detail(
    clip: &Clip,
    audio: &AudioClip,
    px_per_beat: f32,
    rel_playhead_beat: Option<f64>,
) -> impl IntoElement {
    let p = PALETTE;
    let length_beats = clip.length_beats.max(0.25);
    let loop_beats = clip.loop_length_beats.max(0.25);
    let total_w = ((length_beats as f32) * px_per_beat).max(400.0);
    let loop_w = ((loop_beats as f32) * px_per_beat).max(8.0);
    let total_beats = length_beats.ceil() as usize;
    let peaks = audio.buffer.peaks.clone();
    let clip_color = clip.color;
    let playhead_x = rel_playhead_beat.map(|b| (b as f32) * px_per_beat);

    // Beat ruler ticks
    let mut ruler_ticks = Vec::with_capacity(total_beats + 1);
    for b in 0..=total_beats {
        let x = (b as f32) * px_per_beat;
        let bar = b / 4 + 1;
        let beat_in_bar = b % 4 + 1;
        ruler_ticks.push((x, beat_in_bar == 1, format!("{bar}.{beat_in_bar}")));
    }

    div()
        .id("clip-detail-audio-scroll")
        .flex_1()
        .w_full()
        .overflow_x_scroll()
        .bg(rgb(0x16181C))
        .child(
            div()
                .w(px(total_w))
                .h_full()
                .flex()
                .flex_col()
                // Top beat ruler
                .child(
                    div()
                        .flex_none()
                        .relative()
                        .h(px(RULER_H))
                        .w_full()
                        .bg(rgb(p.bg_dark))
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .children(ruler_ticks.into_iter().map(|(x, is_bar, label)| {
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px(x))
                                .pl(px(3.0))
                                .border_l_1()
                                .border_color(if is_bar {
                                    rgb(p.border_strong)
                                } else {
                                    rgb(0x2B2E35)
                                })
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(9.0))
                                        .text_color(if is_bar {
                                            rgb(p.text_primary)
                                        } else {
                                            rgb(p.text_muted)
                                        })
                                        .child(label),
                                )
                        })),
                )
                // High-resolution GPU-batched bipolar waveform canvas
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .relative()
                        .child(
                            canvas(
                                |bounds, _window, _cx| bounds,
                                move |bounds, _prepaint, window, _cx| {
                                    paint_audio_waveform(
                                        bounds,
                                        &peaks,
                                        clip_color,
                                        px_per_beat,
                                        loop_w,
                                        length_beats,
                                        playhead_x,
                                        window,
                                    );
                                },
                            )
                            .size_full(),
                        ),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn paint_audio_waveform(
    bounds: Bounds<Pixels>,
    peaks: &[(f32, f32)],
    clip_color: TrackColor,
    px_per_beat: f32,
    loop_w: f32,
    length_beats: f64,
    playhead_x: Option<f32>,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let mid_y = oy + h * 0.5;
    let half_h = (h * 0.5 - 6.0).max(4.0);

    // Beat/bar grid lines
    let total_beats = length_beats.ceil() as usize;
    for b in 0..=total_beats {
        let gx = (b as f32) * px_per_beat;
        if gx > w {
            break;
        }
        let color = if b % 4 == 0 {
            rgb(0x2E323A)
        } else {
            rgb(0x22252C)
        };
        window.paint_quad(fill(
            Bounds::new(point(px(ox + gx), px(oy)), size(px(1.0), px(h))),
            color,
        ));
    }

    // Center zero line
    window.paint_quad(fill(
        Bounds::new(point(px(ox), px(mid_y)), size(px(w), px(1.0))),
        rgb(0x30343D),
    ));

    // Bipolar waveform columns (2px step, tiled across loop_w)
    if !peaks.is_empty() {
        let wave_color = track_rgb(clip_color);
        let clip_px = ((length_beats as f32) * px_per_beat).min(w);
        let col_step = 2.0f32;
        let peak_len = peaks.len();
        let mut x = 0.0f32;
        while x < clip_px {
            let x_in_loop = x % loop_w;
            let frac0 = (x_in_loop / loop_w).clamp(0.0, 1.0);
            let frac1 = ((x_in_loop + col_step) / loop_w).clamp(0.0, 1.0);
            let i0 = (frac0 * peak_len as f32) as usize;
            let i1 = ((frac1 * peak_len as f32).ceil() as usize)
                .max(i0 + 1)
                .min(peak_len);

            let mut min_v = 0.0f32;
            let mut max_v = 0.0f32;
            for &(mn, mx) in &peaks[i0.min(peak_len - 1)..i1] {
                if mn < min_v {
                    min_v = mn;
                }
                if mx > max_v {
                    max_v = mx;
                }
            }
            let top_y = mid_y - max_v.clamp(0.0, 1.0) * half_h;
            let bot_y = mid_y - min_v.clamp(-1.0, 0.0) * half_h;
            let bar_h = (bot_y - top_y).max(1.5);

            window.paint_quad(fill(
                Bounds::new(point(px(ox + x), px(top_y)), size(px(1.5), px(bar_h))),
                wave_color,
            ));
            x += col_step;
        }
    }

    // Vertical loop repeat divider lines
    let mut rx = loop_w;
    while rx < w - 1.0 {
        window.paint_quad(fill(
            Bounds::new(point(px(ox + rx), px(oy)), size(px(1.5), px(h))),
            rgba(0xFFFFFF99),
        ));
        rx += loop_w;
    }

    // Live playhead
    if let Some(px_pos) = playhead_x {
        if px_pos >= 0.0 && px_pos <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + px_pos), px(oy)), size(px(1.5), px(h))),
                rgb(PALETTE.accent),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_midi_piano_roll<H: PluginHost + Send + Sync + 'static>(
    track_id: TrackId,
    clip: &Clip,
    midi: &MidiClip,
    px_per_beat: f32,
    snap_beats: f64,
    selected_note_idx: Option<usize>,
    rel_playhead_beat: Option<f64>,
    vscroll_handle: &ScrollHandle,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let clip_id = clip.id;
    let clip_color = clip.color;
    let length_beats = clip.length_beats.max(0.25);
    let loop_beats = clip.loop_length_beats.max(0.25);
    let total_rows = (MAX_PITCH - MIN_PITCH) as usize + 1;
    let total_h = (total_rows as f32) * PIANO_ROW_H;
    let grid_w = ((length_beats as f32) * px_per_beat).max(520.0);
    let loop_w = ((loop_beats as f32) * px_per_beat).max(16.0);
    let playhead_x = rel_playhead_beat.map(|b| (b as f32) * px_per_beat);

    // Track exact painted bounds of the piano roll grid so click-to-add coordinates
    // remain 100% accurate under any scroll offset or resizable split height.
    let grid_bounds: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
    let grid_bounds_paint = grid_bounds.clone();
    let grid_bounds_click = grid_bounds;

    // Left vertical piano keys (high pitch -> low pitch)
    let key_rows: Vec<_> = (MIN_PITCH..=MAX_PITCH)
        .rev()
        .map(|pitch| {
            let black = is_black_key(pitch);
            let is_c = pitch % 12 == 0;
            div()
                .flex_none()
                .w(px(PIANO_KEY_W))
                .h(px(PIANO_ROW_H))
                .px(px(4.0))
                .bg(if black {
                    rgb(0x181A1F)
                } else {
                    rgb(0x2F333C)
                })
                .border_b_1()
                .border_color(if is_c {
                    rgb(0x4A505C)
                } else {
                    rgb(0x22252C)
                })
                .border_r_1()
                .flex()
                .items_center()
                .justify_end()
                .when(is_c, |el| {
                    el.child(
                        div()
                            .text_size(px(8.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text_primary))
                            .child(note_name(pitch)),
                    )
                })
        })
        .collect();

    // Primary editable notes (in [0..loop_beats))
    let mut note_els = Vec::with_capacity(midi.notes.len());
    for (idx, note) in midi.notes.iter().copied().enumerate() {
        if note.pitch < MIN_PITCH || note.pitch > MAX_PITCH {
            continue;
        }
        let is_sel = selected_note_idx == Some(idx);
        let x = (note.start_beat as f32) * px_per_beat;
        let w = ((note.duration_beats as f32) * px_per_beat).max(10.0);
        let row = (MAX_PITCH - note.pitch) as f32;
        let y = row * PIANO_ROW_H + 1.0;

        note_els.push(
            div()
                .id(("pr-note", clip_id.0 * 10_000 + idx as u64))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(PIANO_ROW_H - 2.0))
                .rounded(px(2.0))
                .bg(track_rgb(clip_color))
                .border_1()
                .border_color(if is_sel {
                    rgb(0xFFFFFF)
                } else {
                    rgb(0x141619)
                })
                .cursor_grab()
                .overflow_hidden()
                .flex()
                .items_center()
                .pl(px(3.0))
                // Left-click drag moves note (pitch & start_beat)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.selected_note_idx = Some(idx);
                        this.drag_state = Some(DragState::MoveMidiNote {
                            track_id,
                            clip_id,
                            note_idx: idx,
                            orig_pitch: note.pitch,
                            orig_start_beat: note.start_beat,
                            orig_duration_beats: note.duration_beats,
                            start_x: ev.position.x,
                            start_y: ev.position.y,
                        });
                        cx.notify();
                    }),
                )
                // Right-click deletes note immediately
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.delete_midi_note(track_id, clip_id, idx, cx);
                    }),
                )
                .when(w >= 26.0, |el| {
                    el.child(
                        div()
                            .text_size(px(8.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.bg_dark))
                            .child(note_name(note.pitch)),
                    )
                })
                // Right-edge duration resize handle
                .child(
                    div()
                        .id(("pr-note-resize", clip_id.0 * 10_000 + idx as u64))
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(px(6.0))
                        .cursor_ew_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                this.selected_note_idx = Some(idx);
                                this.drag_state = Some(DragState::ResizeMidiNote {
                                    track_id,
                                    clip_id,
                                    note_idx: idx,
                                    orig_pitch: note.pitch,
                                    orig_start_beat: note.start_beat,
                                    orig_duration_beats: note.duration_beats,
                                    start_x: ev.position.x,
                                });
                                cx.notify();
                            }),
                        ),
                ),
        );
    }

    // Dimmed ghost copies for looped repetitions (tile_idx >= 1)
    let repeat_count = ((length_beats / loop_beats).ceil() as usize).clamp(1, 32);
    let mut ghost_els = Vec::new();
    for tile_idx in 1..repeat_count {
        let tile_left = (tile_idx as f32) * loop_w;
        if tile_left >= grid_w {
            break;
        }
        for note in &midi.notes {
            if note.pitch < MIN_PITCH || note.pitch > MAX_PITCH || note.start_beat >= loop_beats {
                continue;
            }
            let end_b = (note.start_beat + note.duration_beats).min(loop_beats);
            let x = tile_left + (note.start_beat as f32) * px_per_beat;
            let w = (((end_b - note.start_beat) as f32) * px_per_beat).max(6.0);
            let row = (MAX_PITCH - note.pitch) as f32;
            let y = row * PIANO_ROW_H + 1.0;
            ghost_els.push(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(PIANO_ROW_H - 2.0))
                    .rounded(px(2.0))
                    .bg(track_rgb(clip_color))
                    .opacity(0.38),
            );
        }
    }

    div()
        .id("clip-detail-piano-roll-vscroll")
        .track_scroll(vscroll_handle)
        .flex_1()
        .w_full()
        .overflow_y_scroll()
        .bg(rgb(0x181A1F))
        .child(
            div()
                .w_full()
                .h(px(total_h))
                .flex()
                .flex_row()
                // Left piano keys column
                .child(
                    div()
                        .flex_none()
                        .w(px(PIANO_KEY_W))
                        .h(px(total_h))
                        .flex()
                        .flex_col()
                        .children(key_rows),
                )
                // Right horizontally scrollable note grid
                .child(
                    div()
                        .id("clip-detail-piano-roll-hscroll")
                        .flex_1()
                        .h(px(total_h))
                        .overflow_x_scroll()
                        .child(
                            div()
                                .id("clip-detail-piano-roll-grid")
                                .relative()
                                .w(px(grid_w))
                                .h(px(total_h))
                                .cursor_crosshair()
                                // Click on empty grid cell adds a note at (snapped beat, pitch)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        let b = grid_bounds_click.get();
                                        let lx = f32::from(ev.position.x - b.origin.x).max(0.0);
                                        let ly = f32::from(ev.position.y - b.origin.y).max(0.0);
                                        let raw_beat = (lx / px_per_beat.max(1.0)) as f64;
                                        let mut snapped_beat =
                                            (raw_beat / snap_beats).floor() * snap_beats;
                                        if snapped_beat >= loop_beats {
                                            snapped_beat %= loop_beats;
                                        }
                                        let row_idx = (ly / PIANO_ROW_H).floor() as i32;
                                        let pitch = (MAX_PITCH as i32 - row_idx)
                                            .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                                            as u8;
                                        this.add_midi_note(
                                            track_id,
                                            clip_id,
                                            MidiNote {
                                                pitch,
                                                velocity: 100,
                                                start_beat: snapped_beat,
                                                duration_beats: snap_beats.max(0.25),
                                            },
                                            cx,
                                        );
                                    }),
                                )
                                // Background grid canvas (rows, beat lines, loop lines, playhead)
                                .child(
                                    canvas(
                                        |bounds, _window, _cx| bounds,
                                        move |bounds, _prepaint, window, _cx| {
                                            grid_bounds_paint.set(bounds);
                                            paint_piano_roll_grid(
                                                bounds,
                                                px_per_beat,
                                                snap_beats,
                                                loop_w,
                                                length_beats,
                                                playhead_x,
                                                window,
                                            );
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                                // Looped ghost notes
                                .children(ghost_els)
                                // Primary editable notes
                                .children(note_els),
                        ),
                ),
        )
}

fn paint_piano_roll_grid(
    bounds: Bounds<Pixels>,
    px_per_beat: f32,
    snap_beats: f64,
    loop_w: f32,
    length_beats: f64,
    playhead_x: Option<f32>,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);

    // Horizontal pitch row bands
    for (row_idx, pitch) in (MIN_PITCH..=MAX_PITCH).rev().enumerate() {
        let ry = oy + (row_idx as f32) * PIANO_ROW_H;
        let row_bg = if is_black_key(pitch) {
            rgb(0x1B1E24)
        } else {
            rgb(0x21242B)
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

    // Vertical grid lines (snap subdivisions, beats, bars)
    let step_beats = snap_beats.max(0.25);
    let max_beats = (w / px_per_beat.max(1.0)) as f64;
    let total_steps = (max_beats / step_beats).ceil() as usize;
    for s in 0..=total_steps {
        let beat = (s as f64) * step_beats;
        let gx = (beat as f32) * px_per_beat;
        if gx > w {
            break;
        }
        let is_bar = (beat % 4.0).abs() < 1e-4;
        let is_beat = (beat.fract()).abs() < 1e-4;
        let color = if is_bar {
            rgb(0x3D424E)
        } else if is_beat {
            rgb(0x2D313B)
        } else {
            rgb(0x242830)
        };
        window.paint_quad(fill(
            Bounds::new(point(px(ox + gx), px(oy)), size(px(1.0), px(h))),
            color,
        ));
    }

    // Vertical loop repeat divider lines
    let clip_end_x = ((length_beats as f32) * px_per_beat).min(w);
    let mut rx = loop_w;
    while rx < clip_end_x - 1.0 {
        window.paint_quad(fill(
            Bounds::new(point(px(ox + rx), px(oy)), size(px(1.5), px(h))),
            rgba(0xFFFFFF99),
        ));
        rx += loop_w;
    }

    // Live playhead
    if let Some(px_pos) = playhead_x {
        if px_pos >= 0.0 && px_pos <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + px_pos), px(oy)), size(px(1.5), px(h))),
                rgb(PALETTE.accent),
            ));
        }
    }
}
