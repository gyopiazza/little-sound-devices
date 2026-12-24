//! Fixed 38px top transport bar (Play/Stop, Rewind, BPM, Time Sig, Metronome,
//! Follow, MM:SS.mmm + Bar.Beat.16th readouts, horizontal zoom, audio device readout).

use std::rc::Rc;

use daw_core::{PluginHost, format_bars_beats, format_mm_ss_mmm};
use daw_host::OverlayRect;
use daw_ui::{EditableReadout, TogglePill};
use gpui_kit::{component::tooltip::Tooltip, prelude::FluentBuilder, *};

use crate::app::{DawApp, DragState, SettingsTab, TransportEditField};
use crate::ui::metronome::render_metronome_button;
use crate::ui::widgets::PALETTE;

pub fn render_transport_bar<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let sr = app.transport.sample_rate.max(1) as f64;
    let secs = app.playhead_samples / sr;
    let beats = app.current_playhead_beat();
    let is_playing = app.transport.is_playing;
    let is_recording = app.is_recording();
    let is_looping = app.project.loop_enabled;
    let bpm = app.project.bpm;
    let overlay_active = app.overlay_active();
    let overlay_layout = Rc::clone(&app.overlay_layout);

    let bpm_input = app
        .editing_transport
        .as_ref()
        .filter(|e| e.field == TransportEditField::Bpm)
        .map(|e| e.input.clone());
    let time_input = app
        .editing_transport
        .as_ref()
        .filter(|e| e.field == TransportEditField::TimePosition)
        .map(|e| e.input.clone());
    let bars_input = app
        .editing_transport
        .as_ref()
        .filter(|e| e.field == TransportEditField::BarsPosition)
        .map(|e| e.input.clone());
    let app_weak_bpm = cx.entity().downgrade();
    let app_weak_time = cx.entity().downgrade();
    let app_weak_bars = cx.entity().downgrade();

    let show_time_overlay = overlay_active && time_input.is_none();
    let show_bars_overlay = overlay_active && bars_input.is_none();
    let time_display = if show_time_overlay {
        String::new()
    } else {
        format_mm_ss_mmm(secs)
    };
    let bars_display = if show_bars_overlay {
        String::new()
    } else {
        format_bars_beats(beats, app.project.beats_per_bar)
    };
    let time_layout_rc = Rc::clone(&overlay_layout);
    let bars_layout_rc = Rc::clone(&overlay_layout);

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
                .child(
                    TogglePill::new("btn-browser", "Browser", app.settings.browser.visible)
                        .active_bg(p.bg_selected)
                        .inactive_bg(p.bg_surface)
                        .active_fg(p.text_primary)
                        .width(54.0)
                        .height(24.0)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.toggle_browser(cx);
                        })),
                )
                // Play button (▶) — starts or restarts playback from the Insert Marker
                .child(
                    TogglePill::new("btn-play", "▶", is_playing)
                        .active_bg(p.accent)
                        .inactive_bg(p.bg_surface)
                        .width(30.0)
                        .height(24.0)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.play_from_insert_marker(cx);
                        })),
                )
                // Stop button (■) — stops playback; 2nd click when stopped rewinds to 1.1.1
                .child(
                    TogglePill::new("btn-stop", "■", false)
                        .inactive_bg(p.bg_surface)
                        .width(30.0)
                        .height(24.0)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.stop_transport(cx);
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
                // Arrangement Loop toggle button (Cmd/Ctrl+L)
                .child(
                    TogglePill::new("btn-loop", "Loop", is_looping)
                        .active_bg(p.accent)
                        .inactive_bg(p.bg_surface)
                        .width(44.0)
                        .height(24.0)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.toggle_loop(cx);
                        })),
                )
                // Separator
                .child(div().w(px(1.0)).h(px(18.0)).bg(rgb(p.border)))
                // BPM control (drag vertically or double-click to edit)
                .child(
                    EditableReadout::new("bpm-readout", format!("{bpm:.1} BPM"), 82.0, 24.0)
                        .font_size(11.5)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.accent)
                        .boxed(p.bg_panel, p.border)
                        .draggable_vertical()
                        .editing(bpm_input)
                        .on_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                            cx.stop_propagation();
                            this.begin_drag_undo("Change BPM", daw_core::FocusTarget::Global);
                            this.drag_state = Some(DragState::Bpm {
                                start_bpm: bpm,
                                start_y: ev.position.y,
                            });
                        }))
                        .on_double_click(cx.listener(|this, _ev: &MouseDownEvent, window, cx| {
                            this.begin_edit_transport(TransportEditField::Bpm, window, cx);
                        }))
                        .on_escape(move |window, cx| {
                            let _ = app_weak_bpm.update(cx, |this, cx| {
                                this.cancel_edit_transport(window, cx);
                            });
                        }),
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
                )
                .child(render_metronome_button(app, cx)),
        )
        // Center cluster: Follow switch + dual time display (MM:SS.mmm & Bar.Beat.16th)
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
                .child(render_follow_button(app, cx))
                .child(
                    div()
                        .relative()
                        .w(px(78.0))
                        .h(px(20.0))
                        .flex_none()
                        .child(
                            canvas(
                                {
                                    let time_layout_rc = Rc::clone(&time_layout_rc);
                                    move |bounds, _w, _cx| {
                                        let rect = if show_time_overlay {
                                            OverlayRect {
                                                x: f32::from(bounds.origin.x),
                                                y: f32::from(bounds.origin.y),
                                                w: f32::from(bounds.size.width),
                                                h: f32::from(bounds.size.height),
                                            }
                                        } else {
                                            OverlayRect::default()
                                        };
                                        time_layout_rc.borrow_mut().time_rect = rect;
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            EditableReadout::new("transport-time-readout", time_display, 78.0, 20.0)
                                .font_size(13.0)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .editing(time_input)
                                .on_double_click(cx.listener(
                                    |this, _ev: &MouseDownEvent, window, cx| {
                                        this.begin_edit_transport(
                                            TransportEditField::TimePosition,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                                .on_escape(move |window, cx| {
                                    let _ = app_weak_time.update(cx, |this, cx| {
                                        this.cancel_edit_transport(window, cx);
                                    });
                                }),
                        ),
                )
                .child(div().w(px(1.0)).h(px(14.0)).bg(rgb(p.border)))
                .child(
                    div()
                        .relative()
                        .w(px(62.0))
                        .h(px(20.0))
                        .flex_none()
                        .child(
                            canvas(
                                {
                                    let bars_layout_rc = Rc::clone(&bars_layout_rc);
                                    move |bounds, _w, _cx| {
                                        let rect = if show_bars_overlay {
                                            OverlayRect {
                                                x: f32::from(bounds.origin.x),
                                                y: f32::from(bounds.origin.y),
                                                w: f32::from(bounds.size.width),
                                                h: f32::from(bounds.size.height),
                                            }
                                        } else {
                                            OverlayRect::default()
                                        };
                                        bars_layout_rc.borrow_mut().bars_rect = rect;
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            EditableReadout::new("transport-bars-readout", bars_display, 62.0, 20.0)
                                .font_size(12.0)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.accent)
                                .editing(bars_input)
                                .on_double_click(cx.listener(
                                    |this, _ev: &MouseDownEvent, window, cx| {
                                        this.begin_edit_transport(
                                            TransportEditField::BarsPosition,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                                .on_escape(move |window, cx| {
                                    let _ = app_weak_bars.update(cx, |this, cx| {
                                        this.cancel_edit_transport(window, cx);
                                    });
                                }),
                        ),
                ),
        )
        // Right cluster: status + Audio device readout
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .when_some(app.status_message.clone(), |el, msg| {
                    let full = msg.clone();
                    el.child(
                        div()
                            .id("transport-status")
                            .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                            .max_w(px(220.0))
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(rgb(p.accent))
                            .child(msg),
                    )
                })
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
                            this.open_settings_tab(SettingsTab::Audio, cx);
                        }))
                        .child(app.output_device_name.clone()),
                ),
        )
}

/// Follow switch, next to the position like in Live. Only its arrow is coloured while an
/// edit or a scroll holds it back.
fn render_follow_button<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let (bg, fg) = if app.follow_is_paused() {
        (p.bg_surface, p.accent)
    } else {
        (p.accent, p.bg_dark)
    };
    TogglePill::new("btn-follow", "→┄", app.settings.follow_playback)
        .active_bg(bg)
        .active_fg(fg)
        .inactive_bg(p.bg_surface)
        .width(30.0)
        .height(18.0)
        .on_click(cx.listener(|this, _, _w, cx| {
            this.toggle_follow(cx);
        }))
}
