//! Fixed 38px top transport bar (Play/Stop, Rewind, BPM, Time Sig,
//! MM:SS.mmm + Bar.Beat.16th readouts, horizontal zoom, audio device readout).

use daw_core::{PluginHost, format_bars_beats, format_mm_ss_mmm};
use daw_ui::TogglePill;
use gpui_kit::{prelude::FluentBuilder, *};

use crate::app::{DawApp, DragState};
use crate::ui::widgets::PALETTE;

pub fn render_transport_bar<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let sr = app.transport.sample_rate.max(1) as f64;
    let secs = app.playhead_samples / sr;
    let beats = app.current_playhead_beat();
    let time_mm_ss = format_mm_ss_mmm(secs);
    let bars_beats = format_bars_beats(beats, app.project.beats_per_bar);
    let is_playing = app.transport.is_playing;
    let is_recording = app.is_recording();
    let bpm = app.project.bpm;

    div()
        .id("daw-transport-bar")
        .flex_none()
        .h(px(38.0))
        .w_full()
        .px(px(10.0))
        .bg(rgb(p.bg_dark))
        .border_b_1()
        .border_color(rgb(p.border))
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
                    TogglePill::new("btn-rewind", "|<", false)
                        .inactive_bg(p.bg_surface)
                        .height(24.0)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.stop_and_rewind(cx);
                        })),
                )
                // Play / Stop toggle button
                .child(
                    TogglePill::new(
                        "btn-play-stop",
                        if is_playing { "Stop" } else { "Play" },
                        is_playing,
                    )
                    .active_bg(p.accent)
                    .inactive_bg(p.bg_surface)
                    .width(48.0)
                    .height(24.0)
                    .on_click(cx.listener(|this, _, _w, cx| {
                        this.toggle_play(cx);
                    })),
                )
                // Arrangement Record button (●, F9) — Ableton Live style
                .child(
                    TogglePill::new("btn-record", "●", is_recording)
                        .active_bg(0xE03E3E)
                        .inactive_bg(p.bg_surface)
                        .width(28.0)
                        .height(24.0)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.toggle_record(cx);
                        })),
                )
                // Separator
                .child(div().w(px(1.0)).h(px(18.0)).bg(rgb(p.border)))
                // BPM control (- / draggable readout / +)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            TogglePill::new("btn-bpm-dec", "-", false)
                                .inactive_bg(p.bg_surface)
                                .width(20.0)
                                .height(24.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_bpm(this.project.bpm - 1.0, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("bpm-readout")
                                .px(px(8.0))
                                .h(px(24.0))
                                .rounded(px(3.0))
                                .bg(rgb(p.bg_panel))
                                .border_1()
                                .border_color(rgb(p.border))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_ns_resize()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.accent))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.begin_drag_undo("Change BPM", daw_core::FocusTarget::Global);
                                        this.drag_state = Some(DragState::Bpm {
                                            start_bpm: bpm,
                                            start_y: ev.position.y,
                                        });
                                    }),
                                )
                                .child(format!("{bpm:.1} BPM")),
                        )
                        .child(
                            TogglePill::new("btn-bpm-inc", "+", false)
                                .inactive_bg(p.bg_surface)
                                .width(20.0)
                                .height(24.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.set_bpm(this.project.bpm + 1.0, cx);
                                })),
                        ),
                )
                // Time signature badge
                .child(
                    div()
                        .px(px(7.0))
                        .h(px(24.0))
                        .rounded(px(3.0))
                        .bg(rgb(p.bg_panel))
                        .border_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .text_color(rgb(p.text_muted))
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
                .border_color(rgb(p.border))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text_primary))
                        .child(time_mm_ss),
                )
                .child(div().w(px(1.0)).h(px(14.0)).bg(rgb(p.border)))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(p.accent))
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
                            .text_color(rgb(p.accent))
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
                            TogglePill::new("btn-zoom-out", "-", false)
                                .inactive_bg(p.bg_surface)
                                .width(20.0)
                                .height(22.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.zoom_out(cx);
                                })),
                        )
                        .child(
                            div()
                                .px(px(5.0))
                                .text_size(px(10.0))
                                .text_color(rgb(p.text_muted))
                                .child(format!("{:.0}px", app.arrangement_view.px_per_beat)),
                        )
                        .child(
                            TogglePill::new("btn-zoom-in", "+", false)
                                .inactive_bg(p.bg_surface)
                                .width(20.0)
                                .height(22.0)
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.zoom_in(cx);
                                })),
                        ),
                )
                // Audio output device pill (click to open Audio Settings)
                .child(
                    div()
                        .id("btn-transport-audio-settings")
                        .px(px(8.0))
                        .h(px(22.0))
                        .max_w(px(180.0))
                        .rounded(px(3.0))
                        .bg(rgb(p.bg_panel))
                        .hover(|s| s.bg(rgb(p.bg_surface)))
                        .border_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(rgb(p.text_muted))
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.open_settings(cx);
                        }))
                        .child(app.device_name.clone()),
                ),
        )
}
