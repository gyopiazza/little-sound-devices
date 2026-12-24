//! Arrangement automation UI: header device/parameter choosers, automation lanes
//! (mirrored clip contents + editable envelope), and the chooser dropdown overlay.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{
    AutomationLane, AutomationTarget, AutomationValueKind, MixerParam, PluginHost, Track,
    TrackId,
};
use daw_ui::{
    AutomationLaneStyle, TogglePill, format_db, format_pan, is_pan_mod, paint_automation_lane,
    paint_timeline_grid, track_rgb,
};
use gpui_kit::{
    component::menu::{ContextMenuExt as _, PopupMenuItem},
    prelude::FluentBuilder,
    *,
};

use crate::app::{
    ActivePanel, AutomationDevice, AutomationMenuKind, AutomationMenuState, DawApp, DragState,
    LaneHover, automation_fallback_value, automation_lane_labels,
};
use crate::ui::arrangement::{
    AUTOMATION_LANE_H, collect_visible_paint_clips, paint_track_clips_in_canvas,
};
use crate::ui::widgets::{HEADER_WIDTH, PALETTE};

/// Ableton-style automation red.
const AUTOMATION_RED: u32 = 0xFF5A5A;
const MENU_WIDTH: f32 = 210.0;

fn automation_lane_style() -> AutomationLaneStyle {
    let line: Hsla = rgb(AUTOMATION_RED).into();
    let mut inactive = line;
    inactive.a = 0.45;
    AutomationLaneStyle {
        line,
        point_center: rgb(PALETTE.bg_lane).into(),
        inactive_line: inactive,
        guide: rgba(0xFFFFFF22).into(),
    }
}

/// Shared timeline geometry for rendering lanes.
#[derive(Clone, Copy)]
pub struct LaneView {
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub grid_line_step: f64,
    pub px_per_beat: f32,
    pub scroll_x: f32,
    pub view_w: f32,
    pub current_beat: f64,
}

/// Human-readable value of a lane at normalized `v`.
fn format_lane_value(lane: &AutomationLane, v: f32) -> String {
    match (lane.target, lane.kind) {
        (AutomationTarget::Mixer(param @ MixerParam::Volume), _) => {
            format!("{} dB", format_db(param.denormalize(v)))
        }
        (AutomationTarget::Mixer(param @ MixerParam::Pan), _) => format_pan(param.denormalize(v)),
        (AutomationTarget::Mixer(MixerParam::Mute), _) => {
            if v >= 0.5 { "Muted" } else { "Unmuted" }.to_string()
        }
        (_, AutomationValueKind::Toggle) => if v >= 0.5 { "On" } else { "Off" }.to_string(),
        (_, AutomationValueKind::Stepped { steps }) => {
            format!("{} / {}", (v * steps as f32).round() as u32 + 1, steps + 1)
        }
        _ => format!("{:.0}%", v * 100.0),
    }
}

/// Compact dropdown trigger used by the track header automation choosers.
fn automation_chooser<H: PluginHost + Send + Sync + 'static>(
    id: (&'static str, u64),
    label: String,
    automated: bool,
    track_id: TrackId,
    kind: AutomationMenuKind,
    cx: &mut Context<DawApp<H>>,
) -> Stateful<Div> {
    let p = PALETTE;
    div()
        .id(id)
        .min_w_0()
        .h(px(18.0))
        .px(px(5.0))
        .rounded(px(3.0))
        .bg(rgb(p.bg_elevated))
        .hover(|s| s.bg(rgb(p.bg_selected)))
        .border_1()
        .border_color(rgb(p.border_strong))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.active_panel = ActivePanel::Arrangement;
                let max_x = window.viewport_size().width - px(MENU_WIDTH + 6.0);
                let anchor = point(ev.position.x.min(max_x).max(px(0.0)), ev.position.y);
                this.open_automation_chooser(track_id, kind, anchor, cx);
            }),
        )
        .when(automated, |el| {
            el.child(
                div()
                    .flex_none()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(rgb(AUTOMATION_RED)),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(10.0))
                .text_color(rgb(p.text_primary))
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(8.0))
                .text_color(rgb(p.text_muted))
                .child("▾"),
        )
}

