//! Bottom Devices Panel: a card for each device of the selected track, with the controls the user
//! has picked, and a right-click context menu to insert VST3 / CLAP / AU plugins.
//!
//! The panel is as high as one or more whole rows of controls, never in between, so that there are
//! only a few layouts, without gaps or controls that change size.

use std::{cell::RefCell, ops::Range, rc::Rc};

use daw_core::{ControlKind, DawHost, DeviceId, DeviceSlot, DevicesConfig, PluginKind, TrackColor, TrackId};
use daw_host::{AutomatedControl, AutomatedLook, MeterSlot, MeterSource, OverlayLayout, OverlayRect, ScopeSlot};
use daw_ui::{
    Chooser, KindLabel, Knob, PeakMeter, TogglePill, VerticalFader, WrenchIcon, button, header_end_inset, icon_button,
    nested_radius, panel_header, panel_message, panel_title, stack, swatch, theme, track_rgb,
};
use gpui_kit::{
    component::{
        button::ButtonVariants as _,
        menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
    *,
};

use crate::app::{BrowserItem, ControlState, DawApp, DeviceStatus, ShownControl};
use crate::ui::widgets::{append_track_plugin_submenus, device_menu, drop_line, header_controls, value_menu};

/// Height of the panel with `rows` rows of controls.
pub fn devices_panel_h(rows: usize) -> f32 {
    let t = theme();
    let borders = 2.0 * t.stroke.thin;
    let card = t.control.large + borders + 2.0 * t.space.s8 + controls_h(rows);
    t.control.large + 2.0 * t.space.s8 + card
}

/// The number of rows with which the panel comes closest to `height`.
pub fn rows_for_height(height: f32) -> usize {
    let row = devices_panel_h(2) - devices_panel_h(1);
    let more = ((height - devices_panel_h(1)) / row).round().max(0.0) as usize;
    (1 + more).min(DevicesConfig::MAX_ROWS)
}

fn controls_h(rows: usize) -> f32 {
    let t = theme();
    rows as f32 * (t.devices.control_h + t.space.s8) - t.space.s8
}

/// Which controls are in each column: they go down one column after the other. A fader has a column
/// of its own, as high as the card.
fn columns(controls: &[ControlKind], rows: usize) -> Vec<Range<usize>> {
    let mut columns: Vec<Range<usize>> = Vec::new();
    let mut is_full = true;
    for (idx, kind) in controls.iter().enumerate() {
        let is_fader = *kind == ControlKind::Fader;
        match columns.last_mut() {
            Some(column) if !is_full && !is_fader => column.end += 1,
            _ => columns.push(idx..idx + 1),
        }
        is_full = is_fader || columns.last().is_none_or(|column| column.len() >= rows);
    }
    columns
}

pub fn render_devices_panel<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let t = theme();
    let p = &t.colors;
    let selected_id = app.project.selected_track;
    let selected_track = app.project.track(selected_id);
    let track_name = selected_track
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "Master".to_string());
    let track_color = selected_track
        .map(|t| t.color)
        .unwrap_or(TrackColor::MASTER);
    let devices: Vec<DeviceSlot> = selected_track
        .map(|t| t.devices.clone())
        .unwrap_or_default();

    let plugins = app.scanned_plugins.clone();
    let app_weak = cx.entity().downgrade();
    let scan_label = if app.scanning_plugins {
        "Scanning plugins…".to_string()
    } else {
        format!("{} plugins available", app.scanned_plugins.len())
    };

    let is_empty = devices.is_empty();
    let mut device_cards = Vec::with_capacity(devices.len());
    let selected_devices = app.selected_devices();
    let drop = app.device_drop();
    for slot in devices {
        let is_selected = selected_devices.contains(&slot.id);
        device_cards.push(render_device_card(app, selected_id, slot, is_selected, cx));
    }

    div()
        .id("daw-devices-panel")
        .size_full()
        .bg(rgb(p.bg_dark))
        .flex()
        .flex_col()
        .overflow_hidden()
        // Before the card that is pressed, if any, and after it.
        .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _w, cx| {
            this.press_devices_panel(cx);
        }))
        .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _w, cx| {
            this.press_beside_devices(cx);
        }))
        // OS drag-and-drop for VST3 / CLAP / AU plugins directly onto the selected track
        .drag_over::<ExternalPaths>(move |style, _, _, _| {
            style
                .border(px(t.stroke.thick))
                .border_color(rgb(p.accent))
                .bg(rgb(t.colors.bg_drop))
        })
        .on_drop(cx.listener(|this, paths: &ExternalPaths, _w, cx| {
            this.import_dropped_plugins(paths.paths().to_vec(), cx);
        }))
        .drag_over::<BrowserItem>(move |style, _, _, _| {
            style
                .border(px(t.stroke.thick))
                .border_color(rgb(p.accent))
                .bg(rgb(t.colors.bg_drop))
        })
        .on_drop(cx.listener(move |this, item: &BrowserItem, _w, cx| {
            let beat = this.effective_insert_marker_beat();
            this.add_browser_item(item, Some(selected_id), beat, cx);
        }))
        .context_menu(move |menu, window, cx| {
            let app_rescan = app_weak.clone();
            let menu = menu
                .item(
                    PopupMenuItem::new("Rescan Plugins").on_click(move |_, _w, cx| {
                        let _ = app_rescan.update(cx, |this, cx| {
                            this.rescan_plugins(cx);
                        });
                    }),
                )
                .separator();
            append_track_plugin_submenus(menu, selected_id, &plugins, app_weak.clone(), window, cx)
        })
        // Header strip
        .child(
            panel_header()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(swatch(track_rgb(track_color)))
                        .child(panel_title(format!("Devices — {track_name}"))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(t.space.s12))
                        .child(
                            div()
                                .text_size(px(t.text.body))
                                .text_color(rgb(p.text_muted))
                                .child("Right-click to insert VST3 / CLAP / AU plugin"),
                        )
                        .child(
                            div()
                                .text_size(px(t.text.body))
                                .text_color(rgb(p.accent))
                                .child(scan_label),
                        ),
                ),
        )
        // Horizontal scrollable device chain
        .child(
            div()
                .id("devices-chain-scroll")
                .relative()
                .flex_1()
                .w_full()
                .overflow_x_scroll()
                .track_scroll(&app.devices_scroll)
                .p(px(t.space.s8))
                .flex()
                .flex_row()
                .gap(px(t.space.s8))
                .when(is_empty, |el| {
                    el.items_center().justify_center().child(
                        panel_message(
                            "Drop or right-click here to insert a VST3, CLAP, or AU plugin",
                        ),
                    )
                })
                .children(device_cards),
        )
        // As large as the chain, which starts below the header.
        .child(devices_view(&app.overlay_layout))
        .when_some(drop, |el, drop| {
            let line = drop_line(Axis::Horizontal, drop.line);
            el.child(over_chain(div()).child(line))
        })
}

