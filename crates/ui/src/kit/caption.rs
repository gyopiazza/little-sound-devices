//! The name and the number on a control.
//!
//! A knob draws both. Another control can place either one on its own.
//! The name is the quieter line. The number is the brighter one, so the
//! value reads first while a drag is moving.

use nice_plug_iced::iced::alignment::{Horizontal, Vertical};
use nice_plug_iced::iced::widget::text::{self, Shaping, Wrapping};
use nice_plug_iced::iced::{self, Color, Element, Length, Renderer};

use super::theme::Theme;

/// The control's name, centered on the width it is given.
pub fn label<'a, Message: 'a>(
    text: impl Into<String>,
    theme: &Theme,
) -> Element<'a, Message, iced::Theme, Renderer> {
    caption(text.into(), theme.palette.muted, theme)
}

/// Dimmed control name for a disabled control.
pub fn label_disabled<'a, Message: 'a>(
    text: impl Into<String>,
    theme: &Theme,
) -> Element<'a, Message, iced::Theme, Renderer> {
    caption(
        text.into(),
        Color {
            a: 0.45,
            ..theme.palette.muted
        },
        theme,
    )
}

/// The control's readout, centered on the width it is given.
pub fn value<'a, Message: 'a>(
    text: impl Into<String>,
    theme: &Theme,
) -> Element<'a, Message, iced::Theme, Renderer> {
    caption(text.into(), theme.palette.text, theme)
}

/// Dimmed readout for a disabled control (still legible, clearly inactive).
pub fn value_disabled<'a, Message: 'a>(
    text: impl Into<String>,
    theme: &Theme,
) -> Element<'a, Message, iced::Theme, Renderer> {
    caption(
        text.into(),
        Color {
            a: 0.65,
            ..theme.palette.muted
        },
        theme,
    )
}

fn caption<'a, Message: 'a>(
    content: String,
    color: Color,
    theme: &Theme,
) -> Element<'a, Message, iced::Theme, Renderer> {
    text::Text::new(content)
        .size(theme.typography.caption_size)
        .line_height(1.2)
        .color(color)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .wrapping(Wrapping::None)
        .shaping(Shaping::Basic)
        .width(Length::Fill)
        .height(Length::Fixed(theme.typography.caption_line))
        .into()
}
