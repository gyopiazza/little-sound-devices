//! Browser panel: search field, sidebar of views and folders, result list, sample preview.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use daw_core::{PluginHost, PluginKind};
use daw_ui::{HorizontalSlider, KindLabel, TogglePill, format_db, paint_waveform_segment};
use daw_host::OverlayRect;
use gpui_kit::{
    component::{
        Icon, IconName, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::{Enter, Escape, Input, MoveDown, MoveUp},
        menu::{ContextMenuExt as _, PopupMenuItem},
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::actions::DeleteSelection;
use crate::app::{BrowserRow, BrowserView, DawApp, DragState, EntryKind};
use crate::ui::widgets::PALETTE;

const SIDEBAR_W: f32 = 92.0;
const ROW_H: f32 = 22.0;
const INDENT: f32 = 12.0;
const WAVEFORM_H: f32 = 30.0;

/// Name of a library view, also used as the title of its results.
const fn library_view_name(view: BrowserView) -> &'static str {
    match view {
        BrowserView::All => "All",
        BrowserView::Plugins => "Plugins",
        BrowserView::Samples => "Samples",
        BrowserView::Midi => "MIDI",
        BrowserView::Place(_) => "",
    }
}

pub fn render_browser_panel<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let browser = &app.browser;

    div()
        .id("daw-browser-panel")
        .key_context("Browser")
        .track_focus(&browser.focus_handle)
        .size_full()
        .bg(rgb(p.bg_panel))
        .flex()
        .flex_col()
        .overflow_hidden()
        // The search field turns these keys into actions, the list below receives them as is.
        .capture_action(cx.listener(|this, _: &MoveDown, _w, cx| {
            cx.stop_propagation();
            this.move_browser_selection(true, cx);
        }))
        .capture_action(cx.listener(|this, _: &MoveUp, _w, cx| {
            cx.stop_propagation();
            this.move_browser_selection(false, cx);
        }))
        .capture_action(cx.listener(|this, _: &Enter, _w, cx| {
            cx.stop_propagation();
            this.load_selected_browser_row(cx);
        }))
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.escape_browser(window, cx);
        }))
        // Backspace here must not delete what is selected in the arrangement.
        .on_action(|_: &DeleteSelection, _w, _cx| {})
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
            // Not while typing: left and right move the text cursor.
            if ev.keystroke.modifiers.modified() || !this.browser.focus_handle.is_focused(window) {
                return;
            }
            match ev.keystroke.key.as_str() {
                "down" => this.move_browser_selection(true, cx),
                "up" => this.move_browser_selection(false, cx),
                "right" => this.open_selected_browser_row(true, cx),
                "left" => this.open_selected_browser_row(false, cx),
                "enter" => this.load_selected_browser_row(cx),
                "escape" => this.escape_browser(window, cx),
                _ => return,
            }
            cx.stop_propagation();
        }))
        // Folders dropped from the OS become places.
        .drag_over::<ExternalPaths>(move |style, _, _, _| {
            style.border_2().border_color(rgb(p.accent))
        })
        .on_drop(cx.listener(|this, paths: &ExternalPaths, _w, cx| {
            this.add_browser_folders(paths.paths().to_vec(), cx);
        }))
        .child(
            div()
                .flex_none()
                .p(px(6.0))
                .border_b_1()
                .border_color(rgb(p.border))
                .child(
                    Input::new(&browser.search)
                        .xsmall()
                        .cleanable(true)
                        .prefix(
                            Icon::new(IconName::Search)
                                .xsmall()
                                .text_color(rgb(p.text_muted)),
                        )
                        .bg(rgb(p.bg_dark)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_row()
                .child(render_sidebar(app, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .when(browser.view == BrowserView::Plugins, |el| {
                            el.child(render_plugin_kinds(browser.plugin_kind, cx))
                        })
                        .child(if browser.rows.is_empty() {
                            render_empty_list(app, cx).into_any_element()
                        } else {
                            uniform_list(
                                "browser-list",
                                browser.rows.len(),
                                cx.processor(|this, range: Range<usize>, _w, cx| {
                                    range
                                        .filter_map(|ix| render_row(this, ix, cx))
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .track_scroll(&browser.scroll)
                            .flex_1()
                            .w_full()
                            .into_any_element()
                        }),
                ),
        )
        .child(render_preview(app, cx))
}

fn render_sidebar<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let view = app.browser.view;
    let library = [
        BrowserView::All,
        BrowserView::Plugins,
        BrowserView::Samples,
        BrowserView::Midi,
    ];
    let library: Vec<AnyElement> = library
        .into_iter()
        .map(|target| {
            let label = library_view_name(target);
            let label = sidebar_label(label, label.into(), target, view, cx);
            if target != BrowserView::Plugins {
                return label.into_any_element();
            }
            let app = cx.entity().downgrade();
            label
                .context_menu(move |menu, _w, _cx| {
                    let app = app.clone();
                    menu.item(
                        PopupMenuItem::new("Rescan Plugins").on_click(move |_, _w, cx| {
                            let _ = app.update(cx, |app, cx| app.rescan_plugins(cx));
                        }),
                    )
                })
                .into_any_element()
        })
        .collect();
    let places: Vec<AnyElement> = app
        .browser
        .places
        .iter()
        .enumerate()
        .map(|(ix, place)| {
            let app = cx.entity().downgrade();
            let target = BrowserView::Place(ix);
            sidebar_label(("place", ix), place.name.clone(), target, view, cx)
                .when(place.missing, |el| el.opacity(0.5))
                .context_menu(move |menu, _w, _cx| {
                    let (rescan, remove) = (app.clone(), app.clone());
                    menu.item(
                        PopupMenuItem::new("Rescan Folder").on_click(move |_, _w, cx| {
                            let _ = rescan.update(cx, |app, cx| app.scan_browser_folder(ix, cx));
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Remove from Browser").on_click(move |_, _w, cx| {
                            let _ = remove.update(cx, |app, cx| app.remove_browser_folder(ix, cx));
                        }),
                    )
                })
                .into_any_element()
        })
        .collect();

    div()
        .id("browser-sidebar")
        .flex_none()
        .w(px(SIDEBAR_W))
        .h_full()
        .py(px(4.0))
        .bg(rgb(p.bg_dark))
        .border_r_1()
        .border_color(rgb(p.border))
        .overflow_y_scroll()
        .child(sidebar_heading("Library"))
        .children(library)
        .child(sidebar_heading("Places"))
        .children(places)
        .child(
            sidebar_row("browser-add-folder")
                .text_color(rgb(p.text_muted))
                .on_click(cx.listener(|this, _, _w, cx| this.add_browser_folder_dialog(cx)))
                .child("Add Folder…"),
        )
}

fn sidebar_heading(title: &'static str) -> impl IntoElement {
    div()
        .px(px(8.0))
        .pt(px(6.0))
        .pb(px(2.0))
        .text_size(px(9.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(PALETTE.text_muted))
        .child(title)
}

fn sidebar_row(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .h(px(ROW_H - 2.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(11.0))
        .hover(|s| s.bg(rgb(PALETTE.bg_surface)))
}

fn sidebar_label<H: PluginHost + Send + Sync + 'static>(
    id: impl Into<ElementId>,
    label: SharedString,
    target: BrowserView,
    current: BrowserView,
    cx: &mut Context<DawApp<H>>,
) -> Stateful<Div> {
    let p = PALETTE;
    sidebar_row(id)
        .text_color(rgb(p.text_primary))
        .when(target == current, |el| el.bg(rgb(p.bg_selected)))
        .on_click(cx.listener(move |this, _, _w, cx| this.show_browser_view(target, cx)))
        .child(div().min_w_0().truncate().child(label))
}

fn render_plugin_kinds<H: PluginHost + Send + Sync + 'static>(
    current: Option<PluginKind>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let kinds = [
        ("All", None),
        ("Instruments", Some(PluginKind::Instrument)),
        ("Effects", Some(PluginKind::Effect)),
    ];
    div()
        .flex_none()
        .flex()
        .flex_row()
        .gap(px(4.0))
        .px(px(6.0))
        .py(px(5.0))
        .children(kinds.map(|(label, kind)| {
            TogglePill::new(
                SharedString::from(format!("kind-{label}")),
                label,
                current == kind,
            )
            .inactive_bg(PALETTE.bg_surface)
            .on_click(cx.listener(move |this, _, _w, cx| {
                this.set_browser_plugin_kind(kind, cx);
            }))
        }))
}

fn render_row<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    ix: usize,
    cx: &mut Context<DawApp<H>>,
) -> Option<AnyElement> {
    let p = PALETTE;
    let row = *app.browser.rows.get(ix)?;
    let icon = |name| Icon::new(name).xsmall().text_color(rgb(p.text_muted));
    let base = div()
        .id(("browser-row", ix))
        .w_full()
        .h(px(ROW_H))
        .px(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .overflow_hidden()
        .text_size(px(11.0))
        .text_color(rgb(p.text_primary))
        .map(|el| {
            if app.browser.selected == Some(ix) {
                el.bg(rgb(p.bg_selected))
            } else {
                el.hover(|s| s.bg(rgb(p.bg_surface)))
            }
        });

    let content = match row {
        BrowserRow::Heading { view, count } => {
            let heading = div()
                .w_full()
                .h(px(ROW_H))
                .px(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(9.5))
                .text_color(rgb(p.text_muted))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(library_view_name(view)),
                )
                .child(count.to_string());
            return Some(heading.into_any_element());
        }
        BrowserRow::ShowAll { view, count } => base.text_color(rgb(p.text_muted)).child(format!(
            "Show all {count} in {}…",
            library_view_name(view)
        )),
        BrowserRow::Plugin(plugin) => {
            let desc = app.scanned_plugins.get(plugin)?;
            base.child(div().min_w_0().truncate().child(desc.name.clone()))
                .child(row_detail(desc.vendor.clone().into()))
                .child(KindLabel::new(desc.format.badge()))
        }
        BrowserRow::Entry { place, .. } => {
            let entry = app.browser.entry(row)?;
            // Results from everywhere are a flat list; only a folder on its own is a tree.
            let is_tree =
                app.browser.view == BrowserView::Place(place) && !app.browser.is_searching();
            let depth = if is_tree { entry.depth } else { 0 };
            let base = base.pl(px(6.0 + INDENT * f32::from(depth)));
            let base = match entry.kind {
                EntryKind::Folder if app.browser.is_open(&entry.path) => {
                    base.child(icon(IconName::ChevronDown))
                }
                EntryKind::Folder => base.child(icon(IconName::ChevronRight)),
                EntryKind::Audio | EntryKind::Midi => base.child(icon(IconName::File)),
            };
            base.child(div().min_w_0().truncate().child(entry.name.clone()))
                // Tells apart files of the same name.
                .when(!is_tree, |el| {
                    let folder = entry.path.parent().and_then(|dir| dir.file_name());
                    el.child(row_detail(
                        folder
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string()
                            .into(),
                    ))
                })
        }
    };

    let item = app.browser_item(row);
    let content = content
        .when_some(item.clone(), |el, item| {
            el.on_drag(item, |item, _pos, _w, cx| {
                cx.new(|_| DraggedItemPreview(item.name().into()))
            })
        })
        .on_click(cx.listener(move |this, ev: &ClickEvent, _w, cx| {
            if item.is_none() {
                this.select_browser_row(ix, cx);
                this.load_browser_row(ix, cx);
            } else if ev.click_count() == 2 {
                this.load_browser_row(ix, cx);
            } else if ev.click_count() == 1 {
                this.select_browser_row(ix, cx);
            }
        }));
    Some(content.test_support().into_any_element())
}

fn row_detail(text: SharedString) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(9.5))
        .text_color(rgb(PALETTE.text_muted))
        .child(text)
}

/// Shown under the pointer while dragging an item into the project.
struct DraggedItemPreview(SharedString);

impl Render for DraggedItemPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = PALETTE;
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(3.0))
            .bg(rgb(p.bg_elevated))
            .border_1()
            .border_color(rgb(p.accent))
            .text_size(px(11.0))
            .text_color(rgb(p.text_primary))
            .child(self.0.clone())
    }
}