/// Lies over the chain, which starts below the header of the panel.
fn over_chain<E: Styled>(el: E) -> E {
    el.absolute().top(px(theme().control.large)).bottom_0().left_0().right_0()
}

/// Tells the overlay which part of the panel shows devices. Drawn before the controls in there
/// tell it about themselves.
fn devices_view(layout: &Rc<RefCell<OverlayLayout>>) -> impl IntoElement + use<> {
    let layout = Rc::clone(layout);
    let view = canvas(
        move |bounds, _, _| {
            let mut layout = layout.borrow_mut();
            layout.devices_clip = overlay_rect(bounds);
            layout.automated_controls.clear();
            layout.device_meters.clear();
            layout.device_scopes.clear();
        },
        |_, _, _, _| {},
    );
    over_chain(view)
}

fn overlay_rect(bounds: Bounds<Pixels>) -> OverlayRect {
    OverlayRect {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        w: f32::from(bounds.size.width),
        h: f32::from(bounds.size.height),
    }
}

/// Tells the overlay to draw the parts of `control` that automation moves, over `widget`.
fn followed_by_overlay(
    widget: AnyElement,
    device_id: DeviceId,
    control: &ShownControl,
    look: AutomatedLook,
    opacity: f32,
    layout: &Rc<RefCell<OverlayLayout>>,
) -> AnyElement {
    let Some(lane) = control.lane.clone() else {
        return widget;
    };
    let layout = Rc::clone(layout);
    let (param_id, resting) = (control.param_id, control.value);
    let place = canvas(
        |_, _, _| {},
        move |bounds, _, _, _| {
            let bounds = overlay_rect(bounds);
            let control = AutomatedControl { device_id, param_id, look, bounds, opacity, lane, resting };
            layout.borrow_mut().automated_controls.push(control);
        },
    );
    div()
        .relative()
        .when(look == AutomatedLook::Fader, |el| el.h_full())
        .child(widget)
        .child(place.absolute().inset_0())
        .into_any_element()
}

