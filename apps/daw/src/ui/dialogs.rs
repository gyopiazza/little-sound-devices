//! Modal dialogs: Unsaved Changes on Quit / New Project / Open Project, and missing audio files.

use daw_core::DawHost;
use daw_ui::{ModalBackdrop, dialog_button, dialog_card, theme};
use gpui_kit::{
    component::button::ButtonVariants as _,
    prelude::FluentBuilder as _,
    *,
};

use crate::app::{DawApp, MissingAudioDialog, PendingUnsavedAction, missing_files_title};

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
                    dialog_button("btn-unsaved-cancel", "Cancel")
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.cancel_pending_unsaved_action(cx);
                        })),
                )
                .child(
                    dialog_button("btn-unsaved-discard", discard_label)
                        .danger()
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.confirm_discard_and_proceed(cx);
                        })),
                )
                .child(
                    dialog_button("btn-unsaved-save", "Save")
                        .primary()
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.confirm_save_and_proceed(cx);
                        })),
                ),
        );

    ModalBackdrop::new("unsaved-modal-backdrop", card)
}

/// One row per file that was not found when the project was opened. Only a file that is still
/// missing can be pressed.
pub fn render_missing_audio_dialog<H: DawHost>(
    dialog: &MissingAudioDialog,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let p = &t.colors;
    let missing = dialog.files.iter().filter(|file| !file.is_found).count();
    let muted = |text: SharedString| {
        div().truncate().text_size(px(t.text.label)).text_color(rgb(p.text_muted)).child(text)
    };
    let rows = dialog.files.iter().enumerate().map(|(ix, file)| {
        let id = file.id;
        let clips = format!("{} clip{}", file.clips, if file.clips == 1 { "" } else { "s" });
        div()
            .id(("missing-audio", ix))
            .w_full()
            .px(px(t.space.s8))
            .py(px(t.space.s4))
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.text.body))
                            .text_color(rgb(p.text_primary))
                            .child(file.name.clone()),
                    )
                    .child(muted(file.note.clone().unwrap_or_else(|| file.folder.clone()))),
            )
            .child(muted(clips.into()).flex_none())
            .child(
                // As wide without the mark, so that nothing moves once a file is found.
                div()
                    .flex_none()
                    .w(px(t.parts.icon))
                    .text_size(px(t.text.body))
                    .text_color(rgb(p.accent))
                    .when(file.is_found, |el| el.child(t.glyph.check)),
            )
            .when(!file.is_found, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(rgb(p.bg_selected)))
                    .on_click(cx.listener(move |this, _, _w, cx| this.choose_missing_audio(id, cx)))
            })
            .test_support()
    });
    let rows: Vec<_> = rows.collect();

    let card = dialog_card("missing-audio-card")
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
                .child(missing_files_title(missing)),
        )
        .child(
            div()
                .id("missing-audio-list")
                .max_h(px(t.dialogs.palette_list_h))
                .overflow_y_scroll()
                .rounded(px(t.radius.medium))
                .bg(rgb(p.bg_inset))
                .children(rows),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.text.body))
                        .text_color(rgb(p.text_muted))
                        .child(dialog.message.clone().unwrap_or_default()),
                )
                .child(
                    dialog_button("btn-missing-later", "Not Now").on_click(
                        cx.listener(|this, _, _w, cx| this.close_missing_audio_dialog(cx)),
                    ),
                )
                .child(
                    dialog_button("btn-missing-locate", "Locate…").primary().on_click(
                        cx.listener(|this, _, _w, cx| this.choose_folder_of_missing_audio(cx)),
                    ),
                ),
        );

    ModalBackdrop::new("missing-audio-backdrop", card)
}
