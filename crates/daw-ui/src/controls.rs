//! DAW-specific studio layout primitives (section headers, status banners, setting rows,
//! empty-state cards, and modal backdrops). Standard interactive controls (`Button`,
//! `Switch`, `Select`, `Input`) come directly from `gpui_kit::component`.

use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::theme;

type CloseHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Section header with title and optional right-aligned trailing action (`RenderOnce`).
#[derive(IntoElement)]
pub struct SectionHeader {
    title: SharedString,
    trailing: Option<AnyElement>,
}

impl SectionHeader {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            trailing: None,
        }
    }

    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(t.space.s8))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(t.text.body))
                    .font_weight(t.weight.strong)
                    .text_color(rgb(p.text_primary))
                    .child(self.title),
            )
            .when_some(self.trailing, |el, trailing| {
                el.child(div().flex_none().child(trailing))
            })
    }
}

/// Dark summary status banner used at the top of settings tabs (`RenderOnce`).
#[derive(IntoElement)]
pub struct StatusBanner {
    kicker: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    subtitle_warning: bool,
    trailing: Option<AnyElement>,
}

impl StatusBanner {
    pub fn new(kicker: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            kicker: kicker.into(),
            title: title.into(),
            subtitle: None,
            subtitle_warning: false,
            trailing: None,
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>, is_warning: bool) -> Self {
        self.subtitle = Some(subtitle.into());
        self.subtitle_warning = is_warning;
        self
    }

    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }
}

impl RenderOnce for StatusBanner {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        div()
            .w_full()
            .min_w_0()
            .p(px(t.space.s12))
            .rounded(px(t.radius.medium))
            .bg(rgb(p.bg_dark))
            .border(px(t.stroke.thin))
            .border_color(rgb(p.border))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(t.space.s12))
            .child(
                div()
                    .flex_auto()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .child(
                        div()
                            .text_size(px(t.text.label))
                            .text_color(rgb(p.text_muted))
                            .child(self.kicker),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.text.title))
                            .font_weight(t.weight.strong)
                            .text_color(rgb(p.accent))
                            .child(self.title),
                    )
                    .when_some(self.subtitle, |el, sub| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(t.text.body))
                                .text_color(if self.subtitle_warning {
                                    rgb(p.warning)
                                } else {
                                    rgb(p.text_muted)
                                })
                                .child(sub),
                        )
                    }),
            )
            .when_some(self.trailing, |el, trailing| {
                el.child(div().flex_none().child(trailing))
            })
    }
}

/// Reusable horizontal setting row card (`RenderOnce`) with title, optional description,
/// and a right-aligned control.
#[derive(IntoElement)]
pub struct SettingRow {
    title: SharedString,
    description: Option<SharedString>,
    muted_title: bool,
    control: Option<AnyElement>,
}

impl SettingRow {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            description: None,
            muted_title: false,
            control: None,
        }
    }

    pub fn description(mut self, desc: impl Into<SharedString>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub fn muted_title(mut self, muted: bool) -> Self {
        self.muted_title = muted;
        self
    }

    pub fn control(mut self, element: impl IntoElement) -> Self {
        self.control = Some(element.into_any_element());
        self
    }
}

impl RenderOnce for SettingRow {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        div()
            .w_full()
            .min_w_0()
            .px(px(t.space.s12))
            .py(px(t.space.s8))
            .rounded(px(t.radius.medium))
            .bg(rgb(p.bg_panel))
            .border(px(t.stroke.thin))
            .border_color(rgb(p.border))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(t.space.s12))
            .child(
                div()
                    .flex_auto()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.text.body))
                            .font_weight(t.weight.medium)
                            .text_color(if self.muted_title {
                                rgb(p.text_muted)
                            } else {
                                rgb(p.text_primary)
                            })
                            .child(self.title),
                    )
                    .when_some(self.description, |el, desc| {
                        el.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(t.text.label))
                                .text_color(rgb(p.text_muted))
                                .child(desc),
                        )
                    }),
            )
            .when_some(self.control, |el, ctrl| {
                el.child(div().flex_none().child(ctrl))
            })
    }
}

/// Muted empty-state card (`RenderOnce`) for empty lists/sections.
#[derive(IntoElement)]
pub struct EmptyStateCard {
    message: SharedString,
}

impl EmptyStateCard {
    pub fn new(message: impl Into<SharedString>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl RenderOnce for EmptyStateCard {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        div()
            .w_full()
            .min_w_0()
            .p(px(t.space.s12))
            .rounded(px(t.radius.medium))
            .bg(rgb(p.bg_panel))
            .border(px(t.stroke.thin))
            .border_color(rgb(p.border))
            .whitespace_normal()
            .text_size(px(t.text.body))
            .text_color(rgb(p.text_muted))
            .child(self.message)
    }
}

/// The look of a dialog, to go in a [`ModalBackdrop`].
pub fn dialog_card(id: impl Into<ElementId>) -> Stateful<Div> {
    let t = theme();
    let p = &t.colors;
    div()
        .id(id)
        .rounded(px(t.radius.large))
        .bg(rgb(p.bg_elevated))
        .border(px(t.stroke.thin))
        .border_color(rgb(p.border_strong))
        .shadow_lg()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Full-screen translucent modal backdrop (`RenderOnce`) that keeps the mouse from everything below
/// it, including hover styles and cursors, with optional click-outside dismissal.
#[derive(IntoElement)]
pub struct ModalBackdrop {
    id: ElementId,
    child: AnyElement,
    on_dismiss: Option<CloseHandler>,
}

impl ModalBackdrop {
    pub fn new(id: impl Into<ElementId>, child: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            child: child.into_any_element(),
            on_dismiss: None,
        }
    }

    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for ModalBackdrop {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let on_dismiss = self.on_dismiss;
        div()
            .id(self.id)
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(t.colors.backdrop))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                if let Some(ref dismiss) = on_dismiss {
                    dismiss(window, cx);
                }
            })
            .on_scroll(|_, _, cx| {
                cx.stop_propagation();
            })
            .child(self.child)
    }
}
