//! Labels, headers, lane tags, footer, and right-aligned brand wordmark,
//! batched into `ui::core::scene`.

use std::cell::RefCell;

use nice_plug_iced::iced::advanced::graphics::text::Paragraph;
use nice_plug_iced::iced::advanced::text::{self, Paragraph as _};
use nice_plug_iced::iced::alignment::Vertical;
use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::widget::text::{Alignment, LineHeight, Shaping};
use nice_plug_iced::iced::{self, Length, Pixels, Rectangle, Renderer, Size, Theme};
use ui::core::scene::{self, HAlign, TextWeight, VAlign};

use crate::ui::Color;

use super::{DECK_MUTED, DECK_TEXT, DOCK_MUTED_TEXT, DOCK_TEXT, El, Message, ui_color};

pub(super) fn brand_right(color: Color) -> El<'static> {
    widget(
        "ARPEGGIATOR",
        11.5,
        color,
        HAlign::Right,
        VAlign::Middle,
        TextWeight::Bold,
        18.0,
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
        title_color: DECK_TEXT,
        meta_color: DECK_MUTED,
    })
    .width(Length::Fill)
    .height(Length::Fixed(height))
    .into()
}

pub(super) fn chord_title(title: &str, subtitle: &str) -> El<'static> {
    iced::widget::canvas(ChordTitlePlate {
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
    })
    .width(Length::Fill)
    .height(Length::Fixed(30.0))
    .into()
}

pub(super) fn control_label(text: &str, size: f32, height: f32, color: Color) -> El<'static> {
    widget(
        text,
        size,
        color,
        HAlign::Center,
        VAlign::Middle,
        TextWeight::Medium,
        height,
        Length::Fill,
    )
}

pub(super) fn centered_label_weighted(
    text: &str,
    size: f32,
    color: Color,
    weight: TextWeight,
    width: Length,
) -> El<'static> {
    widget(
        text,
        size,
        color,
        HAlign::Center,
        VAlign::Middle,
        weight,
        (size * 1.35).ceil(),
        width,
    )
}

pub(super) fn footer_bar(left: &str, center: &str, right: &str) -> El<'static> {
    iced::widget::canvas(FooterPlate {
        left: left.to_owned(),
        center: center.to_owned(),
        right: right.to_owned(),
    })
    .width(Length::Fill)
    .height(Length::Fixed(24.0))
    .into()
}

pub(super) fn footer_hint(text: &str) -> El<'static> {
    iced::widget::canvas(FooterHintPlate {
        text: text.to_owned(),
    })
    .width(Length::Fill)
    .height(Length::Fixed(24.0))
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
    weight: TextWeight,
}

#[allow(clippy::too_many_arguments)]
fn widget(
    text: &str,
    size: f32,
    color: Color,
    align: HAlign,
    valign: VAlign,
    weight: TextWeight,
    height: f32,
    width: Length,
) -> El<'static> {
    iced::widget::canvas(Plate {
        text: text.to_owned(),
        size,
        color,
        align,
        valign,
        weight,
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
        scene::text_weighted(
            x,
            y,
            bounds.width,
            self.size,
            ui_color(self.color),
            align,
            self.valign,
            1.2,
            self.weight,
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
    title_color: Color,
    meta_color: Color,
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
            scene::text_weighted(
                bounds.x,
                y,
                bounds.width,
                self.size,
                ui_color(self.title_color),
                HAlign::Left,
                VAlign::Middle,
                1.2,
                TextWeight::Bold,
                &self.title,
            );
        }
        if !self.meta.is_empty() {
            scene::text_weighted(
                bounds.x + bounds.width,
                y,
                bounds.width,
                self.meta_size,
                ui_color(self.meta_color),
                HAlign::Right,
                VAlign::Middle,
                1.2,
                TextWeight::Medium,
                &self.meta,
            );
        }
        Vec::new()
    }
}

struct ChordTitlePlate {
    title: String,
    subtitle: String,
}

#[derive(Default)]
struct TruncateCache {
    width_bits: u32,
    source: String,
    truncated: String,
}

impl canvas::Program<Message, Theme, Renderer> for ChordTitlePlate {
    type State = RefCell<TruncateCache>;