fn render_device_card<H: DawHost>(
    app: &DawApp<H>,
    track_id: TrackId,
    slot: DeviceSlot,
    is_selected: bool,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let device_id = slot.id;
    let bypassed = slot.bypassed;
    let status = app.device_status(device_id);
    let is_ready = status == DeviceStatus::Ready;
    // The buttons are in the corners of the card, inside of its border.
    let button_radius = nested_radius(t.radius.large, t.stroke.thin + t.space.s4);
    let app_weak = cx.entity().downgrade();
    let press = move |this: &mut DawApp<H>, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<_>| {
        this.press_device(track_id, device_id, ev, cx);
    };
    let full_name = match slot.descriptor.vendor.as_str() {
        "" => slot.name.clone(),
        vendor => format!("{} — {vendor}", slot.name),
    };

    div()
        .id(("device-card", device_id.0))
        .flex_none()
        .min_w(px(t.devices.card_min_w))
        .h_full()
        .rounded(px(t.radius.large))
        .relative()
        .bg(rgb(if bypassed { p.bg_panel } else { p.bg_surface }))
        .border(px(t.stroke.thin))
        .border_color(rgb(match (is_selected, bypassed) {
            (true, _) => p.bright,
            (_, true) => p.border,
            _ => p.border_strong,
        }))
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, cx.listener(press))
        .on_mouse_down(MouseButton::Right, cx.listener(press))
        .test_support()
        .context_menu(move |menu, _window, cx| {
            let menu = device_menu(menu, (track_id, device_id), is_ready, bypassed, &app_weak, cx);
            append_control_commands(menu, device_id, &app_weak, cx)
        })
        // Title bar: Bypass toggle, name, and what there is to do with the device
        .child(
            div()
                .flex_none()
                .h(px(t.control.large))
                .px(px(header_end_inset()))
                .rounded_t(px(nested_radius(t.radius.large, t.stroke.thin)))
                .bg(rgb(p.bg_elevated))
                .border_b(px(t.stroke.thin))
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(t.space.s6))
                .child(header_controls(div(), cx).flex_none().child(
                    TogglePill::new(
                        ("dev-bypass", device_id.0),
                        if bypassed { "Off" } else { "On" },
                        !bypassed,
                    )
                    .radius(button_radius)
                    .active_bg(p.accent)
                    .inactive_bg(p.mute_off)
                    .on_click(cx.listener(move |this, _, _w, cx| {
                        this.toggle_device_bypass(track_id, device_id, cx);
                    })),
                ))
                .child(
                    // No wider than there is room, however wide the controls are.
                    div()
                        .id(("dev-name", device_id.0))
                        .flex_1()
                        .w(px(0.0))
                        .truncate()
                        .text_size(px(t.text.body))
                        .font_weight(t.weight.medium)
                        .text_color(rgb(if bypassed || !is_ready { p.text_muted } else { p.text_primary }))
                        .child(slot.name.clone())
                        .tooltip(move |window, cx| Tooltip::new(full_name.clone()).build(window, cx)),
                )
                .child(KindLabel::new(slot.format.badge()))
                .child(
                    header_controls(div(), cx)
                        .flex_none()
                        .flex()
                        .flex_row()
                        .gap(px(t.space.s2))
                        .when(is_ready, |el| {
                            el.child(
                                icon_button(("dev-add-control", device_id.0), "Add Controls…", t.glyph.add)
                                    .ghost()
                                    .on_click(cx.listener(move |this, _, _w, cx| {
                                        this.pick_controls(device_id, cx);
                                    })),
                            )
                            .child(
                                icon_button(
                                    ("dev-open-ui", device_id.0),
                                    "Open Plugin Editor",
                                    WrenchIcon::new(t.parts.icon, p.text_primary),
                                )
                                .ghost()
                                .on_click(cx.listener(move |this, _, _w, cx| {
                                    this.open_device_editor(track_id, device_id, cx);
                                })),
                            )
                        })
                        .child(
                            button(("dev-remove", device_id.0), t.glyph.remove)
                                .ghost()
                                .rounded(px(button_radius))
                                .on_click(cx.listener(move |this, _, _w, cx| {
                                    this.remove_device(track_id, device_id, cx);
                                })),
                        ),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(render_card_body(app, &slot, status, cx))
                .when(is_ready && slot.descriptor.kind != PluginKind::NoteEffect, |el| {
                    el.when(slot.has_scope, |el| el.child(device_scope(app, device_id)))
                        .child(device_meter(app, device_id))
                }),
        )
        // The outline is as thick as that of a selected clip. What the border lacks is drawn over
        // the content, so that selecting a card moves nothing in it.
        .when(is_selected, |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(nested_radius(t.radius.large, t.stroke.thin)))
                    .border(px(t.stroke.thick - t.stroke.thin))
                    .border_color(rgb(p.bright)),
            )
        })
}