/// Device + parameter choosers and the "add lane" button shown in an unfolded track header.
pub fn render_track_automation_choosers<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    track: &Track,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    let track_id = track.id;
    let pick = app.automation_pick(track);
    let device_label = match pick.device {
        AutomationDevice::Mixer => "Mixer".to_string(),
        AutomationDevice::Device(id) => track
            .devices
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "Mixer".to_string()),
    };
    let device_automated = track.automation.iter().any(|l| match pick.device {
        AutomationDevice::Mixer => matches!(l.target, AutomationTarget::Mixer(_)),
        AutomationDevice::Device(id) => l.target.device_id() == Some(id),
    });
    let param_label = pick
        .target
        .and_then(|target| {
            app.automation_param_options(track, pick.device)
                .into_iter()
                .find(|o| o.target == target)
                .map(|o| o.name)
                .or_else(|| track.automation_lane(target).map(|l| l.param_name.clone()))
        })
        .unwrap_or_else(|| "None".to_string());
    let param_automated = pick
        .target
        .is_some_and(|t| track.automation_lane(t).is_some());

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(
            automation_chooser(
                ("auto-device-chooser", track_id.0),
                device_label,
                device_automated,
                track_id,
                AutomationMenuKind::Device,
                cx,
            )
            .w_full(),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(
                    automation_chooser(
                        ("auto-param-chooser", track_id.0),
                        param_label,
                        param_automated,
                        track_id,
                        AutomationMenuKind::Parameter,
                        cx,
                    )
                    .flex_1(),
                )
                .child(
                    TogglePill::new(("auto-add-lane", track_id.0), "+", false)
                        .width(18.0)
                        .height(18.0)
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            cx.stop_propagation();
                            this.add_automation_lane_from_pick(track_id, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// One automation lane row: faint mirror of the track's clips, the editable envelope,
/// and a right-anchored header with the parameter name, live value, and remove button.
pub fn render_automation_lane<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    track: &Track,
    lane: &AutomationLane,
    view: LaneView,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    let p = PALETTE;
    let track_id = track.id;
    let target = lane.target;
    let (device_name, param_name) = automation_lane_labels(&app.project, track, lane);
    let fallback = automation_fallback_value(track, lane);
    let value_now = format_lane_value(lane, lane.display_value_at(view.current_beat, fallback));
    let is_selected = app.project.selected_track == track_id;
    let LaneView {
        bpm,
        beats_per_bar,
        grid_line_step,
        px_per_beat,
        scroll_x,
        view_w,
        ..
    } = view;

    // Mirrored clips (dimmed) so waveforms / notes stay visible while editing — painted directly in canvas.
    let waveform_tiles = app.waveforms.arrangement.clone();
    let mirrored_clips = collect_visible_paint_clips(
        track,
        track_id,
        None,
        &app.selected_clips,
        None,
        px_per_beat,
        scroll_x,
        view_w,
        false,
    );

    let bounds_cell: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
    let bounds_paint = Rc::clone(&bounds_cell);
    let bounds_hover = Rc::clone(&bounds_cell);

    // Cursor tells what a click does: add a point on the line, move a point, bend a
    // segment (Alt), or select time off the line.
    let dragging_point = matches!(
        app.drag_state,
        Some(DragState::AutomationPoint { track_id: t, target: g, .. }) if t == track_id && g == target
    );
    let cursor = if dragging_point {
        CursorStyle::ClosedHand
    } else {
        match app.automation_hover {
            Some((t, g, hover)) if t == track_id && g == target => match hover {
                LaneHover::Point => CursorStyle::OpenHand,
                LaneHover::Line => CursorStyle::Crosshair,
                LaneHover::Curve => CursorStyle::ResizeUpDown,
                LaneHover::Select => CursorStyle::IBeam,
            },
            _ => CursorStyle::IBeam,
        }
    };

    // Time selection made inside this lane.
    let lane_sel = app
        .time_selection
        .filter(|s| s.track_id == track_id && app.selected_lane_targets(s).contains(&target));
    let sel_el = lane_sel.map(|sel| {
        if sel.is_range() {
            let x0 = (sel.start() as f32) * px_per_beat - scroll_x;
            let x1 = (sel.end() as f32) * px_per_beat - scroll_x;
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(x0))
                .w(px((x1 - x0).max(2.0)))
                .bg(rgba(0x7CB8FF33))
                .border_l_1()
                .border_r_1()
                .border_color(rgb(0xA8D4FF))
        } else {
            let hx = (sel.start() as f32) * px_per_beat - scroll_x;
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(hx))
                .w(px(1.5))
                .bg(rgb(0xFFFFFF))
        }
    });
    let lane_paint = lane.clone();
    let style = automation_lane_style();
    let app_menu = cx.entity().downgrade();

    div()
        .id(("auto-lane-row", track_id.0 ^ lane_hash(target)))
        .flex_none()
        .h(px(AUTOMATION_LANE_H))
        .w_full()
        .border_b_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_row()
        // Left: envelope editing area
        .child(
            div()
                .id(("auto-lane", track_id.0 ^ lane_hash(target)))
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(if is_selected {
                    rgb(p.bg_selected_lane)
                } else {
                    rgb(p.bg_lane)
                })
                .cursor(cursor)
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
                    this.automation_lane_hover(track_id, target, ev, bounds_hover.get(), cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.active_panel = ActivePanel::Arrangement;
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::Arrangement, ev.position, true, cx);
                            return;
                        }
                        this.automation_lane_mouse_down(
                            track_id,
                            target,
                            ev,
                            bounds_cell.get(),
                            cx,
                        );
                    }),
                )
                .context_menu(move |menu, _w, _cx| {
                    let a_clear = app_menu.clone();
                    let a_remove = app_menu.clone();
                    menu.item(PopupMenuItem::new("Clear Automation").on_click(move |_, _w, cx| {
                        let _ = a_clear.update(cx, |this, cx| {
                            this.clear_automation_lane(track_id, target, cx);
                        });
                    }))
                    .item(
                        PopupMenuItem::new("Remove Automation Lane").on_click(move |_, _w, cx| {
                            let _ = a_remove.update(cx, |this, cx| {
                                this.remove_automation_lane(track_id, target, cx);
                            });
                        }),
                    )
                })
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            paint_timeline_grid(
                                window,
                                bounds,
                                None,
                                px_per_beat,
                                beats_per_bar,
                                scroll_x,
                                grid_line_step,
                                &p,
                            );
                            paint_track_clips_in_canvas(
                                &waveform_tiles,
                                &mirrored_clips,
                                bounds,
                                bpm,
                                px_per_beat,
                                scroll_x,
                                true,
                                window,
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .children(sel_el)
                .child(
                    canvas(
                        move |bounds, _w, _cx| bounds_paint.set(bounds),
                        move |bounds, _, window, _| {
                            paint_automation_lane(
                                window,
                                bounds,
                                &lane_paint,
                                fallback,
                                px_per_beat,
                                scroll_x,
                                &style,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
        // Right: lane header
        .child(
            div()
                .flex_none()
                .w(px(HEADER_WIDTH))
                .h_full()
                .bg(rgb(p.bg_panel))
                .border_l_1()
                .border_color(rgb(p.border_strong))
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(div().flex_none().w(px(5.0)).h_full().bg({
                    let mut c: Hsla = track_rgb(track.color).into();
                    c.a = 0.45;
                    c
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(7.0))
                        .py(px(5.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(9.5))
                                        .text_color(rgb(p.text_muted))
                                        .child(device_name),
                                )
                                .child(
                                    div()
                                        .id(("auto-lane-remove", track_id.0 ^ lane_hash(target)))
                                        .flex_none()
                                        .size(px(15.0))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(rgb(p.border_strong))
                                        .bg(rgb(p.bg_surface))
                                        .hover(|s| s.bg(rgb(p.bg_selected)))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .line_height(px(11.0))
                                        .text_color(rgb(p.text_primary))
                                        .child("−")
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _w, cx| {
                                                cx.stop_propagation();
                                                this.remove_automation_lane(track_id, target, cx);
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text_primary))
                                .child(param_name),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(if lane.is_active() {
                                    rgb(AUTOMATION_RED)
                                } else {
                                    rgb(p.text_muted)
                                })
                                .child(value_now),
                        ),
                ),
        )
        .into_any_element()
}

/// Stable small hash of a lane target for element ids.
fn lane_hash(target: AutomationTarget) -> u64 {
    match target {
        AutomationTarget::Mixer(MixerParam::Volume) => 1 << 40,
        AutomationTarget::Mixer(MixerParam::Pan) => 2 << 40,
        AutomationTarget::Mixer(MixerParam::Mute) => 3 << 40,
        AutomationTarget::Mixer(MixerParam::Send(id)) => (4 << 40) ^ (id.0 << 20),
        AutomationTarget::Device {
            device_id,
            param_id,
        } => (5 << 40) ^ (device_id.0 << 24) ^ param_id as u64,
    }
}

/// Root-level dropdown for the track header automation device / parameter choosers.
pub fn render_automation_menu_overlay<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    menu: AutomationMenuState,
    viewport_size: Size<Pixels>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let Some(track) = app.project.track(menu.track_id) else {
        return div().id("automation-menu-empty").into_any_element();
    };
    let track_id = track.id;
    let pick = app.automation_pick(track);

    // (label, selected, automated, action)
    type Pick<H> = Box<dyn Fn(&mut DawApp<H>, &mut Context<DawApp<H>>) + 'static>;
    let mut entries: Vec<(String, bool, bool, Option<Pick<H>>)> = Vec::new();
    match menu.kind {
        AutomationMenuKind::Device => {
            let mixer_automated = track
                .automation
                .iter()
                .any(|l| matches!(l.target, AutomationTarget::Mixer(_)));
            entries.push((
                "Mixer".to_string(),
                pick.device == AutomationDevice::Mixer,
                mixer_automated,
                Some(Box::new(move |app, cx| {
                    app.set_automation_pick_device(track_id, AutomationDevice::Mixer, cx);
                })),
            ));
            for dev in &track.devices {
                let device_id = dev.id;
                entries.push((
                    dev.name.clone(),
                    pick.device == AutomationDevice::Device(device_id),
                    track
                        .automation
                        .iter()
                        .any(|l| l.target.device_id() == Some(device_id)),
                    Some(Box::new(move |app, cx| {
                        app.set_automation_pick_device(
                            track_id,
                            AutomationDevice::Device(device_id),
                            cx,
                        );
                    })),
                ));
            }
        }
        AutomationMenuKind::Parameter => {
            let options = app.automation_param_options(track, pick.device);
            if options.is_empty() {
                entries.push(("No automatable parameters".to_string(), false, false, None));
            }
            for opt in options {
                let target = opt.target;
                entries.push((
                    opt.name,
                    pick.target == Some(target),
                    track.automation_lane(target).is_some(),
                    Some(Box::new(move |app, cx| {
                        app.set_automation_pick_param(track_id, target, cx);
                    })),
                ));
            }
        }
    }

    let items_count = entries.len().max(1);
    let est_h = (16.0 + items_count as f32 * 25.0).min(320.0);
    let vp_w = f32::from(viewport_size.width).max(MENU_WIDTH + 16.0);
    let vp_h = f32::from(viewport_size.height).max(80.0);
    let ax = f32::from(menu.anchor.x);
    let ay = f32::from(menu.anchor.y);
    let menu_left = ax.clamp(8.0, (vp_w - MENU_WIDTH - 8.0).max(8.0));
    let menu_top = if ay + 10.0 + est_h > vp_h - 8.0 {
        (ay - est_h - 6.0).max(8.0)
    } else {
        (ay + 10.0).max(8.0)
    };

    let items: Vec<AnyElement> = entries
        .into_iter()
        .enumerate()
        .map(|(idx, (label, selected, automated, action))| {
            let enabled = action.is_some();
            div()
                .id(("automation-menu-item", idx))
                .w_full()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(3.0))
                .bg(if selected {
                    rgb(p.bg_selected)
                } else {
                    rgb(p.bg_elevated)
                })
                .when(enabled, |el| el.hover(|s| s.bg(rgb(p.bg_selected))).cursor_pointer())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .when_some(action, |el, action| {
                    el.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _w, cx| {
                            cx.stop_propagation();
                            action(this, cx);
                        }),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .size(px(6.0))
                        .rounded_full()
                        .when(automated, |el| el.bg(rgb(AUTOMATION_RED))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(if !enabled {
                            rgb(p.text_muted)
                        } else if selected {
                            rgb(p.accent)
                        } else {
                            rgb(p.text_primary)
                        })
                        .child(label),
                )
                .when(selected, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(px(10.0))
                            .text_color(rgb(p.accent))
                            .child("✓"),
                    )
                })
                .into_any_element()
        })
        .collect();

    div()
        .id("automation-dropdown-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _w, cx| {
                cx.stop_propagation();
                this.close_automation_chooser(cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, _, _w, cx| {
                cx.stop_propagation();
                this.close_automation_chooser(cx);
            }),
        )
        .child(
            div()
                .id("automation-dropdown-card")
                .absolute()
                .left(px(menu_left))
                .top(px(menu_top))
                .w(px(MENU_WIDTH))
                .max_h(px(320.0))
                .overflow_y_scroll()
                .p(px(4.0))
                .rounded(px(5.0))
                .bg(rgb(p.bg_elevated))
                .border_1()
                .border_color(rgb(p.border_strong))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .children(items),
        )
        .into_any_element()
}