    fn draw(
        &self,
        state: &RefCell<TruncateCache>,
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        const SUBTITLE_SIZE: f32 = 12.0;
        scene::text_weighted(
            bounds.x,
            bounds.y + 7.0,
            bounds.width,
            9.5,
            ui_color(DECK_MUTED),
            HAlign::Left,
            VAlign::Middle,
            1.1,
            TextWeight::Bold,
            &self.title,
        );
        let width_bits = bounds.width.to_bits();
        let mut cache = state.borrow_mut();
        if cache.width_bits != width_bits || cache.source != self.subtitle {
            cache.width_bits = width_bits;
            cache.source.clone_from(&self.subtitle);
            cache.truncated = truncate_with_ellipsis(&self.subtitle, bounds.width, SUBTITLE_SIZE);
        }
        scene::text_weighted(
            bounds.x,
            bounds.y + 21.0,
            f32::INFINITY,
            SUBTITLE_SIZE,
            ui_color(DECK_TEXT),
            HAlign::Left,
            VAlign::Middle,
            1.1,
            TextWeight::Regular,
            &cache.truncated,
        );
        Vec::new()
    }
}

fn measure_single_line_width(label: &str, text_size: f32) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let paragraph = Paragraph::with_text(text::Text {
        content: label,
        bounds: Size::INFINITE,
        size: Pixels(text_size),
        line_height: LineHeight::Relative(1.1),
        font: scene::font(TextWeight::Regular),
        align_x: Alignment::Left,
        align_y: Vertical::Center,
        shaping: Shaping::Basic,
        wrapping: text::Wrapping::None,
    });
    paragraph.min_width()
}

fn truncate_with_ellipsis(label: &str, max_width: f32, text_size: f32) -> String {
    if label.is_empty() || max_width <= 0.0 {
        return String::new();
    }
    if measure_single_line_width(label, text_size) <= max_width {
        return label.to_owned();
    }
    const ELLIPSIS: &str = "...";
    if measure_single_line_width(ELLIPSIS, text_size) >= max_width {
        return ELLIPSIS.to_owned();
    }
    let boundaries: Vec<usize> = label.char_indices().map(|(i, _)| i).collect();
    let mut lo = 0usize;
    let mut hi = boundaries.len();
    let mut best = 0usize;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let end = boundaries[mid];
        let prefix = label[..end].trim_end();
        let candidate = format!("{prefix}{ELLIPSIS}");
        if measure_single_line_width(&candidate, text_size) <= max_width {
            best = end;
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    format!("{}{ELLIPSIS}", label[..best].trim_end())
}

struct FooterPlate {
    left: String,
    center: String,
    right: String,
}

impl canvas::Program<Message, Theme, Renderer> for FooterPlate {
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
        let color = ui_color(DOCK_MUTED_TEXT);
        let size = 10.5;
        if !self.left.is_empty() {
            scene::text_weighted(
                bounds.x,
                y,
                bounds.width * 0.36,
                size,
                color,
                HAlign::Left,
                VAlign::Middle,
                1.2,
                TextWeight::Medium,
                &self.left,
            );
        }
        if !self.center.is_empty() {
            scene::text_weighted(
                bounds.x + bounds.width * 0.5,
                y,
                bounds.width * 0.34,
                size,
                ui_color(DOCK_TEXT),
                HAlign::Center,
                VAlign::Middle,
                1.2,
                TextWeight::Bold,
                &self.center,
            );
        }
        if !self.right.is_empty() {
            scene::text_weighted(
                bounds.x + bounds.width,
                y,
                bounds.width * 0.36,
                size,
                color,
                HAlign::Right,
                VAlign::Middle,
                1.2,
                TextWeight::Medium,
                &self.right,
            );
        }
        Vec::new()
    }
}

struct FooterHintPlate {
    text: String,
}

impl canvas::Program<Message, Theme, Renderer> for FooterHintPlate {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        if !self.text.is_empty() {
            scene::text_weighted(
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
                bounds.width,
                10.5,
                ui_color(DOCK_TEXT),
                HAlign::Center,
                VAlign::Middle,
                1.2,
                TextWeight::Medium,
                &self.text,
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
        let bar_w = 3.0;
        let bar_h = 12.0_f32.min((bounds.height - 8.0).max(4.0));
        let bar_x = bounds.x + 9.0;
        let bar_y = bounds.y + (bounds.height - bar_h) * 0.5;
        scene::quad(bar_x, bar_y, bar_w, bar_h, bar_w * 0.5, ui_color(self.color));
        let text_x = bar_x + bar_w + 7.0;
        let text_w = (bounds.x + bounds.width - text_x - 4.0).max(1.0);
        scene::text_weighted(
            text_x,
            bounds.y + bounds.height * 0.5,
            text_w,
            self.size,
            ui_color(DOCK_TEXT),
            HAlign::Left,
            VAlign::Middle,
            1.2,
            TextWeight::Bold,
            &self.name,
        );
        Vec::new()
    }
}
