//! Thin DAW-specific wiring adapters over reusable `daw_ui` components.

use daw_core::{DawHost, DeviceId, PluginDescriptor, Project, Track, TrackColor, TrackId, TrackKind};
use daw_ui::{
    Chooser, HorizontalSlider, InlineTextInput, TogglePill, VerticalFader, append_plugin_submenus, drag_preview,
    format_db, format_pan, name_label, theme, track_rgb,
};
use gpui_kit::{
    component::{
        input::InputState,
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    },
    *,
};

use crate::app::{DawApp, DragState, MidiNoteResizeEdge, TrackMove, TrackPanel, devices_noun};

/// What a view is taken to measure before its first layout, so that it has content in it.
pub const UNMEASURED_W: f32 = 1600.0;
pub const UNMEASURED_H: f32 = 900.0;

pub fn measured_or(size: f32, unmeasured: f32) -> f32 {
    if size > 1.0 { size } else { unmeasured }
}

pub const MAX_VOLUME: f32 = daw_core::MAX_TRACK_VOLUME;

/// Horizontal volume slider wired to `DawApp::drag_state` (double-click resets to 0.0 dB).
pub fn volume_h_slider<H: DawHost>(
    id: impl Into<ElementId>,
    track_id: TrackId,
    volume: f32,
    cx: &mut Context<DawApp<H>>,
) -> HorizontalSlider {
    HorizontalSlider::new(id, volume, 0.0, MAX_VOLUME)
        .unity(1.0)
        .label(format_db(volume))
        .on_double_click(cx.listener(move |this, _ev: &MouseDownEvent, _window, cx| {
            this.reset_track_volume(track_id, cx);
        }))
        .on_drag_start(cx.processor(move |this, drag, _window, _cx| {
            this.begin_drag_undo("Change Volume", daw_core::FocusTarget::Track { track_id });
            this.drag.state = Some(DragState::Volume { track_id, drag });
        }))
}

/// Vertical volume fader wired to `DawApp::drag_state` (double-click resets to 0.0 dB).
pub fn volume_v_fader<H: DawHost>(
    id: impl Into<ElementId>,
    track_id: TrackId,
    volume: f32,
    cx: &mut Context<DawApp<H>>,
) -> VerticalFader {
    VerticalFader::new(id, volume, 0.0, MAX_VOLUME)
        .unity(1.0)
        .on_double_click(cx.listener(move |this, _ev: &MouseDownEvent, _window, cx| {
            this.reset_track_volume(track_id, cx);
        }))
        .on_drag_start(cx.processor(move |this, drag, _window, _cx| {
            this.begin_drag_undo("Change Volume", daw_core::FocusTarget::Track { track_id });
            this.drag.state = Some(DragState::Volume { track_id, drag });
        }))
}

/// Horizontal send level slider wired to `DawApp::drag_state` (double-click resets to 0%).
pub fn send_h_slider<H: DawHost>(
    id: impl Into<ElementId>,
    label: &str,
    track_id: TrackId,
    return_id: TrackId,
    amount: f32,
    cx: &mut Context<DawApp<H>>,
) -> HorizontalSlider {
    let t = theme();
    let pct = (amount.clamp(0.0, 1.0) * 100.0).round() as i32;
    HorizontalSlider::new(id, amount, 0.0, 1.0)
        .fill_color(t.colors.send_fill)
        .thumb_color(t.colors.solo_active)
        .label(format!("{label} {pct}%"))
        .on_double_click(cx.listener(move |this, _ev: &MouseDownEvent, _window, cx| {
            this.reset_send(track_id, return_id, cx);
        }))
        .on_drag_start(cx.processor(move |this, drag, _window, _cx| {
            this.begin_drag_undo("Change Send", daw_core::FocusTarget::Track { track_id });
            this.drag.state = Some(DragState::Send {
                track_id,
                return_id,
                drag,
            });
        }))
}

/// Bipolar horizontal pan slider wired to `DawApp::drag_state` (double-click resets to Center).
pub fn pan_h_slider<H: DawHost>(
    id: impl Into<ElementId>,
    track_id: TrackId,
    pan: f32,
    cx: &mut Context<DawApp<H>>,
) -> HorizontalSlider {
    HorizontalSlider::new(id, pan, -1.0, 1.0)
        .bipolar()
        .label(format_pan(pan))
        .on_double_click(cx.listener(move |this, _ev: &MouseDownEvent, _window, cx| {
            this.reset_track_pan(track_id, cx);
        }))
        .on_drag_start(cx.processor(move |this, drag, _window, _cx| {
            this.begin_drag_undo("Change Pan", daw_core::FocusTarget::Track { track_id });
            this.drag.state = Some(DragState::Pan { track_id, drag });
        }))
}

