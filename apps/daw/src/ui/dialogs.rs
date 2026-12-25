//! Modal dialogs (Unsaved Changes confirmation on Quit / New Project / Open Project).

use daw_core::DawHost;
use daw_ui::{ModalBackdrop, dialog_card, theme};
use gpui_kit::{
    component::{
        Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    *,
};

use crate::app::{DawApp, PendingUnsavedAction};

pub fn render_unsaved_changes_dialog<H: DawHost>(
    app: &DawApp<H>,
    action: PendingUnsavedAction,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let t = theme();
    let p = &t.colors;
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

    let card = dialog_card("unsaved-modal-card")
        .w(px(t.dialogs.confirm_w))
        .p(px(t.space.s16))
        .flex()
        .flex_col()
        .gap(px(t.space.s12))
        .child(
            div()
                .text_size(px(t.text.heading))
                .font_weight(t.weight.strong)
                .text_color(rgb(p.text_primary))
                .child(title),
        )
        .child(
            div()
                .text_size(px(t.text.title))
                .text_color(rgb(p.text_muted))
                .child(format!(
                    "\"{project_name}\" has unsaved changes. Your changes will be lost if you don't save them."
                )),
        )
        .child(
            div()
                .pt(px(t.space.s6))
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(t.space.s8))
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
