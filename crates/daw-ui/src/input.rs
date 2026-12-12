//! Reusable zero-shift inline text input and double-click editable readout components.

use gpui_kit::{
    component::input::{Escape as InputEscape, Input, InputState},
    prelude::FluentBuilder as _,
    *,
};

use crate::theme::StudioPalette;

type EscapeHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;
type MouseDownHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>;

/// Compact inline text input (`RenderOnce`) styled for studio controls and in-place renaming.
///
/// Guarantees exact height (`Styled::h`) and optional flush-left alignment so swapping
/// a static label for an input never shifts surrounding layout.
#[derive(IntoElement)]
pub struct InlineTextInput {
    id: ElementId,
    input: Entity<InputState>,
    width: Option<f32>,
    height: f32,
    font_size: f32,
    font_weight: FontWeight,
    line_height: f32,
    centered: bool,
    flush_left: bool,
    text_color: u32,
    palette: StudioPalette,
    on_escape: Option<EscapeHandler>,
}

impl InlineTextInput {
    pub fn new(id: impl Into<ElementId>, input: Entity<InputState>, height: f32) -> Self {
        let palette = StudioPalette::DARK;
        Self {
            id: id.into(),
            input,
            width: None,
            height,
            font_size: 11.5,
            font_weight: FontWeight::MEDIUM,
            line_height: (height - 4.0).max(11.0),
            centered: false,
            flush_left: false,
            text_color: palette.text_primary,
            palette,
            on_escape: None,
        }
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = size;
        self
    }

    pub fn font_weight(mut self, weight: FontWeight) -> Self {
        self.font_weight = weight;
        self
    }

    pub fn line_height(mut self, line_height: f32) -> Self {
        self.line_height = line_height;
        self
    }

    pub fn centered(mut self, centered: bool) -> Self {
        self.centered = centered;
        self
    }

    /// Pull left by border + padding so left-aligned text stays at the exact same X coordinate.
    pub fn flush_left(mut self, flush: bool) -> Self {
        self.flush_left = flush;
        self
    }

    pub fn text_color(mut self, hex: u32) -> Self {
        self.text_color = hex;
        self
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }

    pub fn on_escape(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_escape = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for InlineTextInput {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let p = self.palette;
        let pad_x = 2.0;
        let mut field = Input::new(&self.input)
            .appearance(false)
            .w_full()
            .px(px(pad_x))
            .py(px(0.0))
            .text_size(px(self.font_size))
            .line_height(px(self.line_height))
            .font_weight(self.font_weight)
            .text_color(rgb(self.text_color))
            .bg(rgb(p.bg_dark))
            .border_1()
            .border_color(rgb(p.accent))
            .rounded(px(2.0));
        if self.centered {
            field = field.text_center();
        }
        // `Input::h` shadows `Styled::h` for multi-line inputs; call `Styled::h` explicitly.
        field = Styled::h(field, px(self.height));

        let mut container = div()
            .id(self.id)
            .when_some(self.width, |el, w| el.flex_none().w(px(w)))
            .when(self.width.is_none(), |el| el.flex_1().min_w(px(24.0)))
            .h(px(self.height))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .when_some(self.on_escape, |el, handler| {
                el.on_action(move |_: &InputEscape, window, cx| {
                    handler(window, cx);
                })
            })
            .child(field);

        if self.flush_left && !self.centered {
            container = container.ml(px(-(pad_x + 1.0)));
        }
        container
    }
}

/// Fixed-size studio readout (`RenderOnce`) that switches into an [`InlineTextInput`] of the
/// exact same width and height when double-clicked, preventing any UI layout shift.
#[derive(IntoElement)]
pub struct EditableReadout {
    id: ElementId,
    display_text: SharedString,
    width: f32,
    height: f32,
    font_size: f32,
    font_weight: FontWeight,
    text_color: u32,
    bg_color: Option<u32>,
    border_color: Option<u32>,
    draggable_vertical: bool,
    editing_input: Option<Entity<InputState>>,
    palette: StudioPalette,
    on_mouse_down: Option<MouseDownHandler>,
    on_double_click: Option<MouseDownHandler>,
    on_escape: Option<EscapeHandler>,
}

impl EditableReadout {
    pub fn new(
        id: impl Into<ElementId>,
        display_text: impl Into<SharedString>,
        width: f32,
        height: f32,
    ) -> Self {
        let palette = StudioPalette::DARK;
        Self {
            id: id.into(),
            display_text: display_text.into(),
            width,
            height,
            font_size: 12.0,
            font_weight: FontWeight::MEDIUM,
            text_color: palette.text_primary,
            bg_color: None,
            border_color: None,
            draggable_vertical: false,
            editing_input: None,
            palette,
            on_mouse_down: None,
            on_double_click: None,
            on_escape: None,
        }
    }

    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = size;
        self
    }

    pub fn font_weight(mut self, weight: FontWeight) -> Self {
        self.font_weight = weight;
        self
    }

    pub fn text_color(mut self, hex: u32) -> Self {
        self.text_color = hex;
        self
    }

    pub fn boxed(mut self, bg: u32, border: u32) -> Self {
        self.bg_color = Some(bg);
        self.border_color = Some(border);
        self
    }

    pub fn draggable_vertical(mut self) -> Self {
        self.draggable_vertical = true;
        self
    }

    pub fn editing(mut self, input: Option<Entity<InputState>>) -> Self {
        self.editing_input = input;
        self
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }

    pub fn on_mouse_down(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_down = Some(Box::new(handler));
        self
    }

    pub fn on_double_click(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_double_click = Some(Box::new(handler));
        self
    }

    pub fn on_escape(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_escape = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for EditableReadout {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        if let Some(input) = self.editing_input {
            let mut inline = InlineTextInput::new(self.id, input, self.height)
                .width(self.width)
                .font_size(self.font_size)
                .font_weight(self.font_weight)
                .line_height((self.height - 4.0).max(11.0))
                .centered(true)
                .text_color(self.text_color)
                .palette(self.palette);
            if let Some(esc) = self.on_escape {
                inline = inline.on_escape(esc);
            }
            return inline.into_any_element();
        }

        let on_mouse_down = self.on_mouse_down;
        let on_double_click = self.on_double_click;
        let has_pointer = on_mouse_down.is_some() || on_double_click.is_some();

        div()
            .id(self.id)
            .flex_none()
            .w(px(self.width))
            .h(px(self.height))
            .rounded(px(3.0))
            .when_some(self.bg_color, |el, bg| el.bg(rgb(bg)))
            .when_some(self.border_color, |el, b| {
                el.border_1().border_color(rgb(b))
            })
            .flex()
            .items_center()
            .justify_center()
            .when(self.draggable_vertical, |el| el.cursor_ns_resize())
            .when(!self.draggable_vertical, |el| el.cursor_text())
            .text_size(px(self.font_size))
            .font_weight(self.font_weight)
            .text_color(rgb(self.text_color))
            .when(has_pointer, |el| {
                el.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if ev.click_count >= 2 {
                        if let Some(ref dbl) = on_double_click {
                            cx.stop_propagation();
                            dbl(ev, window, cx);
                            return;
                        }
                    }
                    if let Some(ref down) = on_mouse_down {
                        down(ev, window, cx);
                    }
                })
            })
            .child(self.display_text)
            .into_any_element()
    }
}