fn render_empty_list<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let browser = &app.browser;
    let lists_plugins = matches!(browser.view, BrowserView::All | BrowserView::Plugins);
    let shown = match browser.view {
        BrowserView::Place(ix) => browser.places.get(ix..=ix).unwrap_or_default(),
        _ => &browser.places[..],
    };
    let lists_files = matches!(browser.view, BrowserView::Samples | BrowserView::Midi);
    let needs_folder = lists_files && browser.places.is_empty();
    let message = if needs_folder {
        "Add a folder to browse the files in it."
    } else if lists_plugins && app.scanning_plugins {
        "Scanning plugins…"
    } else if browser.view != BrowserView::Plugins && shown.iter().any(|p| p.scanning) {
        "Scanning folder…"
    } else if browser.is_searching() {
        "Nothing found."
    } else if matches!(browser.view, BrowserView::Place(_)) && shown.iter().any(|p| p.missing) {
        "This folder cannot be read. It may have been moved or disconnected."
    } else if lists_plugins {
        "No plugins found."
    } else {
        "No audio or MIDI files here."
    };
    div()
        .flex_1()
        .p(px(12.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .text_size(px(11.0))
        .text_center()
        .text_color(rgb(PALETTE.text_muted))
        .child(message)
        .when(needs_folder, |el| {
            el.child(
                Button::new("browser-empty-add-folder")
                    .secondary()
                    .xsmall()
                    .label("Add Folder…")
                    .on_click(cx.listener(|this, _, _w, cx| this.add_browser_folder_dialog(cx))),
            )
        })
}

fn render_preview<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let p = PALETTE;
    let config = &app.settings.browser;
    let volume = config.preview_volume;
    let waveform_bounds = Rc::clone(&app.browser.preview_bounds);
    let clicked_bounds = Rc::clone(&waveform_bounds);
    let volume_bounds = Rc::clone(&app.browser.volume_bounds);
    let buffer = app.browser.preview.as_ref().map(|s| Arc::clone(&s.buffer));
    let waveform_tiles = app.waveforms.browser.clone();
    let has_sample = buffer.is_some();
    let is_playing = app.browser.playhead.is_some();
    let position = app.painted_preview_position(cx);
    let overlay_layout = Rc::clone(&app.overlay_layout);
    let sample_name = app
        .browser
        .preview
        .as_ref()
        .and_then(|s| Some(s.path.file_name()?.to_string_lossy().to_string()));

    // Waveform of the selected sample: click to play from there
    let waveform = div()
        .id("browser-waveform")
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(WAVEFORM_H))
        .rounded(px(2.0))
        .bg(rgb(p.bg_panel))
        .overflow_hidden()
        .when(has_sample, |el| el.cursor_pointer())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                let bounds = clicked_bounds.get();
                let position = (ev.position.x - bounds.left()) / bounds.size.width;
                this.play_preview(position, cx);
            }),
        )
        .child(
            canvas(
                move |bounds, _w, _cx| {
                    waveform_bounds.set(bounds);
                    if has_sample {
                        overlay_layout.borrow_mut().preview_clip = OverlayRect {
                            x: bounds.left().into(),
                            y: bounds.top().into(),
                            w: bounds.size.width.into(),
                            h: bounds.size.height.into(),
                        };
                    }
                },
                move |bounds, _, window, _cx| {
                    let Some(buffer) = &buffer else {
                        return;
                    };
                    let width = f32::from(bounds.size.width);
                    paint_waveform_segment(
                        &waveform_tiles,
                        buffer,
                        f32::from(bounds.left()),
                        f32::from(bounds.top()),
                        f32::from(bounds.size.height),
                        0.0,
                        width,
                        0.0,
                        f64::from(width) / buffer.duration_secs().max(1e-6),
                        rgb(p.accent).into(),
                        window,
                    );
                    if let Some(position) = position {
                        let x = bounds.left() + bounds.size.width * position - px(0.75);
                        let line = Bounds::new(
                            point(x, bounds.top()),
                            size(px(1.5), bounds.size.height),
                        );
                        window.paint_quad(fill(line, rgb(p.text_primary)));
                    }
                },
            )
            .size_full(),
        )
        .children(sample_name.map(|name| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .max_w_full()
                .px(px(3.0))
                .truncate()
                .bg(rgba((p.bg_panel << 8) | 0xB0))
                .text_size(px(9.0))
                .text_color(rgb(p.text_muted))
                .child(name)
        }))
        .test_support();

    div()
        .flex_none()
        .w_full()
        .p(px(5.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .bg(rgb(p.bg_dark))
        .border_t_1()
        .border_color(rgb(p.border))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(4.0))
                .child(
                    TogglePill::new(
                        "browser-play",
                        if is_playing { "■" } else { "▶" },
                        is_playing,
                    )
                    .active_bg(p.bg_selected)
                    .active_fg(p.text_primary)
                    .inactive_bg(p.bg_surface)
                    .width(22.0)
                    .height(WAVEFORM_H)
                    .on_click(cx.listener(|this, _, _w, cx| this.toggle_preview_playback(cx))),
                )
                .child(waveform),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    TogglePill::new("browser-preview", "Preview", config.preview)
                        .height(16.0)
                        .on_click(cx.listener(|this, _, _w, cx| this.toggle_preview(cx))),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .child(
                            HorizontalSlider::new("browser-preview-volume", volume, 0.0, 1.0)
                                .fill_width()
                                .height(16.0)
                                .label(format!("{} dB", format_db(volume)))
                                .on_double_click(cx.listener(|this, _, _w, cx| {
                                    this.reset_preview_volume(cx);
                                }))
                                .on_mouse_down({
                                    let bounds = Rc::clone(&volume_bounds);
                                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        this.drag_state = Some(DragState::PreviewVolume {
                                            start_val: volume,
                                            start_x: ev.position.x,
                                            length: f32::from(bounds.get().size.width).max(1.0),
                                        });
                                    })
                                }),
                        )
                        .child(
                            canvas(
                                move |bounds, _w, _cx| volume_bounds.set(bounds),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        ),
                ),
        )
}
