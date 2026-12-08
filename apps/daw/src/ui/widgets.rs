//! Reusable Ableton-inspired dark studio palette, formatting helpers, and
//! lightweight zero-overhead interactive controls (sliders, faders, meters, menus).

use daw_core::{MeterLevel, PluginDescriptor, PluginFormat, TrackColor, TrackId};
use gpui_kit::{
    component::menu::{PopupMenu, PopupMenuItem},
    *,
};

use crate::app::{DawApp, DragState};

// Ableton Live–inspired dark studio palette
pub const BG_DARK: u32 = 0x1A1C1F;
pub const BG_PANEL: u32 = 0x222428;
pub const BG_SURFACE: u32 = 0x2B2E33;
pub const BG_ELEVATED: u32 = 0x33373E;
pub const BG_SELECTED: u32 = 0x383D47;
pub const BORDER: u32 = 0x3A3E45;
pub const BORDER_STRONG: u32 = 0x4C525C;
pub const ACCENT: u32 = 0xE8A85A;
pub const ACCENT_DIM: u32 = 0x6E512E;
pub const TEXT_PRIMARY: u32 = 0xE2E5EA;
pub const TEXT_MUTED: u32 = 0x8E95A0;
pub const MUTE_ACTIVE: u32 = 0xE8A85A;
pub const MUTE_OFF: u32 = 0x454A52;
pub const SOLO_ACTIVE: u32 = 0x4B9CD3;
pub const METER_GREEN: u32 = 0x52B788;
pub const METER_AMBER: u32 = 0xE8A85A;
pub const METER_RED: u32 = 0xE05A5A;

pub const HEADER_WIDTH: f32 = 220.0;
pub const MAX_VOLUME: f32 = 1.5;

#[inline]
pub fn track_rgb(color: TrackColor) -> Rgba {
    rgb(color.0)
}

/// Format linear gain `0.0..=1.5` as decibels (`-∞`, `-6.0 dB`, `0.0 dB`, `+3.5 dB`).
pub fn format_db(gain: f32) -> String {
    if gain <= 0.0005 {
        "-inf".to_string()
    } else {
        let db = 20.0 * gain.log10();
        if db >= 0.0 {
            format!("+{db:.1}")
        } else {
            format!("{db:.1}")
        }
    }
}

/// Format stereo pan `-1.0..=1.0` as `50L`, `C`, `50R`.
pub fn format_pan(pan: f32) -> String {
    if pan.abs() < 0.02 {
        "C".to_string()
    } else if pan < 0.0 {
        format!("{}L", (-pan * 50.0).round() as i32)
    } else {
        format!("{}R", (pan * 50.0).round() as i32)
    }
}

/// Compact horizontal volume slider used inside the 220px right-anchored track headers.
pub fn render_h_volume_slider(
    id: impl Into<ElementId>,
    track_id: TrackId,
    volume: f32,
    width: f32,
    cx: &mut Context<DawApp>,
) -> impl IntoElement {
    let norm = (volume / MAX_VOLUME).clamp(0.0, 1.0);
    let fill_w = (norm * width).max(0.0);
    let unity_x = (1.0 / MAX_VOLUME) * width;
    let db_label = format_db(volume);

    div()
        .id(id)
        .relative()
        .w(px(width))
        .h(px(16.0))
        .rounded(px(2.0))
        .bg(rgb(BG_DARK))
        .border_1()
        .border_color(rgb(BORDER))
        .cursor_ew_resize()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.drag_state = Some(DragState::Volume {
                    track_id,
                    start_val: volume,
                    start_x: ev.position.x,
                    start_y: ev.position.y,
                    vertical: false,
                    length: width,
                });
            }),
        )
        // Filled bar
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(fill_w))
                .bg(rgb(ACCENT_DIM)),
        )
        // Unity 0 dB tick
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(unity_x))
                .w(px(1.0))
                .bg(rgb(BORDER_STRONG)),
        )
        // Thumb line
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px((fill_w - 1.0).max(0.0)))
                .w(px(2.0))
                .bg(rgb(ACCENT)),
        )
        // dB readout
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .text_color(rgb(TEXT_PRIMARY))
                .child(db_label),
        )
}

/// Vertical volume fader for Mixer channel strips.
pub fn render_v_fader(
    id: impl Into<ElementId>,
    track_id: TrackId,
    volume: f32,
    height: f32,
    cx: &mut Context<DawApp>,
) -> impl IntoElement {
    let norm = (volume / MAX_VOLUME).clamp(0.0, 1.0);
    let thumb_h = 10.0;
    let usable_h = (height - thumb_h).max(1.0);
    let thumb_top = (1.0 - norm) * usable_h;
    let unity_top = (1.0 - (1.0 / MAX_VOLUME)) * usable_h + thumb_h * 0.5;

    div()
        .id(id)
        .relative()
        .w(px(22.0))
        .h(px(height))
        .flex()
        .items_center()
        .justify_center()
        .cursor_ns_resize()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.drag_state = Some(DragState::Volume {
                    track_id,
                    start_val: volume,
                    start_x: ev.position.x,
                    start_y: ev.position.y,
                    vertical: true,
                    length: usable_h,
                });
            }),
        )
        // Groove
        .child(
            div()
                .w(px(4.0))
                .h_full()
                .rounded(px(2.0))
                .bg(rgb(BG_DARK))
                .border_1()
                .border_color(rgb(BORDER)),
        )
        // Unity 0 dB tick
        .child(
            div()
                .absolute()
                .top(px(unity_top))
                .left(px(1.0))
                .right(px(1.0))
                .h(px(1.0))
                .bg(rgb(BORDER_STRONG)),
        )
        // Fader cap
        .child(
            div()
                .absolute()
                .top(px(thumb_top))
                .left(px(2.0))
                .right(px(2.0))
                .h(px(thumb_h))
                .rounded(px(2.0))
                .bg(rgb(0xC8CDD6))
                .border_1()
                .border_color(rgb(BG_DARK))
                .flex()
                .items_center()
                .justify_center()
                .child(div().w_full().h(px(1.5)).bg(rgb(BG_DARK))),
        )
}

