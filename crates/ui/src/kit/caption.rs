//! The name and the number on a control.
//!
//! A knob draws both. Another control can place either one on its own.
//! The name is the quieter line. The number is the brighter one, so the
//! value reads first while a drag is moving.

use nice_plug_iced::iced::alignment::{Horizontal, Vertical};
use nice_plug_iced::iced::widget::text::{self, Shaping, Wrapping};
use nice_plug_iced::iced::{self, Color, Element, Length, Renderer};

use super::tokens::Tokens;

/// The control's name, centered on the width it is given.
pub fn label<'a, Message: 'a>(
    text: impl Into<String>,
    tokens: &Tokens,
) -> Element<'a, Message, iced::Theme, Renderer> {
    let font = iced::Font {
        weight: iced::font::Weight::Medium,
        ..tokens.typography.font
    };
    caption(text.into(), tokens.palette.muted, font, tokens)
}

/// Dimmed control name for a disabled control.
pub fn label_disabled<'a, Message: 'a>(
    text: impl Into<String>,
    tokens: &Tokens,
) -> Element<'a, Message, iced::Theme, Renderer> {
    let font = iced::Font {
        weight: iced::font::Weight::Medium,
        ..tokens.typography.font
    };
    caption(
        text.into(),
        Color {
            a: 0.45,
            ..tokens.palette.muted
        },
        font,
        tokens,
    )
}

/// The control's readout, centered on the width it is given.
pub fn value<'a, Message: 'a>(
    text: impl Into<String>,
    tokens: &Tokens,
) -> Element<'a, Message, iced::Theme, Renderer> {
    let font = iced::Font {
        weight: iced::font::Weight::Bold,
        ..tokens.typography.font
    };
    caption(text.into(), tokens.palette.text, font, tokens)
}

/// Dimmed readout for a disabled control (still legible, clearly inactive).
pub fn value_disabled<'a, Message: 'a>(
    text: impl Into<String>,
    tokens: &Tokens,
) -> Element<'a, Message, iced::Theme, Renderer> {
    let font = iced::Font {
        weight: iced::font::Weight::Bold,
        ..tokens.typography.font
    };
    caption(
        text.into(),
        Color {
            a: 0.65,
            ..tokens.palette.muted
        },
        font,
        tokens,
    )
}

fn caption<'a, Message: 'a>(
    content: String,
    color: Color,
    font: iced::Font,
    tokens: &Tokens,
) -> Element<'a, Message, iced::Theme, Renderer> {
    text::Text::new(content)
        .font(font)
        .size(tokens.typography.caption_size)
        .line_height(1.2)
        .color(color)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .wrapping(Wrapping::None)
        .shaping(Shaping::Basic)
        .width(Length::Fill)
        .height(Length::Fixed(tokens.typography.caption_line))
        .into()
}