/// Compact inline text input for in-place track/return renaming (used in Arrangement & Mixer).
pub fn inline_rename_input<H: DawHost>(
    id: impl Into<ElementId>,
    input: &Entity<InputState>,
    centered: bool,
    cx: &mut Context<DawApp<H>>,
) -> InlineTextInput {
    let app_weak = cx.entity().downgrade();
    InlineTextInput::new(id, input.clone(), theme().control.small)
        .centered(centered)
        .flush_left(!centered)
        .on_escape(move |window, cx| {
            let _ = app_weak.update(cx, |this, cx| {
                this.cancel_rename_track(window, cx);
            });
        })
}

/// Name of a track in the arrangement: double-click to edit it, except for the Master.
pub fn track_name<H: DawHost>(
    track: &Track,
    rename_input: Option<&Entity<InputState>>,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    let track_id = track.id;
    if let Some(input) = rename_input {
        return inline_rename_input(("arr-rename-input", track_id.0), input, false, cx)
            .into_any_element();
    }
    let label = name_label(("arr-track-name", track_id.0), track.name.clone());
    if track.kind == TrackKind::Master {
        return label.font_weight(theme().weight.strong).into_any_element();
    }
    label
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                if ev.click_count >= 2 {
                    cx.stop_propagation();
                    this.begin_rename_track(track_id, TrackPanel::Arrangement, window, cx);
                }
            }),
        )
        .into_any_element()
}

/// Shows whether a track is heard.
pub fn mute_pill<H: DawHost>(
    id: &'static str,
    label: String,
    track: &Track,
    cx: &mut Context<DawApp<H>>,
) -> TogglePill {
    let t = theme();
    let track_id = track.id;
    track_pill((id, track_id.0), label, !track.muted, t.colors.mute_active)
        .width(t.parts.mute_w)
        .on_click(cx.listener(move |this, _, _w, cx| {
            cx.stop_propagation();
            this.toggle_mute(track_id, cx);
        }))
}

/// Shift-click keeps the other tracks soloed.
pub fn solo_pill<H: DawHost>(
    id: &'static str,
    track: &Track,
    cx: &mut Context<DawApp<H>>,
) -> TogglePill {
    let track_id = track.id;
    track_pill((id, track_id.0), "S", track.soloed, theme().colors.solo_active).on_click(
        cx.listener(move |this, ev: &ClickEvent, _w, cx| {
            cx.stop_propagation();
            this.toggle_solo(track_id, ev.modifiers().shift, cx);
        }),
    )
}

/// Shift-click keeps the other tracks armed.
pub fn arm_pill<H: DawHost>(
    id: &'static str,
    track: &Track,
    cx: &mut Context<DawApp<H>>,
) -> TogglePill {
    let t = theme();
    let track_id = track.id;
    track_pill((id, track_id.0), t.glyph.record, track.armed, t.colors.arm_active).on_click(
        cx.listener(move |this, ev: &ClickEvent, _w, cx| {
            cx.stop_propagation();
            this.toggle_armed(track_id, ev.modifiers().shift, cx);
        }),
    )
}

