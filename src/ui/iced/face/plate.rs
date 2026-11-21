//! Labels and button faces. The glyphs and the fill are recorded into the
//! frame batch in `scene`, so a present does not prepare each one.

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Length, Rectangle, Renderer, Theme};

use crate::ui::{Color, MUTED};

use super::scene::{self, HAlign, VAlign};
use super::{BODY, BUTTON, BUTTON_OFF, El, Message, TEXT};

pub(super) const BUTTON_HEIGHT: f32 = 26.0;

pub(super) fn button_width(label: &str) -> f32 {
    (label.chars().count() as f32 * BODY * 0.7 + 24.0).ceil()
}

pub(super) fn line(text: &str, size: f32, color: Color) -> El<'static> {
    let lines = if text.chars().count() > 64 { 2.0 } else { 1.0 };
    widget(
        text,
        size,
        color,
        HAlign::Left,
        VAlign::Middle,
        None,
        (size * 1.35 * lines).ceil(),
        Length::Fill,
    )
}

pub(super) fn hint(text: &str, size: f32) -> El<'static> {
    widget(
        text,
        size,
        MUTED,
        HAlign::Left,
        VAlign::Top,
        None,
        (size * 1.35 * 3.0).ceil(),
        Length::Fill,
    )
}

pub(super) fn readout(text: &str) -> El<'static> {
    widget(
        text,
        BODY,
        TEXT,
        HAlign::Right,
        VAlign::Middle,
        None,
        (BODY * 1.35).ceil(),
        Length::Fill,
    )
}

pub(super) fn button_face(label: &str, enabled: bool) -> El<'static> {
    let fill = if enabled { BUTTON } else { BUTTON_OFF };
    let color = if enabled { TEXT } else { MUTED };
    widget(
        label,
        BODY,
        color,
        HAlign::Center,
        VAlign::Middle,
        Some(fill),
        BUTTON_HEIGHT,
        Length::Fixed(button_width(label)),
    )
}

struct Plate {
    text: String,
    size: f32,
    color: Color,
    align: HAlign,
    valign: VAlign,
    fill: Option<Color>,
}

fn widget(
    text: &str,
    size: f32,
    color: Color,
    align: HAlign,
    valign: VAlign,
    fill: Option<Color>,
    height: f32,
    width: Length,
) -> El<'static> {
    iced::widget::canvas(Plate {
        text: text.to_owned(),
        size,
        color,
        align,
        valign,
        fill,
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
        if let Some(fill) = self.fill {
            scene::quad(bounds.x, bounds.y, bounds.width, bounds.height, 4.0, fill);
        }
        let (x, align) = match self.align {
            HAlign::Left => (bounds.x, self.align),
            HAlign::Center => (bounds.x + bounds.width * 0.5, self.align),
            HAlign::Right => (bounds.x + bounds.width, self.align),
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
