//! Metronome button of the transport bar, and the menu with its options.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{CountIn, MetronomeConfig, PluginHost};
use daw_host::OverlayRect;
use daw_ui::{HorizontalSlider, TogglePill, format_db};
use gpui_kit::{
    component::{
        Sizable as _,
        button::{Button, ButtonCustomVariant, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    },
    *,
};

use crate::app::{DawApp, DragState};
use crate::ui::widgets::PALETTE;

type Measured = Rc<Cell<Bounds<Pixels>>>;

/// On/off button that continues into the menu button on its right.
pub fn render_metronome_button<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let enabled = app.settings.metronome.enabled;
    let (bg, fg) = if enabled {
        (p.accent, p.bg_dark)
    } else {
        (p.bg_surface, p.text_primary)
    };
    let menu_colors = ButtonCustomVariant::new(cx)
        .color(rgb(bg).into())
        .foreground(rgb(fg).into())
        .hover(rgb(bg).into())
        .active(rgb(bg).into());
    let trigger = Measured::default();
    let entity = cx.entity().downgrade();
    let overlay_layout = Rc::clone(&app.overlay_layout);

    div()
        .flex_none()
        .flex()
        .flex_row()
        .child(
            TogglePill::new("btn-metronome", "○●", enabled)
                .active_bg(p.accent)
                .inactive_bg(p.bg_surface)
                .width(30.0)
                .height(24.0)
                .join_right()
                .on_click(cx.listener(|this, _, _w, cx| {
                    this.update_metronome(|m| m.enabled = !m.enabled, cx);
                })),
        )
        .child(
            div().relative().child(measure(&trigger)).child(
                Button::new("btn-metronome-menu")
                    .xsmall()
                    .custom(menu_colors)
                    // The variant alone draws its color as a faint tint.
                    .bg(rgb(bg))
                    .dropdown_caret(true)
                    .accessibility_label("Metronome options")
                    .w(px(16.0))
                    .h(px(24.0))
                    .p_0()
                    .rounded(px(2.0))
                    .rounded_l(px(0.0))
                    .cursor_pointer()
                    .dropdown_menu(move |menu, _w, cx| {
                        metronome_menu(menu, entity.clone(), Rc::clone(&trigger), cx)
                    })
                    .on_open_change(move |open, _w, _cx| {
                        if !open {
                            overlay_layout.borrow_mut().cutout = OverlayRect::default();
                        }
                    }),
            ),
        )
}

fn metronome_menu<H: PluginHost + Send + Sync + 'static>(
    menu: PopupMenu,
    app: WeakEntity<DawApp<H>>,
    trigger: Measured,
    cx: &App,
) -> PopupMenu {
    let Some(config) = app.upgrade().map(|app| app.read(cx).settings.metronome) else {
        return menu;
    };
    let change = |change: fn(&mut MetronomeConfig, CountIn), count_in: CountIn| {
        let app = app.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = app.update(cx, |app, cx| {
                app.update_metronome(|m| change(m, count_in), cx);
            });
        }
    };

    let mut menu = menu.label("Count-In");
    for count_in in CountIn::ALL {
        menu = menu.item(
            PopupMenuItem::new(count_in.label())
                .checked(config.count_in == count_in)
                .on_click(change(|m, count_in| m.count_in = count_in, count_in)),
        );
    }
    let slider = Measured::default();
    menu.separator()
        .item(
            PopupMenuItem::new("Enable Only While Recording")
                .checked(config.only_while_recording)
                .on_click(change(
                    |m, _| m.only_while_recording = !m.only_while_recording,
                    config.count_in,
                )),
        )
        .separator()
        .label("Volume")
        .item(
            PopupMenuItem::element(move |_w, cx| {
                div()
                    .relative()
                    .flex_1()
                    .children(app.upgrade().map(|app| volume_slider(&app, &slider, cx)))
                    .child(measure(&slider))
                    .child(cut_out_of_overlay(&app, &trigger))
            })
            // Not a command: clicking the slider must not close the menu.
            .disabled(true),
        )
}

fn volume_slider<H: PluginHost + Send + Sync + 'static>(
    app: &Entity<DawApp<H>>,
    measured: &Measured,
    cx: &App,
) -> impl IntoElement + use<H> {
    let volume = app.read(cx).settings.metronome.volume;
    let (dragged, reset) = (app.clone(), app.clone());
    let measured = Rc::clone(measured);
    HorizontalSlider::new("metronome-volume", volume, 0.0, 1.0)
        .fill_width()
        .height(16.0)
        .label(format!("{} dB", format_db(volume)))
        .on_double_click(move |_, _w, cx| {
            reset.update(cx, |app, cx| {
                app.update_metronome(|m| m.volume = MetronomeConfig::DEFAULT_VOLUME, cx);
            });
        })
        .on_mouse_down(move |ev, _w, cx| {
            cx.stop_propagation();
            dragged.update(cx, |app, _| {
                app.drag_state = Some(DragState::MetronomeVolume {
                    start_val: volume,
                    start_x: ev.position.x,
                    length: f32::from(measured.get().size.width).max(1.0),
                });
            });
        })
}

/// Keep the playhead, counters and meters, which are drawn above GPUI, out of the open menu.
///
/// Belongs in the last row: the menu spans from below its trigger to the padding around it.
fn cut_out_of_overlay<H: PluginHost + Send + Sync + 'static>(
    app: &WeakEntity<DawApp<H>>,
    trigger: &Measured,
) -> impl IntoElement + use<H> {
    let (app, trigger) = (app.clone(), Rc::clone(trigger));
    canvas(
        move |row, window, cx| {
            let Some(app) = app.upgrade() else {
                return;
            };
            let rem = window.rem_size();
            let top_left = trigger.get().bottom_left();
            let bottom_right = row.bottom_right() + point(rem * 0.75, rem * 0.25);
            app.read(cx).overlay_layout.borrow_mut().cutout = OverlayRect {
                x: f32::from(top_left.x) - 1.0,
                y: f32::from(top_left.y),
                w: f32::from(bottom_right.x - top_left.x) + 2.0,
                h: f32::from(bottom_right.y - top_left.y) + 1.0,
            };
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

fn measure(into: &Measured) -> impl IntoElement + use<> {
    let into = Rc::clone(into);
    canvas(move |bounds, _, _| into.set(bounds), |_, _, _, _| {})
        .absolute()
        .inset_0()
}
