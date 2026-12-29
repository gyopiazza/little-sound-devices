//! Buttons that do something at once, and fields that open a menu. For what is on or off, take a
//! [`TogglePill`](crate::TogglePill) in a panel and a `Switch` in the settings.

use gpui_kit::{
    base::TestSupportExt,
    component::{
        Selectable, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::DropdownMenu,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::theme::theme;

/// A button in a panel. `.primary()`, `.danger()` and `.ghost()` make it more or less prominent.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    let t = theme();
    let label = label.into();
    // The kit has no way to set the size of its own label.
    let text = div().min_w_0().truncate().text_size(px(t.text.label)).child(label.clone());
    bare_button(id, label).px(px(t.space.s6)).child(text)
}

/// A square [`button`] that shows `icon`. `label` says what it does.
pub fn icon_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: impl IntoElement,
) -> Button {
    let label = label.into();
    bare_button(id, label.clone())
        .w(px(theme().control.small))
        .px(px(0.0))
        .tooltip(label)
        .child(icon)
}

fn bare_button(id: impl Into<ElementId>, label: SharedString) -> Button {
    Button::new(id)
        .secondary()
        .xsmall()
        .h(px(theme().control.small))
        .accessibility_label(label)
}

/// A [`button`] in a dialog, where there is more room.
pub fn dialog_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    let t = theme();
    button(id, label).h(px(t.control.medium)).px(px(t.space.s8))
}

/// A field that shows a value and opens a menu to pick another: give it a `.dropdown_menu(…)`.
#[derive(IntoElement)]
pub struct Chooser {
    field: Stateful<Div>,
    label: SharedString,
    dot: Option<u32>,
    open: bool,
}

impl Chooser {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self { field: chooser_field(id), label: label.into(), dot: None, open: false }
    }

    /// Show a dot in this colour before the value.
    pub fn dot(mut self, color: Option<u32>) -> Self {
        self.dot = color;
        self
    }
}

impl Styled for Chooser {
    fn style(&mut self) -> &mut StyleRefinement {
        self.field.style()
    }
}

impl InteractiveElement for Chooser {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.field.interactivity()
    }
}

impl Selectable for Chooser {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl DropdownMenu for Chooser {}

impl RenderOnce for Chooser {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        self.field
            .bg(rgb(if self.open { p.bg_selected } else { p.bg_elevated }))
            .hover(|s| s.bg(rgb(p.bg_selected)))
            .border_color(rgb(p.border_strong))
            .cursor_pointer()
            .when_some(self.dot, |el, color| {
                el.child(div().flex_none().size(px(t.parts.dot)).rounded_full().bg(rgb(color)))
            })
            .child(chooser_label(self.label).text_color(rgb(p.text_primary)))
            .child(
                div()
                    .flex_none()
                    .text_size(px(t.text.caption))
                    .text_color(rgb(p.text_muted))
                    .child(t.glyph.menu),
            )
            .test_support()
    }
}

/// A [`Chooser`] with nothing to pick.
pub fn disabled_chooser(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let p = &theme().colors;
    chooser_field(id)
        .bg(rgb(p.bg_dark))
        .border_color(rgb(p.border))
        .child(chooser_label(label.into()).text_color(rgb(p.text_muted)))
}

fn chooser_field(id: impl Into<ElementId>) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .min_w_0()
        .h(px(t.control.small))
        .px(px(t.space.s4))
        .gap(px(t.space.s4))
        .rounded(px(t.radius.medium))
        .border(px(t.stroke.thin))
        .flex()
        .flex_row()
        .items_center()
}

fn chooser_label(label: SharedString) -> Div {
    div().flex_auto().min_w_0().truncate().text_size(px(theme().text.label)).child(label)
}
