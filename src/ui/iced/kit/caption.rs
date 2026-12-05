//! The name and the number on a control.
//!
//! A knob draws both. Another control can place either one on its own.
//! The name is the quieter line. The number is the brighter one, so the
//! value reads first while a drag is moving.

use nice_plug_iced::iced::alignment::{Horizontal, Vertical};
use nice_plug_iced::iced::widget::text::{self, Shaping, Wrapping};
use nice_plug_iced::iced::{Color, Element, Length, Renderer, Theme};

use super::tokens::{CAPTION_LINE, CAPTION_SIZE, PALETTE};

/// The control's name, centered on the width it is given.
pub(in crate::ui::iced) fn label<Message>(
    name: impl Into<String>,
) -> Element<'static, Message, Theme, Renderer>
where
    Message: 'static,
{
    caption(name.into(), PALETTE.muted)
}

/// Dimmed control name for a disabled control.
pub(in crate::ui::iced) fn label_disabled<Message>(
    name: impl Into<String>,
) -> Element<'static, Message, Theme, Renderer>
where
    Message: 'static,
{
    caption(
        name.into(),
        Color {
            a: 0.45,
            ..PALETTE.muted
        },
    )
}

/// The control's readout, centered on the width it is given.
pub(in crate::ui::iced) fn value<Message>(
    readout: impl Into<String>,
) -> Element<'static, Message, Theme, Renderer>
where
    Message: 'static,
{
    caption(readout.into(), PALETTE.text)
}

/// Dimmed readout for a disabled control (still legible, clearly inactive).
pub(in crate::ui::iced) fn value_disabled<Message>(
    readout: impl Into<String>,
) -> Element<'static, Message, Theme, Renderer>
where
    Message: 'static,
{
    caption(
        readout.into(),
        Color {
            a: 0.65,
            ..PALETTE.muted
        },
    )
}

fn caption<Message>(content: String, color: Color) -> Element<'static, Message, Theme, Renderer>
where
    Message: 'static,
{
    text::Text::new(content)
        .size(CAPTION_SIZE)
        .line_height(1.2)
        .color(color)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .wrapping(Wrapping::None)
        .shaping(Shaping::Basic)
        .width(Length::Fill)
        .height(Length::Fixed(CAPTION_LINE))
        .into()
}
