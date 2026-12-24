//! Thin DAW-specific wiring adapters over reusable `daw_ui` components.

use daw_core::{DawHost, PluginDescriptor, TrackId};
use daw_ui::{
    HorizontalSlider, InlineTextInput, StudioPalette, VerticalFader, append_plugin_submenus,
    format_db, format_pan,
};
use gpui_kit::{
    component::{input::InputState, menu::PopupMenu},
    *,
};

use crate::app::{DawApp, DragState};

pub const PALETTE: StudioPalette = StudioPalette::DARK;
/// What a view is taken to measure before its first layout, so that it has content in it.
pub const UNMEASURED_W: f32 = 1600.0;
pub const UNMEASURED_H: f32 = 900.0;

pub fn measured_or(size: f32, unmeasured: f32) -> f32 {
    if size > 1.0 { size } else { unmeasured }
}

pub const HEADER_WIDTH: f32 = 220.0;
pub const MAX_VOLUME: f32 = daw_core::MAX_TRACK_VOLUME;

/// Horizontal volume slider wired to `DawApp::drag_state` (double-click resets to 0.0 dB).
pub fn volume_h_slider<H: DawHost>(
    id: impl Into<ElementId>,
    track_id: TrackId,
    volume: f32,
    width: f32,
    cx: &mut Context<DawApp<H>>,
) -> HorizontalSlider {
    HorizontalSlider::new(id, volume, 0.0, MAX_VOLUME)
        .unity(1.0)
        .width(width)
        .height(16.0)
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
        .fill_height()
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
    let pct = (amount.clamp(0.0, 1.0) * 100.0).round() as i32;
    HorizontalSlider::new(id, amount, 0.0, 1.0)
        .fill_width()
        .height(15.0)
        .fill_color(PALETTE.send_fill)
        .thumb_color(PALETTE.solo_active)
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
        .fill_width()
        .height(15.0)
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
    height: f32,
    font_size: f32,
    line_height: f32,
    centered: bool,
    cx: &mut Context<DawApp<H>>,
) -> InlineTextInput {
    let app_weak = cx.entity().downgrade();
    InlineTextInput::new(id, input.clone(), height)
        .font_size(font_size)
        .line_height(line_height)
        .centered(centered)
        .flush_left(!centered)
        .on_escape(move |window, cx| {
            let _ = app_weak.update(cx, |this, cx| {
                this.cancel_rename_track(window, cx);
            });
        })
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