/// Real-time stereo peak meter (two thin vertical L/R bars).
pub fn render_stereo_meter(level: MeterLevel, height: f32) -> impl IntoElement {
    let l_norm = level.left.clamp(0.0, 1.2) / 1.2;
    let r_norm = level.right.clamp(0.0, 1.2) / 1.2;
    let l_h = l_norm * height;
    let r_h = r_norm * height;

    let bar_color = |v: f32| -> Rgba {
        if v >= 1.0 {
            rgb(METER_RED)
        } else if v >= 0.75 {
            rgb(METER_AMBER)
        } else {
            rgb(METER_GREEN)
        }
    };

    div()
        .flex()
        .flex_row()
        .gap(px(2.0))
        .h(px(height))
        .p(px(1.0))
        .rounded(px(2.0))
        .bg(rgb(BG_DARK))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .relative()
                .w(px(5.0))
                .h_full()
                .bg(rgb(0x141619))
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(l_h))
                        .bg(bar_color(level.left)),
                ),
        )
        .child(
            div()
                .relative()
                .w(px(5.0))
                .h_full()
                .bg(rgb(0x141619))
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(r_h))
                        .bg(bar_color(level.right)),
                ),
        )
}

/// Compact horizontal Send level control (`A`, `B`, ...).
pub fn render_send_slider<T: Into<ElementId>>(
    id: T,
    label: String,
    track_id: TrackId,
    return_id: TrackId,
    amount: f32,
    cx: &mut Context<DawApp>,
) -> impl IntoElement + use<T> {
    let width = 68.0;
    let fill_w = (amount.clamp(0.0, 1.0) * width).max(0.0);
    let pct = (amount.clamp(0.0, 1.0) * 100.0).round() as i32;

    div()
        .id(id)
        .relative()
        .w(px(width))
        .h(px(14.0))
        .rounded(px(2.0))
        .bg(rgb(BG_DARK))
        .border_1()
        .border_color(rgb(BORDER))
        .cursor_ew_resize()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.drag_state = Some(DragState::Send {
                    track_id,
                    return_id,
                    start_val: amount,
                    start_x: ev.position.x,
                });
            }),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(fill_w))
                .bg(rgb(0x3D6A8A)),
        )
        .child(
            div()
                .relative()
                .size_full()
                .px(px(3.0))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(9.0))
                .text_color(rgb(TEXT_PRIMARY))
                .child(label)
                .child(format!("{pct}%")),
        )
}

/// Compact horizontal Pan control (`L` / `C` / `R`).
pub fn render_pan_slider(
    id: impl Into<ElementId>,
    track_id: TrackId,
    pan: f32,
    cx: &mut Context<DawApp>,
) -> impl IntoElement {
    let width = 68.0;
    let center = width * 0.5;
    let norm = ((pan + 1.0) * 0.5).clamp(0.0, 1.0);
    let pos = norm * width;
    let (fill_left, fill_w) = if pos >= center {
        (center, pos - center)
    } else {
        (pos, center - pos)
    };

    div()
        .id(id)
        .relative()
        .w(px(width))
        .h(px(15.0))
        .rounded(px(2.0))
        .bg(rgb(BG_DARK))
        .border_1()
        .border_color(rgb(BORDER))
        .cursor_ew_resize()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.drag_state = Some(DragState::Pan {
                    track_id,
                    start_val: pan,
                    start_x: ev.position.x,
                });
            }),
        )
        // Center tick
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(center))
                .w(px(1.0))
                .bg(rgb(BORDER_STRONG)),
        )
        // Pan fill from center
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(fill_left))
                .w(px(fill_w))
                .bg(rgb(ACCENT_DIM)),
        )
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.5))
                .text_color(rgb(TEXT_PRIMARY))
                .child(format_pan(pan)),
        )
}

/// Append `"Insert VST3"`, `"Insert CLAP"`, `"Insert AU"` submenus to a `PopupMenu`.
pub fn append_plugin_submenus(
    mut menu: PopupMenu,
    track_id: TrackId,
    plugins: &[PluginDescriptor],
    app: WeakEntity<DawApp>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let formats = [
        ("VST3", PluginFormat::Vst3),
        ("CLAP", PluginFormat::Clap),
        ("AU", PluginFormat::AudioUnit),
    ];

    for (label, fmt) in formats {
        let matching: Vec<PluginDescriptor> = plugins
            .iter()
            .filter(|p| p.format == fmt)
            .cloned()
            .collect();
        let app_weak = app.clone();
        menu = menu.submenu(
            format!("Add {label} ({})", matching.len()),
            window,
            cx,
            move |mut sub, _w, _cx| {
                if matching.is_empty() {
                    sub = sub.item(PopupMenuItem::new("No plugins found").disabled(true));
                } else {
                    for desc in matching.iter().cloned() {
                        let app_handle = app_weak.clone();
                        let name = desc.name.clone();
                        sub = sub.item(PopupMenuItem::new(name).on_click(
                            move |_, _w, cx| {
                                let _ = app_handle.update(cx, |this, cx| {
                                    this.insert_plugin(track_id, desc.clone(), cx);
                                });
                            },
                        ));
                    }
                }
                sub
            },
        );
    }
    menu
}