/// The waveform of what the device puts out, which the overlay draws.
fn device_scope<H: DawHost>(app: &DawApp<H>, device_id: DeviceId) -> impl IntoElement + use<H> {
    let t = theme();
    let layout = Rc::clone(&app.overlay_layout);
    let place = canvas(
        |_, _, _| {},
        move |bounds, _, _, _| {
            let bounds = overlay_rect(bounds);
            layout.borrow_mut().device_scopes.push(ScopeSlot { device_id, bounds });
        },
    );
    div().flex_none().py(px(t.space.s8)).pr(px(t.space.s8)).child(
        div()
            .w(px(t.devices.scope_w))
            .h_full()
            .p(px(t.stroke.thin))
            .rounded(px(t.radius.small))
            .bg(rgb(t.colors.bg_dark))
            .child(place.size_full()),
    )
}

/// The level of what the device puts out, at the right of its card.
fn device_meter<H: DawHost>(app: &DawApp<H>, device_id: DeviceId) -> impl IntoElement + use<H> {
    let layout = Rc::clone(&app.overlay_layout);
    let register = move |bounds| {
        let (source, bounds) = (MeterSource::Device(device_id), overlay_rect(bounds));
        let slot = MeterSlot { source, bounds, clipped_to_scroll: true };
        layout.borrow_mut().device_meters.push(slot);
    };
    let meter = PeakMeter::new(app.device_meter(device_id)).without_marks();
    let s = theme().space;
    div()
        .flex_none()
        .py(px(s.s8))
        .pr(px(s.s8))
        .child(meter.overlay_active(app.overlay_active()).on_bounds(Rc::new(register)))
}

/// The controls, or why there are none.
fn render_card_body<H: DawHost>(
    app: &DawApp<H>,
    slot: &DeviceSlot,
    status: DeviceStatus,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    let t = theme();
    let device_id = slot.id;
    let message = |text: &'static str, color: u32| {
        let area = div().flex_1().px(px(t.space.s8)).flex().items_center().justify_center();
        area.child(panel_message(text).truncate().text_color(rgb(color)))
    };
    match status {
        DeviceStatus::Failed(reason) => {
            return message("Failed to load", t.colors.meter_red)
                .id(("dev-failed", device_id.0))
                .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx))
                .into_any_element();
        }
        DeviceStatus::Loading => return message("Loading…", t.colors.text_muted).into_any_element(),
        DeviceStatus::Ready => {}
    }
    let controls = app.shown_controls(slot);
    if controls.is_empty() {
        let text = if app.has_no_params(device_id) { "No parameters" } else { "Press + to add controls" };
        return message(text, t.colors.text_muted).into_any_element();
    }

    let rows = app.device_rows();
    // A single row is too low to move a fader in.
    let look = |kind| if rows == 1 && kind == ControlKind::Fader { ControlKind::Knob } else { kind };
    let looks: Vec<ControlKind> = controls.iter().map(|control| look(control.kind)).collect();
    let columns = columns(&looks, rows).into_iter().map(|column| {
        let cells: Vec<AnyElement> = column
            .map(|idx| render_control(app, slot, &controls[idx], looks[idx], cx).into_any_element())
            .collect();
        div().flex_none().h_full().flex().flex_col().gap(px(t.space.s8)).children(cells)
    });
    div()
        .flex_1()
        .min_h_0()
        .p(px(t.space.s8))
        .flex()
        .flex_row()
        .gap(px(t.space.s8))
        .when(slot.bypassed, |el| el.opacity(t.opacity.disabled))
        .children(columns.collect::<Vec<_>>())
        .into_any_element()
}