fn track_pill(
    id: (&'static str, u64),
    label: impl Into<SharedString>,
    active: bool,
    active_bg: u32,
) -> TogglePill {
    TogglePill::new(id, label, active).active_bg(active_bg).width(theme().parts.toggle_w)
}

/// Append submenus of the plugins that fit `track_id`, wired to `DawApp::insert_plugin`, below a
/// command that pastes copied devices, if there are any.
pub fn append_track_plugin_submenus<H: DawHost>(
    menu: PopupMenu,
    track_id: TrackId,
    plugins: &[PluginDescriptor],
    app: WeakEntity<DawApp<H>>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (fitting, copied): (Vec<PluginDescriptor>, usize) = app
        .upgrade()
        .map(|app| {
            let app = app.read(cx);
            let fits = |p: &&PluginDescriptor| app.plugin_fits(p, track_id);
            (plugins.iter().filter(fits).cloned().collect(), app.devices_to_paste(track_id))
        })
        .unwrap_or_default();
    let menu = if copied > 0 {
        let app = app.clone();
        let item = PopupMenuItem::new(format!("Paste {}", devices_noun(copied)));
        let item = item.on_click(move |_, _w, cx| {
            let _ = app.update(cx, |this, cx| this.paste_devices(track_id, cx));
        });
        menu.item(item).separator()
    } else {
        menu
    };
    append_plugin_submenus(menu, &fitting, window, cx, move |desc, _w, cx| {
        let _ = app.update(cx, |this, cx| {
            this.insert_plugin(track_id, desc, cx);
        });
    })
}

/// The commands about one device, wherever it is shown, and those selected together with it.
pub fn device_menu<H: DawHost>(
    menu: PopupMenu,
    (track_id, device_id): (TrackId, DeviceId),
    has_editor: bool,
    bypassed: bool,
    app: &WeakEntity<DawApp<H>>,
    cx: &App,
) -> PopupMenu {
    type Run<H> = fn(&mut DawApp<H>, TrackId, DeviceId, &mut Context<DawApp<H>>);
    let item = |label: String, run: Run<H>| {
        let app = app.clone();
        PopupMenuItem::new(label).on_click(move |_, _w, cx| {
            let _ = app.update(cx, |this, cx| run(this, track_id, device_id, cx));
        })
    };
    let count = app.upgrade().map_or(1, |app| app.read(cx).devices_to_change(device_id).len());
    let noun = devices_noun(count);
    let menu = if has_editor {
        menu.item(item("Open Plugin Editor".into(), DawApp::open_device_editor))
    } else {
        menu
    };
    let bypass = if bypassed { "Enable" } else { "Bypass" };
    menu.item(item(format!("{bypass} {noun}"), DawApp::toggle_device_bypass))
        .separator()
        .item(item(format!("Cut {noun}"), |app, _, id, cx| {
            app.cut_devices(&app.devices_to_change(id), cx);
        }))
        .item(item(format!("Copy {noun}"), |app, _, id, cx| {
            app.copy_devices(&app.devices_to_change(id), cx);
        }))
        .item(item(format!("Duplicate {noun}"), |app, _, id, cx| {
            app.duplicate_devices(&app.devices_to_change(id), cx);
        }))
        .item(item(format!("Remove {noun}"), DawApp::remove_device))
}

/// What commands on a track call it, or the tracks selected together with it.
pub fn track_noun(project: &Project, track_id: TrackId) -> &'static str {
    let is_return = |id| project.track(id).is_some_and(|track| track.kind == TrackKind::Return);
    let mut tracks = project.tracks_to_change(track_id);
    tracks.retain(|id| *id != Project::MASTER_ID);
    match (tracks.iter().all(|id| is_return(*id)), tracks.len() > 1) {
        (true, true) => "Return Tracks",
        (true, false) => "Return Track",
        (false, true) => "Tracks",
        (false, false) => "Track",
    }
}

/// See [`track_noun`].
pub fn track_noun_in<H: DawHost>(
    app: &WeakEntity<DawApp<H>>,
    track_id: TrackId,
    cx: &App,
) -> &'static str {
    app.upgrade().map_or("Track", |app| track_noun(&app.read(cx).project, track_id))
}

/// The switch for MPE, which only MIDI Tracks have.
pub fn append_mpe_switch<H: DawHost>(
    menu: PopupMenu,
    track_id: TrackId,
    app: &WeakEntity<DawApp<H>>,
    cx: &App,
) -> PopupMenu {
    let entity = app.upgrade();
    let track = entity.as_ref().and_then(|app| app.read(cx).project.track(track_id));
    let Some(track) = track.filter(|track| track.kind == TrackKind::Midi) else {
        return menu;
    };
    let app = app.clone();
    let item = PopupMenuItem::new("MPE").checked(track.routing.mpe);
    menu.item(item.on_click(move |_, _w, cx| {
        let _ = app.update(cx, |app, cx| app.toggle_mpe(track_id, cx));
    }))
}

/// The moves that are possible for a track, called as they look in `panel`.
pub fn append_track_moves<H: DawHost>(
    menu: PopupMenu,
    track_id: TrackId,
    panel: TrackPanel,
    app: &WeakEntity<DawApp<H>>,
    cx: &App,
) -> PopupMenu {
    let Some(entity) = app.upgrade() else {
        return menu;
    };
    let project = &entity.read(cx).project;
    let noun = track_noun(project, track_id);
    let moves = TrackMove::ALL.into_iter().filter(|to| to.is_possible(project, track_id));
    moves.fold(menu, |menu, to| {
        let app = app.clone();
        let item = PopupMenuItem::new(format!("Move {noun} {}", to.direction(panel)));
        menu.item(item.on_click(move |_, _w, cx| {
            let _ = app.update(cx, |app, cx| app.move_track_to(track_id, to, cx));
        }))
    })
}

