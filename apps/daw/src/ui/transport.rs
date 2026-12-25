//! Fixed 38px top transport bar (Play/Stop, Rewind, BPM, Time Sig, Metronome,
//! Follow, MM:SS.mmm + Bar.Beat.16th readouts, horizontal zoom, audio device readout).

use std::rc::Rc;

use daw_core::{DawHost, format_bars_beats, format_mm_ss_mmm};
use daw_host::OverlayRect;
use daw_ui::{EditableReadout, TogglePill, theme, vertical_rule};
use gpui_kit::{*, component::tooltip::Tooltip, prelude::FluentBuilder};

use crate::app::{DawApp, DragState, SettingsTab, TransportEditField};
use crate::ui::metronome::render_metronome_button;

pub fn render_transport_bar<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let t = theme();
    let p = &t.colors;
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
        .h(px(t.transport.height))
        .w_full()
        .px(px(t.space.s12))
        .bg(rgb(p.bg_dark))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(t.space.s12))
        // Left cluster: Transport controls + BPM + Time Sig
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    TogglePill::new("btn-browser", "Browser", app.settings.browser.visible)
                        .active_bg(p.bg_selected)
                        .quiet()
                        .active_fg(p.text_primary)
                        .width(t.transport.text_button_w)
                        .height(t.control.large)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.toggle_browser(cx);
                        })),
                )
                // Play button (▶) — starts or restarts playback from the Insert Marker
                .child(
                    TogglePill::new("btn-play", t.glyph.play, is_playing)
                        .quiet()
                        .width(t.transport.button_w)
                        .height(t.control.large)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.play_from_insert_marker(cx);
                        })),
                )
                // Stop button (■) — stops playback; 2nd click when stopped rewinds to 1.1.1
                .child(
                    TogglePill::new("btn-stop", t.glyph.stop, false)
                        .quiet()
                        .width(t.transport.button_w)
                        .height(t.control.large)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.stop_transport(cx);
                        })),
                )
                // Arrangement Record button (●, F9) — Ableton Live style
                .child(
                    TogglePill::new("btn-record", t.glyph.record, is_recording)
                        .active_bg(t.colors.record)
                        .quiet()
                        .width(t.transport.button_w)
                        .height(t.control.large)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.toggle_record(cx);
                        })),
                )
                // Arrangement Loop toggle button (Cmd/Ctrl+L)
                .child(
                    TogglePill::new("btn-loop", "Loop", is_looping)
                        .quiet()
                        .width(t.transport.text_button_w)
                        .height(t.control.large)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.toggle_loop(cx);
                        })),
                )
                // Separator
                .child(vertical_rule(t.control.small))
                // BPM control (drag vertically or double-click to edit)
                .child(
                    EditableReadout::new(
                        "bpm-readout",
                        format!("{bpm:.1} BPM"),
                        t.transport.readout_w,
                        t.control.large,
                    )
                        .font_size(t.text.body)
                        .font_weight(t.weight.medium)
                        .text_color(p.accent)
                        .boxed(p.bg_panel, p.border)
                        .draggable_vertical()
                        .editing(bpm_input)
                        .on_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                            cx.stop_propagation();
                            this.begin_drag_undo("Change BPM", daw_core::FocusTarget::Global);
                            this.drag.state = Some(DragState::Bpm {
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
                        .px(px(t.space.s8))
                        .h(px(t.control.large))
                        .rounded(px(t.radius.medium))
                        .bg(rgb(p.bg_panel))
                        .border(px(t.stroke.thin))
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(t.text.body))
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
                .gap(px(t.space.s12))
                .px(px(t.space.s12))
                .h(px(t.control.large))
                .rounded(px(t.radius.medium))
                .bg(rgb(t.colors.bg_inset))
                .border(px(t.stroke.thin))
                .border_color(rgb(p.border))
                .child(render_follow_button(app, cx))
                .child(
                    div()
                        .relative()
                        .w(px(t.transport.readout_w))
                        .h(px(t.control.medium))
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
                            EditableReadout::new(
                                "transport-time-readout",
                                time_display,
                                t.transport.readout_w,
                                t.control.medium,
                            )
                                .font_size(t.text.title)
                                .font_weight(t.weight.strong)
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
                .child(vertical_rule(t.control.small))
                .child(
                    div()
                        .relative()
                        .w(px(t.transport.bars_w))
                        .h(px(t.control.medium))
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
                            EditableReadout::new(
                                "transport-bars-readout",
                                bars_display,
                                t.transport.bars_w,
                                t.control.medium,
                            )
                                .font_size(t.text.title)
                                .font_weight(t.weight.medium)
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
                .gap(px(t.space.s8))
                .when_some(app.status_message.clone(), |el, msg| {
                    let full = msg.clone();
                    el.child(
                        div()
                            .id("transport-status")
                            .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                            .max_w(px(t.transport.info_max_w))
                            .truncate()
                            .text_size(px(t.text.body))
                            .text_color(rgb(p.accent))
                            .child(msg),
                    )
                })
                // Audio output device pill (click to open Audio Settings)
                .child(
                    div()
                        .id("btn-transport-audio-settings")
                        .px(px(t.space.s8))
                        .h(px(t.control.large))
                        .max_w(px(t.transport.info_max_w))
                        .rounded(px(t.radius.medium))
                        .bg(rgb(p.bg_panel))
                        .hover(|s| s.bg(rgb(p.bg_surface)))
                        .border(px(t.stroke.thin))
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .truncate()
                        .text_size(px(t.text.body))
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
fn render_follow_button<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let t = theme();
    let p = &t.colors;
    let (bg, fg) = if app.follow_is_paused() {
        (p.bg_surface, p.accent)
    } else {
        (p.accent, p.bg_dark)
    };
    TogglePill::new("btn-follow", t.glyph.follow, app.settings.follow_playback)
        .active_bg(bg)
        .active_fg(fg)
        .quiet()
        .width(t.transport.button_w)
        .on_click(cx.listener(|this, _, _w, cx| {
            this.toggle_follow(cx);
        }))
}
