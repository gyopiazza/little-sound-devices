//! A menu to pick one of several values, drawn above everything next to where it was opened.

use gpui_kit::{*, prelude::FluentBuilder};

use crate::theme::StudioPalette;
use gpui_kit::base::TestSupportExt;

const ROW_H: f32 = 23.0;
const ROW_GAP: f32 = 1.0;
const SEPARATOR_H: f32 = 5.0;
const PADDING: f32 = 4.0;
const MAX_H: f32 = 320.0;
/// Between the menu and the point it was opened at.
const OFFSET: f32 = 8.0;
/// Between the menu and the edge of the window.
const MARGIN: f32 = 8.0;

/// One row of a [`ChoiceMenu`].
pub struct Choice<T> {
    label: SharedString,
    value: Option<T>,
    selected: bool,
    marked: Option<bool>,
}

impl<T> Choice<T> {
    pub fn new(label: impl Into<SharedString>, value: T) -> Self {
        Self { label: label.into(), value: Some(value), selected: false, marked: None }
    }

    /// A row that says something and cannot be picked.
    pub fn note(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), value: None, selected: false, marked: None }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Leave room for a dot, shown if `marked`.
    pub fn marked(mut self, marked: bool) -> Self {
        self.marked = Some(marked);
        self
    }
}

type PickHandler<T> = Box<dyn Fn(&T, &mut Window, &mut App)>;
type DismissHandler = Box<dyn Fn(&(), &mut Window, &mut App)>;

/// Closing the menu is up to the handlers.
#[derive(IntoElement)]
pub struct ChoiceMenu<T: 'static> {
    id: ElementId,
    anchor: Point<Pixels>,
    width: f32,
    /// With a line between one group and the next.
    groups: Vec<Vec<Choice<T>>>,
    palette: StudioPalette,
    on_pick: Option<PickHandler<T>>,
    on_dismiss: Option<DismissHandler>,
}

impl<T: 'static> ChoiceMenu<T> {
    pub fn new(id: impl Into<ElementId>, anchor: Point<Pixels>, width: f32) -> Self {
        Self {
            id: id.into(),
            anchor,
            width,
            groups: Vec::new(),
            palette: StudioPalette::DARK,
            on_pick: None,
            on_dismiss: None,
        }
    }

    /// Add `choices`, set apart from the others. Nothing happens if there are none.
    pub fn group(mut self, choices: impl IntoIterator<Item = Choice<T>>) -> Self {
        let choices: Vec<_> = choices.into_iter().collect();
        if !choices.is_empty() {
            self.groups.push(choices);
        }
        self
    }

    pub fn on_pick(mut self, handler: impl Fn(&T, &mut Window, &mut App) + 'static) -> Self {
        self.on_pick = Some(Box::new(handler));
        self
    }

    /// Called for a click beside the menu.
    pub fn on_dismiss(mut self, handler: impl Fn(&(), &mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Box::new(handler));
        self
    }

    fn height(&self) -> f32 {
        let rows: usize = self.groups.iter().map(Vec::len).sum();
        let separators = self.groups.len().saturating_sub(1);
        let h = rows as f32 * (ROW_H + ROW_GAP)
            + separators as f32 * (SEPARATOR_H + ROW_GAP)
            + 2.0 * PADDING;
        h.min(MAX_H)
    }
}

/// Below `anchor`, or above it if there is no room, and inside of `window`.
fn place(anchor: (f32, f32), menu: (f32, f32), window: (f32, f32)) -> (f32, f32) {
    let left = anchor.0.min(window.0 - menu.0 - MARGIN).max(MARGIN);
    let below = anchor.1 + OFFSET;
    let top = if below + menu.1 > window.1 - MARGIN {
        anchor.1 - OFFSET - menu.1
    } else {
        below
    };
    (left, top.max(MARGIN))
}

impl<T: 'static> RenderOnce for ChoiceMenu<T> {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let p = self.palette;
        let view = window.viewport_size();
        let (left, top) = place(
            (self.anchor.x.into(), self.anchor.y.into()),
            (self.width, self.height()),
            (view.width.into(), view.height.into()),
        );
        let on_pick = self.on_pick.map(std::rc::Rc::new);
        let on_dismiss = self.on_dismiss.map(std::rc::Rc::new);
        let dismiss = move |_: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            if let Some(ref dismiss) = on_dismiss {
                dismiss(&(), window, cx);
            }
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        for (group, choices) in self.groups.into_iter().enumerate() {
            if group > 0 {
                let line = div().w_full().h(px(1.0)).my(px(2.0)).bg(rgb(p.border));
                rows.push(line.into_any_element());
            }
            for choice in choices {
                let Choice { label, value, selected, marked } = choice;
                let text = match (&value, selected) {
                    (None, _) => p.text_muted,
                    (_, true) => p.accent,
                    (_, false) => p.text_primary,
                };
                let row = div()
                    .id(rows.len())
                    .flex_none()
                    .w_full()
                    .h(px(ROW_H))
                    .px(px(8.0))
                    .rounded(px(3.0))
                    .when(selected, |el| el.bg(rgb(p.bg_selected)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(marked, |el, marked| {
                        let dot = div().flex_none().size(px(6.0)).rounded_full();
                        el.child(dot.when(marked, |dot| dot.bg(rgb(p.automation))))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(rgb(text))
                            .child(label),
                    )
                    .when(selected, |el| {
                        let check = div().flex_none().text_size(px(10.0));
                        el.child(check.text_color(rgb(p.accent)).child("✓"))
                    })
                    .when_some(value.zip(on_pick.clone()), |el, (value, pick)| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(rgb(p.bg_selected)))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                pick(&value, window, cx);
                            })
                    });
                rows.push(row.test_support().into_any_element());
            }
        }

        div()
            .id(self.id)
            .absolute()
            .inset_0()
            .on_mouse_down(MouseButton::Left, dismiss.clone())
            .on_mouse_down(MouseButton::Right, dismiss)
            .child(
                div()
                    .id("choices")
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(self.width))
                    .max_h(px(MAX_H))
                    .overflow_y_scroll()
                    .p(px(PADDING))
                    .rounded(px(5.0))
                    .bg(rgb(p.bg_elevated))
                    .border_1()
                    .border_color(rgb(p.border_strong))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(ROW_GAP))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(rows)
                    .test_support(),
            )
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Point;

    use super::{Choice, ChoiceMenu, place};

    #[test]
    fn menus_stay_inside_of_the_window() {
        let window = (1000.0, 600.0);
        assert_eq!(place((100.0, 100.0), (160.0, 200.0), window), (100.0, 108.0));
        // Too far right, then too far down, then higher than what is above.
        assert_eq!(place((950.0, 100.0), (160.0, 200.0), window), (832.0, 108.0));
        assert_eq!(place((100.0, 500.0), (160.0, 200.0), window), (100.0, 292.0));
        assert_eq!(place((100.0, 290.0), (160.0, 320.0), window), (100.0, 8.0));
    }

    #[test]
    fn empty_groups_take_no_room() {
        let menu = ChoiceMenu::new("menu", Point::default(), 100.0)
            .group([Choice::new("a", 1), Choice::new("b", 2)]);
        let h = menu.height();
        assert_eq!(menu.group([]).height(), h);
    }
}