/// Marks what is in `el` as controls of a track or device: a press on them drags neither, and leaves
/// it selected with others, which they change too.
pub fn header_controls<H: DawHost>(el: Div, cx: &mut Context<DawApp<H>>) -> Div {
    el.on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.drag.pressed_control = true))
}

/// Follows the pointer while tracks or devices are dragged, in the colour of their track.
pub fn move_preview(label: &str, color: TrackColor) -> Div {
    let t = theme();
    drag_preview()
        .max_w(px(t.timeline.header_w))
        .h(px(t.arrangement.track_collapsed_h))
        .px(px(t.space.s8))
        .rounded(px(t.radius.medium))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(t.space.s6))
        .child(
            div()
                .flex_none()
                .w(px(t.parts.color_strip))
                .h(px(t.control.small))
                .rounded(px(t.radius.small))
                .bg(track_rgb(color)),
        )
        .child(div().truncate().font_weight(t.weight.medium).child(label.to_string()))
}

/// Shows the gap that something dragged would land in, across tracks or devices that are next to each
/// other along `axis`.
pub fn drop_line(axis: Axis, start: f32) -> Div {
    let t = theme();
    let line = div().absolute().bg(rgb(t.colors.accent));
    match axis {
        Axis::Vertical => line.top(px(start)).left_0().right_0().h(px(t.stroke.thick)),
        Axis::Horizontal => line.left(px(start)).top_0().bottom_0().w(px(t.stroke.thick)),
    }
}

/// Give `field` a menu to pick its value from. `prepare` runs before `build` adds the items.
///
/// The playhead, counters and meters are drawn above GPUI, so they are hidden while it is open.
pub fn value_menu<H: DawHost>(
    field: Chooser,
    cx: &Context<DawApp<H>>,
    prepare: impl Fn(&mut DawApp<H>, &mut Context<DawApp<H>>) + 'static,
    build: impl Fn(PopupMenu, &DawApp<H>, &WeakEntity<DawApp<H>>) -> PopupMenu + 'static,
) -> Div {
    let app = cx.entity().downgrade();
    let opened = app.clone();
    let menu = field
        .dropdown_menu(move |menu, _, cx| {
            let Some(entity) = app.upgrade() else {
                return menu;
            };
            let open_menus = entity.read(cx).open_menus.clone();
            open_menus.opened(cx.entity().downgrade());
            entity.read(cx).overlay_layout.borrow_mut().occluded = true;
            // Also when its field is gone, because its track was deleted for example.
            let closed = app.clone();
            cx.on_release(move |_, cx| {
                open_menus.forget_closed();
                let _ = closed.update(cx, |app, cx| app.notify_transport(cx));
            })
            .detach();
            let menu = menu.scrollable(true).max_h(px(theme().menu.max_h));
            build(menu, entity.read(cx), &app)
        })
        .on_open_change(move |open, _, cx| {
            if *open {
                let _ = opened.update(cx, |app, cx| prepare(app, cx));
            }
        });
    // The menu lays its field out as wide as it needs to be, not as wide as there is room.
    div().min_w_0().flex().flex_col().child(menu)
}

/// Something on a timeline whose edges can be dragged, in pixels.
pub struct ResizableSpan<T> {
    pub item: T,
    pub left: f32,
    pub right: f32,
    /// Width of the zones at its start and end that resize it.
    pub edges: (f32, f32),
}

/// Which of the `selected` spans a press at `x` resizes, whatever lies over it. `on_other_edge` is
/// whether the press is where something else is resized: there, a selected edge right beside it is
/// meant.
pub fn selected_edge_at<T>(
    selected: impl IntoIterator<Item = ResizableSpan<T>>,
    x: f32,
    on_other_edge: bool,
) -> Option<(T, MidiNoteResizeEdge)> {
    let mut closest: Option<((bool, f32), T, MidiNoteResizeEdge)> = None;
    for ResizableSpan { item, left, right, edges } in selected {
        let start = (x - left, edges.0, MidiNoteResizeEdge::Start);
        let end = (right - x, edges.1, MidiNoteResizeEdge::End);
        // How far inside of the edge that is.
        let hit = [start, end]
            .into_iter()
            .filter(|&(inside, width, _)| inside.abs() <= width && (inside >= 0.0 || on_other_edge))
            .map(|(inside, _, edge)| ((inside < 0.0, inside.abs()), edge))
            .min_by(|(a, _), (b, _)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        if let Some((rank, edge)) = hit
            && closest.as_ref().is_none_or(|(best, ..)| rank < *best)
        {
            closest = Some((rank, item, edge));
        }
    }
    closest.map(|(_, item, edge)| (item, edge))
}
