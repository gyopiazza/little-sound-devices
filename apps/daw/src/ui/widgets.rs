//! Thin DAW-specific wiring adapters over reusable `daw_ui` components.

use daw_core::{PluginDescriptor, PluginHost, TrackId};
use daw_ui::{
    HorizontalSlider, StudioPalette, VerticalFader, append_plugin_submenus, format_db, format_pan,
};
use gpui_kit::{
    component::{
        input::{Escape as InputEscape, Input, InputState},
        menu::PopupMenu,
    },
    *,
};

use crate::app::{DawApp, DragState};

pub const PALETTE: StudioPalette = StudioPalette::DARK;
pub const HEADER_WIDTH: f32 = 220.0;
pub const MAX_VOLUME: f32 = 1.5;

/// Horizontal volume slider wired to `DawApp::drag_state`.
pub fn volume_h_slider<H: PluginHost + Send + Sync + 'static>(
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
        .on_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
            cx.stop_propagation();
            this.begin_drag_undo("Change Volume", daw_core::FocusTarget::Track { track_id });
            this.drag_state = Some(DragState::Volume {
                track_id,
                start_val: volume,
                start_x: ev.position.x,
                start_y: ev.position.y,
                vertical: false,
                length: width,
            });
        }))
}

/// Vertical volume fader wired to `DawApp::drag_state` (stretches to fill available height).
pub fn volume_v_fader<H: PluginHost + Send + Sync + 'static>(
    id: impl Into<ElementId>,
    track_id: TrackId,
    volume: f32,
    cx: &mut Context<DawApp<H>>,
) -> VerticalFader {
    let app_weak = cx.entity().downgrade();
    VerticalFader::new(id, volume, 0.0, MAX_VOLUME)
        .unity(1.0)
        .fill_height()
        .on_mouse_down_with_travel(move |ev: &MouseDownEvent, travel, _window, cx| {
            cx.stop_propagation();
            let _ = app_weak.update(cx, |this, _cx| {
                this.begin_drag_undo("Change Volume", daw_core::FocusTarget::Track { track_id });
                this.drag_state = Some(DragState::Volume {
                    track_id,
                    start_val: volume,
                    start_x: ev.position.x,
                    start_y: ev.position.y,
                    vertical: true,
                    length: travel,
                });
            });
        })
}

/// Horizontal send level slider wired to `DawApp::drag_state` (matches full strip inner width).
pub fn send_h_slider<H: PluginHost + Send + Sync + 'static>(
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
        .fill_color(0x3D6A8A)
        .thumb_color(PALETTE.solo_active)
        .label(format!("{label} {pct}%"))
        .on_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
            cx.stop_propagation();
            this.begin_drag_undo("Change Send", daw_core::FocusTarget::Track { track_id });
            this.drag_state = Some(DragState::Send {
                track_id,
                return_id,
                start_val: amount,
                start_x: ev.position.x,
            });
        }))
}

/// Bipolar horizontal pan slider wired to `DawApp::drag_state` (matches full strip inner width).
pub fn pan_h_slider<H: PluginHost + Send + Sync + 'static>(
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
        .on_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
            cx.stop_propagation();
            this.begin_drag_undo("Change Pan", daw_core::FocusTarget::Track { track_id });
            this.drag_state = Some(DragState::Pan {
                track_id,
                start_val: pan,
                start_x: ev.position.x,
            });
        }))
}

/// Compact inline text input for in-place track/return renaming (used in Arrangement & Mixer).
pub fn inline_rename_input<H: PluginHost + Send + Sync + 'static>(
    id: impl Into<ElementId>,
    input: &Entity<InputState>,
    height: f32,
    font_size: f32,
    line_height: f32,
    centered: bool,
    cx: &mut Context<DawApp<H>>,
) -> Stateful<Div> {
    let p = PALETTE;
    let pad_x = 2.0;
    let mut field = Input::new(input)
        .appearance(false)
        .w_full()
        .px(px(pad_x))
        .py(px(0.0))
        .text_size(px(font_size))
        .line_height(px(line_height))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text_primary))
        .bg(rgb(p.bg_dark))
        .border_1()
        .border_color(rgb(p.accent))
        .rounded(px(2.0));
    if centered {
        field = field.text_center();
    }
    // `Input::h` only applies to multi-line inputs and shadows `Styled::h`, so call
    // `Styled::h` explicitly to override `Input`'s default single-line `.input_h(...)`.
    field = Styled::h(field, px(height));

    let mut container = div()
        .id(id)
        .flex_1()
        .min_w(px(24.0))
        .h(px(height))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_action(cx.listener(|this, _: &InputEscape, window, cx| {
            this.cancel_rename_track(window, cx);
        }))
        .child(field);
    // For left-aligned labels, pull the input left by border (1px) + horizontal
    // padding so the text stays at the exact same X coordinate when editing begins.
    if !centered {
        container = container.ml(px(-(pad_x + 1.0)));
    }
    container
}

/// Append plugin submenus from `daw_ui` wired to `DawApp::insert_plugin`.
pub fn append_track_plugin_submenus<H: PluginHost + Send + Sync + 'static>(
    menu: PopupMenu,
    track_id: TrackId,
    plugins: &[PluginDescriptor],
    app: WeakEntity<DawApp<H>>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    append_plugin_submenus(menu, plugins, window, cx, move |desc, _w, cx| {
        let _ = app.update(cx, |this, cx| {
            this.insert_plugin(track_id, desc, cx);
        });
    })
}
