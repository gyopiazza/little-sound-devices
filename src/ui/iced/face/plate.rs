//! Labels, card headers, and lane tags. The shapes and glyphs record into the
//! frame batch in `scene`, so a present does not prepare each one separately.

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Length, Rectangle, Renderer, Theme};

use crate::ui::{Color, MUTED};

use super::scene::{self, HAlign, VAlign};
use super::{El, Message, TEXT};

pub(super) fn right(text: &str, size: f32, color: Color) -> El<'static> {
    widget(
        text,
        size,
        color,
        HAlign::Right,
        VAlign::Middle,
        (size * 1.35).ceil(),
        Length::Fill,
    )
}

pub(super) fn header(title: &str, meta: &str, size: f32, meta_size: f32) -> El<'static> {
    let height = (size * 1.35).ceil();
    iced::widget::canvas(HeaderPlate {
        title: title.to_owned(),
        meta: meta.to_owned(),
        size,
        meta_size,
    })
    .width(Length::Fill)
    .height(Length::Fixed(height))
    .into()
}

pub(super) fn lane_tag(color: Color, name: &str, width: f32, height: f32, size: f32) -> El<'static> {
    iced::widget::canvas(LaneTagPlate {
        color,
        name: name.to_owned(),
        size,
    })
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .into()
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

struct HeaderPlate {
    title: String,
    meta: String,
    size: f32,
    meta_size: f32,
}

impl canvas::Program<Message, Theme, Renderer> for HeaderPlate {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let y = bounds.y + bounds.height * 0.5;
        if !self.title.is_empty() {
            scene::text(
                bounds.x,
                y,
                bounds.width,
                self.size,
                TEXT,
                HAlign::Left,
                VAlign::Middle,
                1.2,
                &self.title,
            );
        }
        if !self.meta.is_empty() {
            scene::text(
                bounds.x + bounds.width,
                y,
                bounds.width,
                self.meta_size,
                MUTED,
                HAlign::Right,
                VAlign::Middle,
                1.2,
                &self.meta,
            );
        }
        Vec::new()
    }
}

struct LaneTagPlate {
    color: Color,
    name: String,
    size: f32,
}

impl canvas::Program<Message, Theme, Renderer> for LaneTagPlate {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        scene::quad(
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            crate::editor::LANE_WELL_RADIUS,
            crate::editor::WAVE_WELL,
        );
        let bar_w = 3.0;
        let bar_h = 12.0_f32.min((bounds.height - 8.0).max(4.0));
        let bar_x = bounds.x + 9.0;
        let bar_y = bounds.y + (bounds.height - bar_h) * 0.5;
        scene::quad(bar_x, bar_y, bar_w, bar_h, bar_w * 0.5, self.color);
        let text_x = bar_x + bar_w + 7.0;
        let text_w = (bounds.x + bounds.width - text_x - 6.0).max(1.0);
        scene::text(
            text_x,
            bounds.y + bounds.height * 0.5,
            text_w,
            self.size,
            TEXT,
            HAlign::Left,
            VAlign::Middle,
            1.2,
            &self.name,
        );
        Vec::new()
    }
}