/// A control with the name and the value of its parameter below it.
fn render_control<H: DawHost>(
    app: &DawApp<H>,
    slot: &DeviceSlot,
    control: &ShownControl,
    look: ControlKind,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let (device_id, param_id) = (slot.id, control.param_id);
    let id = |name: &'static str| (name, u64::from(param_id));
    let is_ready = control.state == ControlState::Ready;
    let is_bare = control.lane.is_some() && app.overlay_active();
    let opacity = if slot.bypassed { t.opacity.disabled } else { 1.0 };
    let followed = |widget: AnyElement, look| {
        followed_by_overlay(widget, device_id, control, look, opacity, &app.overlay_layout)
    };
    let value_color = if control.state == ControlState::Automated { p.automation } else { p.accent };
    let app_weak = cx.entity().downgrade();
    let start_drag = cx.processor(move |this: &mut DawApp<H>, drag, _: &mut Window, cx| {
        this.begin_control_drag(device_id, param_id, drag, cx);
    });
    let reset = cx.listener(move |this, _: &MouseDownEvent, _, cx| {
        this.reset_control(device_id, param_id, cx);
    });

    let widget = match look {
        ControlKind::Knob => {
            let knob = Knob::new(id("control-knob"), control.value)
                .bipolar(control.bipolar)
                .color(value_color)
                .bare(is_bare);
            let knob = if is_ready { knob.on_drag_start(start_drag).on_double_click(reset) } else { knob };
            followed(knob.into_any_element(), AutomatedLook::Knob { bipolar: control.bipolar })
        }
        ControlKind::Fader => {
            let fader = VerticalFader::new(id("control-fader"), control.value, 0.0, 1.0).bare(is_bare);
            let fader = if is_ready { fader.on_drag_start(start_drag).on_double_click(reset) } else { fader };
            followed(fader.into_any_element(), AutomatedLook::Fader)
        }
        ControlKind::Toggle => {
            let is_on = control.value >= 0.5;
            let label = match control.text.as_ref() {
                "" if is_on => "On".into(),
                "" => "Off".into(),
                _ => control.text.clone(),
            };
            TogglePill::new(id("control-toggle"), label, is_on)
                .active_bg(value_color)
                .when(is_ready, |pill| {
                    pill.on_click(cx.listener(move |this, _, _, cx| {
                        this.set_control(device_id, param_id, if is_on { 0.0 } else { 1.0 }, cx);
                    }))
                })
                .into_any_element()
        }
        ControlKind::Menu if is_ready => {
            let (value, half_step) = (control.value, 0.5 / control.step_count.max(1) as f32);
            let field = Chooser::new(id("control-menu"), control.text.clone());
            value_menu(field, cx, |_, _| {}, move |menu, app, weak| {
                app.param_choices(device_id, param_id).into_iter().fold(menu, |menu, (choice, name)| {
                    let weak = weak.clone();
                    let is_chosen = (choice as f32 - value).abs() < half_step;
                    menu.item(PopupMenuItem::new(name).checked(is_chosen).on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.set_control(device_id, param_id, choice, cx);
                        });
                    }))
                })
            })
            .w_full()
            .into_any_element()
        }
        ControlKind::Menu => {
            daw_ui::disabled_chooser(id("control-menu"), control.text.clone()).w_full().into_any_element()
        }
    };

    let line = |text: SharedString, color: u32| {
        div()
            .w_full()
            .h(px(t.devices.line_h))
            .line_height(px(t.devices.line_h))
            .truncate()
            .text_center()
            .text_size(px(t.text.label))
            .text_color(rgb(color))
            .child(text)
    };
    let (is_fader, name) = (look == ControlKind::Fader, control.name.clone());
    let hint = match control.text.as_ref() {
        "" => name.clone(),
        _ if control.state == ControlState::Automated => format!("{name}: Automated").into(),
        text => format!("{name}: {text}").into(),
    };
    // Toggles and menus have it in them.
    let value = match (control.state, look) {
        (ControlState::Automated, _) => line("Automated".into(), p.automation),
        (_, ControlKind::Knob | ControlKind::Fader) => line(control.text.clone(), p.text_muted),
        _ => line(SharedString::default(), p.text_muted),
    };
    div()
        .id(id("control"))
        .flex_none()
        .w(px(t.devices.control_w))
        .map(|el| if is_fader { el.h_full() } else { el.h(px(t.devices.control_h)) })
        .when(control.state == ControlState::Missing, |el| el.opacity(t.opacity.disabled))
        .test_support()
        .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        .context_menu({
            let control = control.clone();
            move |menu, _, _| control_menu(menu, device_id, &control, &app_weak)
        })
        .child(
            stack(t.space.s2)
                .h_full()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .map(|el| if is_fader { el.flex_1().min_h_0() } else { el.h(px(t.slider.knob)) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(widget),
                )
                .child(line(name, p.text_primary))
                .child(value),
        )
}

