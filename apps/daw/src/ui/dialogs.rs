//! Modal dialogs (Unsaved Changes confirmation on Quit / New Song / Open Song).

use daw_core::PluginHost;
use gpui_kit::*;

use crate::app::{DawApp, PendingUnsavedAction};
use crate::ui::widgets::PALETTE;

pub fn render_unsaved_changes_dialog<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    action: PendingUnsavedAction,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let project_name = app.project.name.clone();
    let title = match action {
        PendingUnsavedAction::Quit => "Save changes before quitting?",
        PendingUnsavedAction::NewSong => "Save changes before creating a new song?",
        PendingUnsavedAction::OpenSong => "Save changes before opening another song?",
    };
    let discard_label = match action {
        PendingUnsavedAction::Quit => "Quit Without Saving",
        PendingUnsavedAction::NewSong | PendingUnsavedAction::OpenSong => "Don't Save",
    };

    // Full-screen translucent modal backdrop
    div()
        .id("unsaved-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(rgba(0x00000099))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .id("unsaved-modal-card")
                .w(px(420.0))
                .rounded(px(8.0))
                .bg(rgb(p.bg_elevated))
                .border_1()
                .border_color(rgb(p.border_strong))
                .shadow_lg()
                .p(px(20.0))
                .flex()
                .flex_col()
                .gap(px(14.0))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text_primary))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(p.text_muted))
                        .child(format!(
                            "\"{project_name}\" has unsaved changes. Your changes will be lost if you don't save them."
                        )),
                )
                .child(
                    div()
                        .pt(px(6.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("btn-unsaved-cancel")
                                .px(px(12.0))
                                .h(px(28.0))
                                .rounded(px(4.0))
                                .bg(rgb(p.bg_surface))
                                .hover(|s| s.bg(rgb(p.bg_panel)))
                                .border_1()
                                .border_color(rgb(p.border))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(rgb(p.text_primary))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.cancel_pending_unsaved_action(cx);
                                }))
                                .child("Cancel"),
                        )
                        .child(
                            div()
                                .id("btn-unsaved-discard")
                                .px(px(12.0))
                                .h(px(28.0))
                                .rounded(px(4.0))
                                .bg(rgb(0x5A2727))
                                .hover(|s| s.bg(rgb(0x733232)))
                                .border_1()
                                .border_color(rgb(0x8A3E3E))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(rgb(0xFFFFFF))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.confirm_discard_and_proceed(cx);
                                }))
                                .child(discard_label),
                        )
                        .child(
                            div()
                                .id("btn-unsaved-save")
                                .px(px(14.0))
                                .h(px(28.0))
                                .rounded(px(4.0))
                                .bg(rgb(p.accent))
                                .hover(|s| s.bg(rgb(0xF5B552)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0x141619))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.confirm_save_and_proceed(cx);
                                }))
                                .child("Save"),
                        ),
                ),
        )
}
