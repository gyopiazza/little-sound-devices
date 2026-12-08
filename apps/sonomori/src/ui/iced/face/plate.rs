//! Labels, card headers, lane tags, and the toolbar wordmark. The shapes and
//! glyphs record into the frame batch in `scene`, so a present does not prepare
//! each one separately.

use std::cell::RefCell;
use std::sync::OnceLock;

use nice_plug_iced::iced::advanced::graphics::text::Paragraph;
use nice_plug_iced::iced::advanced::text::{self, Paragraph as _};
use nice_plug_iced::iced::alignment::Vertical;
use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::widget::text::{Alignment, LineHeight, Shaping};
use nice_plug_iced::iced::{self, Length, Pixels, Rectangle, Renderer, Size, Theme};
use ui::core::scene::{self, HAlign, TextWeight, VAlign};

use crate::ui::Color;

use super::{
    DECK_MUTED, DECK_TEXT, DOCK_MUTED_TEXT, DOCK_TEXT, El, Message, ui_color,
};

const LOGO_SVG: &str = include_str!("../../../assets/sonomori-logo.svg");

pub(super) fn right(text: &str, size: f32, color: Color) -> El<'static> {
    widget(
        text,
        size,
        color,
        HAlign::Right,
        VAlign::Middle,
        TextWeight::Medium,
        (size * 1.35).ceil(),
        Length::Fill,
    )
}

pub(super) fn brand_right(height: f32, color: Color) -> El<'static> {
    iced::widget::canvas(LogoPlate { height, color })
        .width(Length::Fill)
        .height(Length::Fixed(height))
        .into()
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

