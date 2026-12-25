//! Arrangement automation UI: header device/parameter choosers, automation lanes
//! (mirrored clip contents + editable envelope), and the menus of the choosers.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{
    AutomationLane, AutomationTarget, AutomationValueKind, DawHost, DeviceId, MixerParam, Track,
    TrackId,
};
use daw_ui::{
    AutomationLaneStyle, Chooser, MenuGroup as _, button, format_db, format_pan, is_pan_mod, paint_automation_lane, paint_timeline_grid, theme, tint, track_rgb,
};
use gpui_kit::{
    component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
    prelude::FluentBuilder as _,
    *,
};

use crate::app::{
    ActivePanel, AutomationDevice, AutomationMenuKind, AutomationParamOption,
    DawApp, DragState, LaneHover, automation_fallback_value, automation_lane_labels,
};
use crate::ui::arrangement::{
    collect_visible_paint_clips, paint_track_clips_in_canvas,
};
use crate::ui::widgets::value_menu;


fn automation_lane_style() -> AutomationLaneStyle {
    let t = theme();
    let line: Hsla = rgb(t.colors.automation).into();
    let mut inactive = line;
    inactive.a = t.opacity.automation_off;
    AutomationLaneStyle {
        line,
        point_center: rgb(t.colors.bg_lane).into(),
        inactive_line: inactive,
        guide: tint(t.colors.bright, t.opacity.automation_guide).into(),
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
fn automation_chooser<H: DawHost>(
    id: (&'static str, u64),
    label: String,
    automated: bool,
    track_id: TrackId,
    kind: AutomationMenuKind,
    cx: &Context<DawApp<H>>,
) -> Div {
    let dot = automated.then_some(theme().colors.automation);
    value_menu(
        Chooser::new(id, label).dot(dot),
        cx,
        move |app, _| app.prepare_automation_menu(track_id, kind),
        move |menu, app, entity| automation_menu(menu, app, entity, track_id, kind),
    )
}

/// Device + parameter choosers and the "add lane" button shown in an unfolded track header.
pub fn render_track_automation_choosers<H: DawHost>(
    app: &DawApp<H>,
    track: &Track,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    let t = theme();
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
        .gap(px(t.space.s4))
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
                .gap(px(t.space.s4))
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
                    button(("auto-add-lane", track_id.0), t.glyph.add)
                        .w(px(t.parts.toggle_w))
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
pub fn render_automation_lane<H: DawHost>(
    app: &DawApp<H>,
    track: &Track,
    lane: &AutomationLane,
    view: LaneView,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    let t = theme();
    let p = &t.colors;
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
        &app.selection.clips,
        false,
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
        app.drag.state,
        Some(DragState::AutomationPoint { track_id: t, target: g, .. }) if t == track_id && g == target
    );
    let cursor = if dragging_point {
        CursorStyle::ClosedHand
    } else {
        match app.hover.automation {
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
        .selection.time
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
                .w(px((x1 - x0).max(t.stroke.thick)))
                .bg(tint(t.colors.selection, t.opacity.lane_selection))
                .border_l(px(t.stroke.thin))
                .border_r(px(t.stroke.thin))
                .border_color(rgb(t.colors.selection_edge))
        } else {
            let hx = (sel.start() as f32) * px_per_beat - scroll_x;
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(hx))
                .w(px(t.stroke.thick))
                .bg(rgb(t.colors.bright))
        }
    });
    let lane_paint = lane.clone();
    let style = automation_lane_style();
    let app_menu = cx.entity().downgrade();

    div()
        .id(("auto-lane-row", track_id.0 ^ lane_hash(target)))
        .flex_none()
        .h(px(t.arrangement.automation_lane_h))
        .w_full()
        .border_b(px(t.stroke.thin))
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
                .w(px(t.timeline.header_w))
                .h_full()
                .bg(rgb(p.bg_panel))
                .border_l(px(t.stroke.thin))
                .border_color(rgb(p.border_strong))
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(div().flex_none().w(px(t.parts.color_strip)).h_full().bg({
                    let mut c: Hsla = track_rgb(track.color).into();
                    c.a = t.opacity.lane_strip;
                    c
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(t.space.s8))
                        .py(px(t.space.s4))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(t.space.s4))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(t.text.label))
                                        .text_color(rgb(p.text_muted))
                                        .child(device_name),
                                )
                                .child(
                                    div()
                                        .id(("auto-lane-remove", track_id.0 ^ lane_hash(target)))
                                        .flex_none()
                                        .size(px(t.control.small))
                                        .rounded_full()
                                        .border(px(t.stroke.thin))
                                        .border_color(rgb(p.border_strong))
                                        .bg(rgb(p.bg_surface))
                                        .hover(|s| s.bg(rgb(p.bg_selected)))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .text_size(px(t.text.body))
                                        .line_height(px(t.text.body))
                                        .text_color(rgb(p.text_primary))
                                        .child(t.glyph.less)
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
                                .text_size(px(t.text.body))
                                .font_weight(t.weight.medium)
                                .text_color(rgb(p.text_primary))
                                .child(param_name),
                        )
                        .child(
                            div()
                                .text_size(px(t.text.label))
                                .text_color(if lane.is_active() {
                                    rgb(t.colors.automation)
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

/// The menu of the device or parameter chooser in the header of a track.
fn automation_menu<H: DawHost>(
    menu: PopupMenu,
    app: &DawApp<H>,
    entity: &WeakEntity<DawApp<H>>,
    track_id: TrackId,
    kind: AutomationMenuKind,
) -> PopupMenu {
    let Some(track) = app.project.track(track_id) else {
        return menu;
    };
    let menu = menu.min_w(px(theme().menu.wide_w));
    let pick = app.automation_pick(track);
    match kind {
        AutomationMenuKind::Device => {
            // The mixer is what no device has.
            let is_automated = |device: Option<DeviceId>| {
                track.automation.iter().any(|l| l.target.device_id() == device)
            };
            let item = |name: &str, device, id| {
                let entity = entity.clone();
                automation_item(name.to_string().into(), is_automated(id))
                    .checked(pick.device == device)
                    .on_click(move |_, _w, cx| {
                        let _ = entity.update(cx, |app, cx| {
                            app.set_automation_pick_device(track_id, device, cx);
                        });
                    })
            };
            menu.group([item("Mixer", AutomationDevice::Mixer, None)]
                .into_iter()
                .chain(track.devices.iter().map(|slot| {
                    item(&slot.name, AutomationDevice::Device(slot.id), Some(slot.id))
                })))
        }
        AutomationMenuKind::Parameter => {
            let params = app.automation_param_options(track, pick.device);
            if params.is_empty() {
                return menu.item(PopupMenuItem::new("No automatable parameters").disabled(true));
            }
            menu.group(params.into_iter().map(|AutomationParamOption { target, name, .. }| {
                let entity = entity.clone();
                automation_item(name.into(), track.automation_lane(target).is_some())
                    .checked(pick.target == Some(target))
                    .on_click(move |_, _w, cx| {
                        let _ = entity.update(cx, |app, cx| {
                            app.set_automation_pick_param(track_id, target, cx);
                        });
                    })
            }))
        }
    }
}

/// A menu item with a dot if there is automation for it.
fn automation_item(name: SharedString, automated: bool) -> PopupMenuItem {
    PopupMenuItem::element(move |_w, _cx| {
        let t = theme();
        let dot = div().flex_none().size(px(t.parts.dot)).rounded_full();
        div()
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(t.space.s6))
            .child(dot.when(automated, |dot| dot.bg(rgb(t.colors.automation))))
            .child(name.clone())
    })
}