/// The commands about one control.
fn control_menu<H: DawHost>(
    menu: PopupMenu,
    device_id: DeviceId,
    control: &ShownControl,
    app: &WeakEntity<DawApp<H>>,
) -> PopupMenu {
    let param_id = control.param_id;
    let item = |label: String, run: Box<dyn Fn(&mut DawApp<H>, &mut Context<DawApp<H>>)>| {
        let app = app.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = app.update(cx, |app, cx| run(app, cx));
        })
    };
    let kinds = ControlKind::ALL.into_iter().filter(|kind| kind.fits(control.step_count));
    let menu = kinds.fold(menu, |menu, kind| {
        let set = move |app: &mut DawApp<H>, cx: &mut Context<DawApp<H>>| {
            app.set_control_kind(device_id, param_id, kind, cx);
        };
        let show_as = item(format!("Show as {}", kind.label()), Box::new(set));
        menu.item(show_as.checked(kind == control.kind))
    });
    menu.separator()
        .item(item(
            "Move Back".into(),
            Box::new(move |app, cx| app.move_control(device_id, param_id, -1, cx)),
        ))
        .item(item(
            "Move Forward".into(),
            Box::new(move |app, cx| app.move_control(device_id, param_id, 1, cx)),
        ))
        .separator()
        .item(item(
            "Reset Value".into(),
            Box::new(move |app, cx| app.reset_control(device_id, param_id, cx)),
        ))
        .item(item(
            "Remove Control".into(),
            Box::new(move |app, cx| app.toggle_control(device_id, param_id, cx)),
        ))
}

/// The commands about which controls a device has.
fn append_control_commands<H: DawHost>(
    menu: PopupMenu,
    device_id: DeviceId,
    app: &WeakEntity<DawApp<H>>,
    cx: &App,
) -> PopupMenu {
    type Run<H> = fn(&mut DawApp<H>, DeviceId, &mut Context<DawApp<H>>);
    let Some(entity) = app.upgrade() else {
        return menu;
    };
    let daw = entity.read(cx);
    let Some(slot) = daw.device_slot(device_id) else {
        return menu;
    };
    let item = |label: &'static str, run: Run<H>| {
        let app = app.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = app.update(cx, |app, cx| run(app, device_id, cx));
        })
    };
    let menu = menu.separator().item(item("Add Controls…", DawApp::pick_controls));
    let menu = match daw.param_to_add(slot) {
        Some((param_id, name)) => {
            let app = app.clone();
            let add = PopupMenuItem::new(format!("Add Last Changed: {name}"));
            menu.item(add.on_click(move |_, _, cx| {
                let _ = app.update(cx, |app, cx| app.toggle_control(device_id, param_id, cx));
            }))
        }
        None => menu,
    };
    let menu = menu
        .item(item("Reset Controls", DawApp::reset_controls))
        .item(item("Save as Default Controls", DawApp::save_default_controls));
    // Only the overlay draws scopes.
    if slot.descriptor.kind == PluginKind::NoteEffect || !daw.overlay_active() {
        return menu;
    }
    menu.separator().item(item("Show Scope", DawApp::toggle_scope).checked(slot.has_scope))
}

#[cfg(test)]
mod tests {
    use daw_core::{ControlKind, DevicesConfig};

    use super::{columns, devices_panel_h, rows_for_height};

    #[test]
    fn the_panel_snaps_to_whole_rows() {
        for rows in 1..=DevicesConfig::MAX_ROWS {
            assert_eq!(rows_for_height(devices_panel_h(rows)), rows);
            assert_eq!(rows_for_height(devices_panel_h(rows) + 20.0), rows);
        }
        assert_eq!(rows_for_height(-50.0), 1);
        assert_eq!(rows_for_height(5000.0), DevicesConfig::MAX_ROWS);
    }

    #[test]
    fn controls_fill_one_column_after_the_other() {
        let knobs = [ControlKind::Knob; 5];
        assert_eq!(columns(&knobs, 1), [0..1, 1..2, 2..3, 3..4, 4..5]);
        assert_eq!(columns(&knobs, 2), [0..2, 2..4, 4..5]);
        assert_eq!(columns(&knobs, 3), [0..3, 3..5]);
        assert!(columns(&[], 2).is_empty());
    }

    #[test]
    fn a_fader_has_a_column_of_its_own() {
        use ControlKind::{Fader, Knob, Toggle};
        assert_eq!(columns(&[Knob, Fader, Fader, Toggle, Knob], 3), [0..1, 1..2, 2..3, 3..5]);
    }
}
