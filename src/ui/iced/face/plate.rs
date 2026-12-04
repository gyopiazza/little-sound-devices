//! Labels and hints. The glyphs are recorded into the frame batch in
//! `scene`, so a present does not prepare each one.

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Length, Rectangle, Renderer, Theme};

use crate::ui::{Color, MUTED};

use super::scene::{self, HAlign, VAlign};
use super::{El, Message};

pub(super) fn line(text: &str, size: f32, color: Color) -> El<'static> {
    let lines = if text.chars().count() > 64 { 2.0 } else { 1.0 };
    widget(
        text,
        size,
        color,
        HAlign::Left,
        VAlign::Middle,
        (size * 1.35 * lines).ceil(),
        Length::Fill,
    )
}

pub(super) fn hint(text: &str, size: f32) -> El<'static> {
    // Two lines. The editor hint fits in two at the minimum window width.
    widget(
        text,
        size,
        MUTED,
        HAlign::Left,
        VAlign::Top,
        (size * 1.35 * 2.0).ceil(),
        Length::Fill,
    )
}

struct Plate {
    text: String,
    size: f32,
    color: Color,
    align: HAlign,
    valign: VAlign,
}

fn widget(
    text: &str,
    size: f32,
    color: Color,
    align: HAlign,
    valign: VAlign,
    height: f32,
    width: Length,
) -> El<'static> {
    iced::widget::canvas(Plate {
        text: text.to_owned(),
        size,
        color,
        align,
        valign,
    })
    .width(width)
    .height(Length::Fixed(height))
    .into()
}

impl canvas::Program<Message, Theme, Renderer> for Plate {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let (x, align) = match self.align {
            HAlign::Left => (bounds.x, self.align),
            HAlign::Center => (bounds.x + bounds.width * 0.5, self.align),
        };
        let y = match self.valign {
            VAlign::Top => bounds.y,
            VAlign::Middle => bounds.y + bounds.height * 0.5,
        };
        scene::text(
            x,
            y,
            bounds.width,
            self.size,
            self.color,
            align,
            self.valign,
            1.2,
            &self.text,
        );
        Vec::new()
    }
}
