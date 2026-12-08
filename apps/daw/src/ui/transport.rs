//! Fixed 38px top transport bar (Play/Stop, Rewind, BPM, Time Sig,
//! MM:SS.mmm + Bar.Beat.16th readouts, horizontal zoom, audio device readout).

use daw_core::{format_bars_beats, format_mm_ss_mmm, samples_to_beats};
use gpui_kit::{prelude::FluentBuilder, *};

use crate::app::{DawApp, DragState};
use crate::ui::widgets::*;

pub fn render_transport_bar(app: &DawApp, cx: &mut Context<DawApp>) -> impl IntoElement {
    let sr = app.transport.sample_rate.max(1) as f64;
    let secs = app.transport.sample_position as f64 / sr;
    let beats = samples_to_beats(app.transport.sample_position, sr, app.project.bpm);
    let time_mm_ss = format_mm_ss_mmm(secs);
    let bars_beats = format_bars_beats(beats, app.project.beats_per_bar);
    let is_playing = app.transport.is_playing;
    let bpm = app.project.bpm;

    div()
        .id("daw-transport-bar")
        .flex_none()
        .h(px(38.0))
        .w_full()
        .px(px(10.0))
        .bg(rgb(BG_DARK))
        .border_b_1()
        .border_color(rgb(BORDER))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        // Left cluster: Transport controls + BPM + Time Sig
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                // Rewind-to-start button (|<)
                .child(
                    div()
                        .id("btn-rewind")
                        .px(px(8.0))
                        .h(px(24.0))
                        .rounded(px(3.0))
                        .bg(rgb(BG_SURFACE))
                        .hover(|s| s.bg(rgb(BG_ELEVATED)))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(rgb(TEXT_PRIMARY))
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.stop_and_rewind(cx);
                        }))
                        .child("|<"),
                )
                // Play / Stop toggle button
                .child(
                    div()
                        .id("btn-play-stop")
                        .px(px(12.0))
                        .h(px(24.0))
                        .rounded(px(3.0))
                        .bg(if is_playing {
                            rgb(ACCENT)
                        } else {
                            rgb(BG_SURFACE)
                        })
                        .hover(|s| {
                            if is_playing {
                                s.bg(rgb(0xF0B569))
                            } else {
                                s.bg(rgb(BG_ELEVATED))
                            }
                        })
                        .border_1()
                        .border_color(if is_playing {
                            rgb(ACCENT)
                        } else {
                            rgb(BORDER)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if is_playing {
                            rgb(BG_DARK)
                        } else {
                            rgb(TEXT_PRIMARY)
                        })
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.toggle_play(cx);
                        }))
                        .child(if is_playing { "Stop" } else { "Play" }),
                )
                // Separator
                .child(div().w(px(1.0)).h(px(18.0)).bg(rgb(BORDER)))
                // BPM control (- / draggable readout / +)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id("btn-bpm-dec")
                                .w(px(20.0))
                                .h(px(24.0))
                                .rounded(px(3.0))
                                .bg(rgb(BG_SURFACE))
                                .hover(|s| s.bg(rgb(BG_ELEVATED)))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(rgb(TEXT_PRIMARY))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_bpm(this.project.bpm - 1.0, cx);
                                }))
                                .child("-"),
                        )
                        .child(
                            div()
                                .id("bpm-readout")
                                .px(px(8.0))
                                .h(px(24.0))
                                .rounded(px(3.0))
                                .bg(rgb(BG_PANEL))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_ns_resize()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(ACCENT))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.drag_state = Some(DragState::Bpm {
                                            start_bpm: bpm,
                                            start_y: ev.position.y,
                                        });
                                    }),
                                )
                                .child(format!("{bpm:.1} BPM")),
                        )
                        .child(
                            div()
                                .id("btn-bpm-inc")
                                .w(px(20.0))
                                .h(px(24.0))
                                .rounded(px(3.0))
                                .bg(rgb(BG_SURFACE))
                                .hover(|s| s.bg(rgb(BG_ELEVATED)))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(rgb(TEXT_PRIMARY))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_bpm(this.project.bpm + 1.0, cx);
                                }))
                                .child("+"),
                        ),
                )
                // Time signature badge
                .child(
                    div()
                        .px(px(7.0))
                        .h(px(24.0))
                        .rounded(px(3.0))
                        .bg(rgb(BG_PANEL))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .text_color(rgb(TEXT_MUTED))
                        .child(format!("{}/4", app.project.beats_per_bar)),
                ),
        )
        // Center cluster: Dual time display (MM:SS.mmm & Bar.Beat.16th)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .px(px(12.0))
                .h(px(26.0))
                .rounded(px(3.0))
                .bg(rgb(0x141619))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child(time_mm_ss),
                )
                .child(div().w(px(1.0)).h(px(14.0)).bg(rgb(BORDER)))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(ACCENT))
                        .child(bars_beats),
                ),
        )
        // Right cluster: Zoom + Audio device readout
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .when_some(app.status_message.clone(), |el, msg| {
                    el.child(
                        div()
                            .max_w(px(220.0))
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(rgb(ACCENT))
                            .child(msg),
                    )
                })
                // Zoom - / +
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id("btn-zoom-out")
                                .w(px(20.0))
                                .h(px(22.0))
                                .rounded(px(3.0))
                                .bg(rgb(BG_SURFACE))
                                .hover(|s| s.bg(rgb(BG_ELEVATED)))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(rgb(TEXT_PRIMARY))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.zoom_out(cx);
                                }))
                                .child("-"),
                        )
                        .child(
                            div()
                                .px(px(5.0))
                                .text_size(px(10.0))
                                .text_color(rgb(TEXT_MUTED))
                                .child(format!("{:.0}px", app.px_per_beat)),
                        )
                        .child(
                            div()
                                .id("btn-zoom-in")
                                .w(px(20.0))
                                .h(px(22.0))
                                .rounded(px(3.0))
                                .bg(rgb(BG_SURFACE))
                                .hover(|s| s.bg(rgb(BG_ELEVATED)))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(rgb(TEXT_PRIMARY))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.zoom_in(cx);
                                }))
                                .child("+"),
                        ),
                )
                // Audio output device pill
                .child(
                    div()
                        .px(px(8.0))
                        .h(px(22.0))
                        .max_w(px(180.0))
                        .rounded(px(3.0))
                        .bg(rgb(BG_PANEL))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .items_center()
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .child(app.device_name.clone()),
                ),
        )
}
