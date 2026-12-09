//! Resizable Clip Detail Panel (located directly above the Mixer):
//! - Audio clips: high-resolution bipolar waveform canvas with beat grid,
//!   vertical loop repeat lines, live playhead, progressive zoom, and pan.
//! - MIDI clips: interactive editable piano roll with left keyboard,
//!   click-to-add notes, drag-to-move (pitch & time), drag right edge to resize,
//!   right-click (or Delete/Backspace) to remove, snap grid, looped ghost repeats,
//!   progressive zoom (`+`/`-` or `Ctrl/Cmd + scroll`), and pan (`Ctrl+Alt` / `Cmd+Option + drag`).

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use daw_core::{AudioClip, Clip, ClipKind, MidiClip, PluginHost, TrackColor, TrackId};
use daw_ui::{SnapGridSelector, TogglePill, is_pan_mod, track_rgb};
use gpui_kit::{prelude::FluentBuilder, *};

use crate::app::{ActivePanel, DawApp, DragState};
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

    let current_beat = app.current_playhead_beat();
    let rel_playhead_beat = if current_beat >= clip.start_beat
        && current_beat <= clip.start_beat + clip.length_beats
    {
        Some(current_beat - clip.start_beat)
    } else {
        None
    };

    let px_per_beat = app.detail_view.px_per_beat;
    let scroll_x = app.detail_view.scroll_x;
    let view_w = app.detail_view.width();
    let snap_beats = app.detail_snap_beats;
    let draw_mode = app.piano_roll_draw_mode;
    let bpm = app.project.bpm.max(1.0);
    let selected_note_indices = &app.selected_note_indices;
    let is_midi = matches!(clip.kind, ClipKind::Midi(_));
    let clip_time_sel = app
        .time_selection
        .filter(|s| s.track_id == track_id)
        .map(|s| {
            let s0 = (s.start() - clip.start_beat).clamp(0.0, clip.length_beats);
            let s1 = (s.end() - clip.start_beat).clamp(0.0, clip.length_beats);
            (s0, s1, s.is_range())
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
        &clip,
        is_midi,
        draw_mode,
        &loop_info,
        snap_beats,
        px_per_beat,
        cx,
    );

    let body = match &clip.kind {
        ClipKind::Audio(audio) => render_audio_waveform_detail(
            track_id,
            &clip,
            audio,
            bpm,
            px_per_beat,
            scroll_x,
            view_w,
            rel_playhead_beat,
            clip_time_sel,
            view_bounds_cell,
            cx,
        )
        .into_any_element(),
        ClipKind::Midi(midi) => render_midi_piano_roll(
            track_id,
            &clip,
            midi,
            px_per_beat,
            scroll_x,
            view_w,
            snap_beats,
            draw_mode,
            audition_pitch,
            selected_note_indices,
            rel_playhead_beat,
            clip_time_sel,
            marquee_rect,
            &app.detail_view.vscroll,
            view_bounds_cell,
            app.detail_vscroll_bounds.clone(),
            app.detail_grid_bounds.clone(),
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
        .when(is_panning, |el| el.cursor_grabbing())
        .when(is_scrubbing, |el| el.cursor_ew_resize())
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
    snap_beats: f64,
    px_per_beat: f32,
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
                        TogglePill::new("detail-write-mode", "Write", draw_mode)
                            .active_bg(p.accent)
                            .inactive_bg(p.bg_surface)
                            .height(16.0)
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.toggle_piano_roll_draw_mode(cx);
                            })),
                    )
                })
                .child(
                    SnapGridSelector::new("detail-snap", snap_beats).on_select(
                        move |beats, _w, cx| {
                            let _ = app_snap.update(cx, |this, cx| {
                                this.set_detail_snap(beats, cx);
                            });
                        },
                    ),
                )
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
                                    this.active_panel = ActivePanel::ClipDetail;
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
                                    this.active_panel = ActivePanel::ClipDetail;
                                    this.detail_zoom_in(cx);
                                })),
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
    scroll_x: f32,
    view_w: f32,
    rel_playhead_beat: Option<f64>,
    clip_time_sel: Option<(f64, f64, bool)>,
    view_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let clip_start_beat = clip.start_beat;
    let length_beats = clip.length_beats.max(0.25);
    let loop_beats = clip.loop_length_beats.max(0.25);
    let loop_w = ((loop_beats as f32) * px_per_beat).max(8.0);
    let peaks = audio.buffer.peaks.clone();
    let buf_dur = audio.buffer.duration_secs().max(1e-6);
    let loop_secs = loop_beats * 60.0 / bpm.max(1.0);
    let peak_start_frac = (audio.offset_secs / buf_dur).clamp(0.0, 1.0) as f32;
    let peak_end_frac = ((audio.offset_secs + loop_secs) / buf_dur)
        .clamp(peak_start_frac as f64, 1.0) as f32;
    let clip_color = clip.color;
    let playhead_x = rel_playhead_beat.map(|b| (b as f32) * px_per_beat - scroll_x);

    // Compute visible beat ticks for the ruler (skipping ticks if zoomed far out)
    let mut beat_step = 1usize;
    while (beat_step as f32) * px_per_beat < 32.0 {
        beat_step *= 2;
    }
    let first_beat = ((scroll_x / px_per_beat).floor().max(0.0) as usize / beat_step) * beat_step;
    let visible_beats = ((view_w + 160.0) / px_per_beat).ceil() as usize + beat_step;
    let end_beat = first_beat + visible_beats;

    let mut ruler_ticks = Vec::new();
    let mut b = first_beat;
    while b <= end_beat {
        let x = (b as f32) * px_per_beat - scroll_x;
        let bar = b / 4 + 1;
        let beat_in_bar = b % 4 + 1;
        ruler_ticks.push((x, beat_in_bar == 1, format!("{bar}.{beat_in_bar}")));
        b += beat_step;
    }

    div()
        .id("clip-detail-audio-view")
        .flex_1()
        .w_full()
        .overflow_hidden()
        .bg(rgb(0x16181C))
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
        // Top beat ruler (click & drag to scrub playhead within clip)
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
                        this.start_scrub(ActivePanel::ClipDetail, clip_start_beat, ev.position.x, cx);
                    }),
                )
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
                }))
                .when_some(playhead_x.filter(|&x| x >= -4.0), |el, px_pos| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(px_pos))
                            .w(px(2.0))
                            .bg(rgb(p.accent)),
                    )
                }),
        )
        // High-resolution GPU-batched bipolar waveform canvas (click sets highlight line; drag selects range)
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
                            clip_start_beat,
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
                            paint_audio_waveform(
                                bounds,
                                &peaks,
                                peak_start_frac,
                                peak_end_frac,
                                clip_color,
                                px_per_beat,
                                scroll_x,
                                loop_w,
                                length_beats,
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

#[allow(clippy::too_many_arguments)]
fn paint_audio_waveform(
    bounds: Bounds<Pixels>,
    peaks: &[(f32, f32)],
    peak_start_frac: f32,
    peak_end_frac: f32,
    clip_color: TrackColor,
    px_per_beat: f32,
    scroll_x: f32,
    loop_w: f32,
    length_beats: f64,
    playhead_x: Option<f32>,
    clip_time_sel: Option<(f64, f64, bool)>,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let mid_y = oy + h * 0.5;
    let half_h = (h * 0.5 - 6.0).max(4.0);

    // Beat/bar grid lines
    let first_beat = (scroll_x / px_per_beat).floor().max(0.0) as usize;
    let last_beat = ((scroll_x + w) / px_per_beat).ceil() as usize;
    for b in first_beat..=last_beat {
        let gx = (b as f32) * px_per_beat - scroll_x;
        if gx < 0.0 || gx > w {
            continue;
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

    // Bipolar waveform columns (2px step aligned in content space so continuous
    // auto-follow scrolling has zero 1px shimmer, tiled across loop_w)
    let clip_px = (length_beats as f32) * px_per_beat;
    let peak_span = (peak_end_frac - peak_start_frac).max(0.0);
    if !peaks.is_empty() && peak_span > 1e-6 && scroll_x < clip_px {
        let wave_color = track_rgb(clip_color);
        let col_step = 2.0f32;
        let peak_len = peaks.len();
        let vis_end_tx = clip_px.min(scroll_x + w);
        let first_col = (scroll_x / col_step).floor().max(0.0);
        let mut tx = first_col * col_step;
        while tx < vis_end_tx {
            let sx = tx - scroll_x;
            if sx >= -col_step {
                let x_in_loop = tx % loop_w;
                let loop_f0 = (x_in_loop / loop_w).clamp(0.0, 1.0);
                let loop_f1 = ((x_in_loop + col_step) / loop_w).clamp(0.0, 1.0);
                let frac0 = (peak_start_frac + loop_f0 * peak_span).clamp(0.0, 1.0);
                let frac1 = (peak_start_frac + loop_f1 * peak_span).clamp(frac0, 1.0);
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
                    Bounds::new(point(px(ox + sx), px(top_y)), size(px(1.5), px(bar_h))),
                    wave_color,
                ));
            }
            tx += col_step;
        }
    }

    // Vertical loop repeat divider lines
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

    // Active thin snapped highlight line / time selection
    paint_time_selection_overlay(ox, oy, w, h, px_per_beat, scroll_x, clip_time_sel, window);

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
fn paint_time_selection_overlay(
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    px_per_beat: f32,
    scroll_x: f32,
    clip_time_sel: Option<(f64, f64, bool)>,
    window: &mut Window,
) {
    let Some((s0, s1, is_range)) = clip_time_sel else {
        return;
    };
    if is_range {
        let x0 = (s0 as f32) * px_per_beat - scroll_x;
        let x1 = (s1 as f32) * px_per_beat - scroll_x;
        let left = x0.max(0.0);
        let right = x1.min(w);
        if right > left {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + left), px(oy)), size(px(right - left), px(h))),
                rgba(0x7CB8FF38),
            ));
        }
        if x0 >= 0.0 && x0 <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + x0), px(oy)), size(px(1.5), px(h))),
                rgb(0xA8D4FF),
            ));
        }
        if x1 >= 0.0 && x1 <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + x1), px(oy)), size(px(1.5), px(h))),
                rgb(0xA8D4FF),
            ));
        }
    } else {
        let hx = (s0 as f32) * px_per_beat - scroll_x;
        if hx >= 0.0 && hx <= w {
            window.paint_quad(fill(
                Bounds::new(point(px(ox + hx), px(oy)), size(px(1.5), px(h))),
                rgb(0xFFFFFF),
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
    scroll_x: f32,
    view_w: f32,
    snap_beats: f64,
    draw_mode: bool,
    audition_pitch: Option<u8>,
    selected_note_indices: &BTreeSet<usize>,
    rel_playhead_beat: Option<f64>,
    clip_time_sel: Option<(f64, f64, bool)>,
    marquee_rect: Option<(f32, f32, f32, f32)>,
    vscroll_handle: &ScrollHandle,
    view_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    vscroll_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    grid_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let clip_id = clip.id;
    let clip_color = clip.color;
    let length_beats = clip.length_beats.max(0.25);
    let loop_beats = clip.loop_length_beats.max(0.25);
    let total_rows = (MAX_PITCH - MIN_PITCH) as usize + 1;
    let total_h = (total_rows as f32) * PIANO_ROW_H;
    let loop_w = ((loop_beats as f32) * px_per_beat).max(16.0);
    let playhead_x = rel_playhead_beat.map(|b| (b as f32) * px_per_beat - scroll_x);

    // Track exact painted bounds of the piano roll grid so click-to-add, marquee,
    // piano glissando, and zoom coordinates remain 100% accurate under any scroll offset.
    let grid_bounds_paint = grid_bounds_cell.clone();
    let grid_bounds_click = grid_bounds_cell;

    // Left vertical piano keys (high pitch -> low pitch; click & drag auditions MIDI notes)
    let key_rows: Vec<_> = (MIN_PITCH..=MAX_PITCH)
        .rev()
        .map(|pitch| {
            let black = is_black_key(pitch);
            let is_c = pitch % 12 == 0;
            let is_pressed = audition_pitch == Some(pitch);
            div()
                .id(("pr-key", pitch as u64))
                .flex_none()
                .w(px(PIANO_KEY_W))
                .h(px(PIANO_ROW_H))
                .px(px(4.0))
                .cursor_pointer()
                .bg(if is_pressed {
                    rgb(p.accent)
                } else if black {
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
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                            return;
                        }
                        this.start_piano_audition(track_id, pitch, cx);
                    }),
                )
                .when(is_c, |el| {
                    el.child(
                        div()
                            .text_size(px(8.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_pressed {
                                rgb(p.bg_dark)
                            } else {
                                rgb(p.text_primary)
                            })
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
        let is_sel = selected_note_indices.contains(&idx);
        let x = (note.start_beat as f32) * px_per_beat - scroll_x;
        let w = ((note.duration_beats as f32) * px_per_beat).max(10.0);
        if x + w < -20.0 || x > view_w + 40.0 {
            continue;
        }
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
                .when(is_sel, |el| el.border_2().border_color(rgb(0xFFFFFF)))
                .when(!is_sel, |el| el.border_1().border_color(rgb(0x141619)))
                .cursor_grab()
                .overflow_hidden()
                .flex()
                .items_center()
                .pl(px(3.0))
                // Left-click selects (Shift+Click toggles multi-select); drag moves selected notes
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::ClipDetail;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                            return;
                        }
                        if ev.modifiers.shift {
                            if this.selected_note_indices.contains(&idx) {
                                this.selected_note_indices.remove(&idx);
                            } else {
                                this.selected_note_indices.insert(idx);
                            }
                            cx.notify();
                            return;
                        }
                        if !this.selected_note_indices.contains(&idx) {
                            this.selected_note_indices.clear();
                            this.selected_note_indices.insert(idx);
                        }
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
                                pitch: note.pitch,
                                start_beat: note.start_beat,
                                note_indices: sel_indices,
                            },
                        );
                        this.drag_state = Some(DragState::MoveMidiNote {
                            track_id,
                            clip_id,
                            note_idx: idx,
                            orig_pitch: note.pitch,
                            orig_start_beat: note.start_beat,
                            orig_duration_beats: note.duration_beats,
                            start_x: ev.position.x,
                            start_y: ev.position.y,
                            has_dragged: false,
                        });
                        cx.notify();
                    }),
                )
                // Right-click deletes note immediately
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::ClipDetail;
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
                                this.active_panel = ActivePanel::ClipDetail;
                                if is_pan_mod(&ev.modifiers) {
                                    this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                                    return;
                                }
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
                                        pitch: note.pitch,
                                        start_beat: note.start_beat,
                                        note_indices: sel_indices,
                                    },
                                );
                                this.drag_state = Some(DragState::ResizeMidiNote {
                                    track_id,
                                    clip_id,
                                    note_idx: idx,
                                    orig_pitch: note.pitch,
                                    orig_start_beat: note.start_beat,
                                    orig_duration_beats: note.duration_beats,
                                    start_x: ev.position.x,
                                    has_dragged: false,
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
        let tile_left = (tile_idx as f32) * loop_w - scroll_x;
        if tile_left > view_w + 40.0 {
            break;
        }
        if tile_left + loop_w < -20.0 {
            continue;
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
                .track_scroll(vscroll_handle)
                .size_full()
                .overflow_y_scroll()
                .bg(rgb(0x181A1F))
                .child(
                    div()
                        .w_full()
                        .h(px(total_h))
                        .flex()
                        .flex_row()
                        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
                            this.handle_viewport_scroll(ActivePanel::ClipDetail, ev, cx);
                        }))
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
                // Right viewport-clipped note grid (scrolled horizontally via `detail_scroll_x`)
                .child(
                    div()
                        .id("clip-detail-piano-roll-grid")
                        .relative()
                        .flex_1()
                        .h(px(total_h))
                        .overflow_hidden()
                        .when(draw_mode, |el| el.cursor_crosshair())
                        // Default: marquee select (or click to place highlight line).
                        // Write mode (or Alt/Opt inversion): draw note and drag to stretch its length.
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                this.active_panel = ActivePanel::ClipDetail;
                                if is_pan_mod(&ev.modifiers) {
                                    cx.stop_propagation();
                                    this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                                    return;
                                }
                                let effective_write = this.piano_roll_draw_mode ^ ev.modifiers.alt;
                                if effective_write {
                                    let b = grid_bounds_click.get();
                                    let lx = f32::from(ev.position.x - b.origin.x).max(0.0)
                                        + this.detail_view.scroll_x;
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
                        // Background grid canvas (rows, beat lines, loop lines, highlight line, playhead)
                        .child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    view_bounds_cell.set(bounds);
                                    grid_bounds_paint.set(bounds);
                                    bounds
                                },
                                move |bounds, _prepaint, window, _cx| {
                                    paint_piano_roll_grid(
                                        bounds,
                                        px_per_beat,
                                        scroll_x,
                                        snap_beats,
                                        loop_w,
                                        length_beats,
                                        playhead_x,
                                        clip_time_sel,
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
                        .children(note_els)
                        // Active marquee selection rectangle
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
                ),
        ),
        )
}

#[allow(clippy::too_many_arguments)]
fn paint_piano_roll_grid(
    bounds: Bounds<Pixels>,
    px_per_beat: f32,
    scroll_x: f32,
    snap_beats: f64,
    loop_w: f32,
    length_beats: f64,
    playhead_x: Option<f32>,
    clip_time_sel: Option<(f64, f64, bool)>,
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
    let start_step = ((scroll_x / px_per_beat.max(1.0)) as f64 / step_beats)
        .floor()
        .max(0.0) as usize;
    let end_step = (((scroll_x + w) / px_per_beat.max(1.0)) as f64 / step_beats).ceil() as usize;
    for s in start_step..=end_step {
        let beat = (s as f64) * step_beats;
        let gx = (beat as f32) * px_per_beat - scroll_x;
        if gx < 0.0 || gx > w {
            continue;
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

    // Active thin snapped highlight line / time selection
    paint_time_selection_overlay(ox, oy, w, h, px_per_beat, scroll_x, clip_time_sel, window);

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
