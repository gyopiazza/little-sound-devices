//! Thin DAW-specific wiring adapters over reusable `daw_ui` components.

use daw_core::{DawHost, PluginDescriptor, Track, TrackId, TrackKind};
use daw_ui::{
    HorizontalSlider, InlineTextInput, TogglePill, VerticalFader, append_plugin_submenus, format_db,
    format_pan, name_label, theme,
};
use gpui_kit::{
    component::{input::InputState, menu::PopupMenu},
    *,
};

use crate::app::{DawApp, DragState, RenameLocation};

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
                    this.begin_rename_track(track_id, RenameLocation::Arrangement, window, cx);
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

/// Append submenus of the plugins that fit `track_id`, wired to `DawApp::insert_plugin`.
pub fn append_track_plugin_submenus<H: DawHost>(
    menu: PopupMenu,
    track_id: TrackId,
    plugins: &[PluginDescriptor],
    app: WeakEntity<DawApp<H>>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let fitting: Vec<PluginDescriptor> = app
        .upgrade()
        .map(|app| {
            let app = app.read(cx);
            let fits = |p: &&PluginDescriptor| app.plugin_fits(p, track_id);
            plugins.iter().filter(fits).cloned().collect()
        })
        .unwrap_or_default();
    append_plugin_submenus(menu, &fitting, window, cx, move |desc, _w, cx| {
        let _ = app.update(cx, |this, cx| {
            this.insert_plugin(track_id, desc, cx);
        });
    })
}