pub(super) fn sample_title(title: &str, subtitle: &str) -> El<'static> {
    iced::widget::canvas(SampleTitlePlate {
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

struct SampleTitlePlate {
    title: String,
    subtitle: String,
}

#[derive(Default)]
struct TruncateCache {
    width_bits: u32,
    source: String,
    truncated: String,
}

impl canvas::Program<Message, Theme, Renderer> for SampleTitlePlate {
    type State = RefCell<TruncateCache>;

    fn draw(
        &self,
        state: &RefCell<TruncateCache>,
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        const SUBTITLE_SIZE: f32 = 12.5;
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
                bounds.width * 0.34,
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

struct LogoPlate {
    height: f32,
    color: Color,
}

impl canvas::Program<Message, Theme, Renderer> for LogoPlate {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let logo = logo();
        if logo.width <= 0.0 || logo.height <= 0.0 || bounds.width <= 0.0 {
            return Vec::new();
        }
        let scale = (self.height / logo.height).min(bounds.width / logo.width);
        let draw_w = logo.width * scale;
        let draw_h = logo.height * scale;
        let origin_x = bounds.x + bounds.width - draw_w;
        let origin_y = bounds.y + (bounds.height - draw_h) * 0.5;
        let color = ui_color(self.color);
        for &[x0, y0, x1, y1] in &logo.rects {
            scene::quad(
                origin_x + x0 * scale,
                origin_y + y0 * scale,
                (x1 - x0) * scale,
                (y1 - y0) * scale,
                0.0,
                color,
            );
        }
        Vec::new()
    }
}

struct Logo {
    width: f32,
    height: f32,
    /// Disjoint filled rectangles `[x0, y0, x1, y1]` in normalized ink coordinates.
    rects: Vec<[f32; 4]>,
}

fn logo() -> &'static Logo {
    static LOGO: OnceLock<Logo> = OnceLock::new();
    LOGO.get_or_init(|| parse_svg_logo(LOGO_SVG))
}

/// Decompose a rectilinear SVG `<path d="...">` (`M`/`H`/`V`/`Z`) into disjoint
/// filled rectangles under the nonzero winding rule, so the wordmark renders in
/// the single `scene::quad` batch without pulling in an SVG rasterizer.
fn parse_svg_logo(svg: &str) -> Logo {
    let mut subpaths: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut rest = svg;
    while let Some(pos) = rest.find("d=\"") {
        let after = &rest[pos + 3..];
        let Some(end) = after.find('"') else {
            break;
        };
        parse_rectilinear_path(&after[..end], &mut subpaths);
        rest = &after[end + 1..];
    }

    let mut edges: Vec<(f32, f32, f32, i32)> = Vec::new();
    let mut xs: Vec<f32> = Vec::new();
    for sp in &subpaths {
        if sp.len() < 2 {
            continue;
        }
        for i in 0..sp.len() {
            let a = sp[i];
            let b = sp[(i + 1) % sp.len()];
            if (a.1 - b.1).abs() < 1e-4 && (a.0 - b.0).abs() > 1e-4 {
                let (x_min, x_max, dir) = if a.0 < b.0 {
                    (a.0, b.0, 1)
                } else {
                    (b.0, a.0, -1)
                };
                edges.push((a.1, x_min, x_max, dir));
                xs.push(x_min);
                xs.push(x_max);
            }
        }
    }

    xs.sort_by(|a, b| a.total_cmp(b));
    xs.dedup_by(|a, b| (*a - *b).abs() < 1e-4);

    let mut strips: Vec<[f32; 4]> = Vec::new();
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x1 - x0 < 1e-4 {
            continue;
        }
        let xm = (x0 + x1) * 0.5;
        let mut active: Vec<(f32, i32)> = edges
            .iter()
            .filter(|&&(_, x_min, x_max, _)| x_min <= xm && xm <= x_max)
            .map(|&(y, _, _, dir)| (y, dir))
            .collect();
        active.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut winding = 0;
        let mut y_start = 0.0;
        for (y, dir) in active {
            let prev = winding;
            winding += dir;
            if prev == 0 && winding != 0 {
                y_start = y;
            } else if prev != 0 && winding == 0 && y - y_start > 1e-4 {
                strips.push([x0, y_start, x1, y]);
            }
        }
    }

    // Split any sub-pixel overlap sliver at its horizontal neighbors' y-edges
    // so it merges into full-width bars instead of getting dropped by `scene::quad`.
    let mut expanded: Vec<[f32; 4]> = Vec::with_capacity(strips.len());
    for &[x0, y0, x1, y1] in &strips {
        if x1 - x0 < 1.0 {
            let mut cuts = vec![y0, y1];
            for &[rx0, ry0, rx1, ry1] in &strips {
                if (rx1 - x0).abs() < 1e-4 || (rx0 - x1).abs() < 1e-4 {
                    if y0 + 1e-4 < ry0 && ry0 < y1 - 1e-4 {
                        cuts.push(ry0);
                    }
                    if y0 + 1e-4 < ry1 && ry1 < y1 - 1e-4 {
                        cuts.push(ry1);
                    }
                }
            }
            cuts.sort_by(|a, b| a.total_cmp(b));
            cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
            for pair in cuts.windows(2) {
                expanded.push([x0, pair[0], x1, pair[1]]);
            }
        } else {
            expanded.push([x0, y0, x1, y1]);
        }
    }

    let mut rects: Vec<[f32; 4]> = Vec::with_capacity(expanded.len());
    for r in expanded {
        if let Some(m) = rects.iter_mut().find(|m| {
            (m[1] - r[1]).abs() < 1e-4 && (m[3] - r[3]).abs() < 1e-4 && (m[2] - r[0]).abs() < 1e-4
        }) {
            m[2] = r[2];
        } else {
            rects.push(r);
        }
    }

    if rects.is_empty() {
        return Logo {
            width: 0.0,
            height: 0.0,
            rects,
        };
    }

    let min_x = rects.iter().map(|r| r[0]).fold(f32::INFINITY, f32::min);
    let min_y = rects.iter().map(|r| r[1]).fold(f32::INFINITY, f32::min);
    let max_x = rects.iter().map(|r| r[2]).fold(f32::NEG_INFINITY, f32::max);
    let max_y = rects.iter().map(|r| r[3]).fold(f32::NEG_INFINITY, f32::max);
    for r in &mut rects {
        r[0] -= min_x;
        r[1] -= min_y;
        r[2] -= min_x;
        r[3] -= min_y;
    }

    Logo {
        width: max_x - min_x,
        height: max_y - min_y,
        rects,
    }
}

fn parse_rectilinear_path(d: &str, out: &mut Vec<Vec<(f32, f32)>>) {
    let bytes = d.as_bytes();
    let mut i = 0;
    let mut x = 0.0_f32;
    let mut y = 0.0_f32;
    let mut current: Vec<(f32, f32)> = Vec::new();

    let next_number = |bytes: &[u8], idx: &mut usize| -> Option<f32> {
        while *idx < bytes.len() && (bytes[*idx].is_ascii_whitespace() || bytes[*idx] == b',') {
            *idx += 1;
        }
        let start = *idx;
        if *idx < bytes.len() && (bytes[*idx] == b'-' || bytes[*idx] == b'+') {
            *idx += 1;
        }
        while *idx < bytes.len() && (bytes[*idx].is_ascii_digit() || bytes[*idx] == b'.') {
            *idx += 1;
        }
        if *idx == start {
            return None;
        }
        std::str::from_utf8(&bytes[start..*idx]).ok()?.parse().ok()
    };

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let cmd = bytes[i];
        i += 1;
        match cmd {
            b'M' => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
                if let (Some(nx), Some(ny)) = (next_number(bytes, &mut i), next_number(bytes, &mut i))
                {
                    x = nx;
                    y = ny;
                    current.push((x, y));
                }
            }
            b'H' => {
                if let Some(nx) = next_number(bytes, &mut i) {
                    x = nx;
                    current.push((x, y));
                }
            }
            b'V' => {
                if let Some(ny) = next_number(bytes, &mut i) {
                    y = ny;
                    current.push((x, y));
                }
            }
            b'Z' | b'z' if !current.is_empty() => {
                out.push(std::mem::take(&mut current));
            }
            _ => {}
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(logo: &Logo, x: f32, y: f32) -> bool {
        logo.rects
            .iter()
            .any(|&[x0, y0, x1, y1]| x0 <= x && x <= x1 && y0 <= y && y <= y1)
    }

    #[test]
    fn sonomori_svg_decomposes_without_slivers_and_keeps_counter_holes() {
        let logo = logo();
        assert!((logo.width - 189.9).abs() < 0.01);
        assert!((logo.height - 22.5).abs() < 0.01);
        assert!(!logo.rects.is_empty());

        for &[x0, y0, x1, y1] in &logo.rects {
            assert!(
                x1 - x0 >= 4.0 && y1 - y0 >= 4.0,
                "unexpected sliver rect: [{x0}, {y0}, {x1}, {y1}]"
            );
        }

        // First 'O' stroke is filled; its counter hole is open.
        assert!(hit(logo, 25.5, 11.25));
        assert!(!hit(logo, 32.4, 11.25));

        // 'R' top loop stroke is filled; its counter hole is open.
        assert!(hit(logo, 162.0, 6.75));
        assert!(!hit(logo, 169.0, 6.75));

        // Final 'I' vertical stem is filled.
        assert!(hit(logo, 187.5, 11.25));
    }

    #[test]
    fn sample_name_truncates_with_ellipsis_to_fit_width() {
        let short = "kick.wav";
        assert_eq!(truncate_with_ellipsis(short, 200.0, 12.5), short);

        let long = "very_long_vintage_drum_break_128bpm_stereo_master.wav";
        let max_w = 120.0;
        let out = truncate_with_ellipsis(long, max_w, 12.5);
        assert!(out.ends_with("..."), "expected ellipsis, got {out:?}");
        assert!(out.len() < long.len());
        assert!(
            measure_single_line_width(&out, 12.5) <= max_w,
            "truncated {out:?} exceeded {max_w}px"
        );
    }
}
