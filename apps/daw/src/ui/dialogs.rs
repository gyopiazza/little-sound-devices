//! Modal dialogs (Unsaved Changes confirmation on Quit / New Project / Open Project).

use daw_core::PluginHost;
use daw_ui::ModalBackdrop;
use gpui_kit::{
    component::{
        Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    *,
};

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
        PendingUnsavedAction::NewProject => "Save changes before creating a new project?",
        PendingUnsavedAction::OpenProject => "Save changes before opening another project?",
    };
    let discard_label = match action {
        PendingUnsavedAction::Quit => "Quit Without Saving",
        PendingUnsavedAction::NewProject | PendingUnsavedAction::OpenProject => "Don't Save",
    };

    let card = div()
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
                    Button::new("btn-unsaved-cancel")
                        .secondary()
                        .small()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.cancel_pending_unsaved_action(cx);
                        })),
                )
                .child(
                    Button::new("btn-unsaved-discard")
                        .danger()
                        .small()
                        .label(discard_label)
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.confirm_discard_and_proceed(cx);
                        })),
                )
                .child(
                    Button::new("btn-unsaved-save")
                        .primary()
                        .small()
                        .label("Save")
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.confirm_save_and_proceed(cx);
                        })),
                ),
        );

    ModalBackdrop::new("unsaved-modal-backdrop", card)
}
