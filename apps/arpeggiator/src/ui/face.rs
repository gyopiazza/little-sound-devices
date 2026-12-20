use nice_plug::prelude::{Param, ParamSetter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    #[inline(always)]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[inline(always)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    #[inline(always)]
    pub fn lift(self, amount: f32) -> Self {
        let t = amount.clamp(0.0, 1.0);
        let channel = |value: u8| (value as f32 + (255.0 - value as f32) * t + 0.5) as u8;
        Self {
            r: channel(self.r),
            g: channel(self.g),
            b: channel(self.b),
            a: self.a,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl Rect {
    #[inline(always)]
    pub fn from_min_size(min: Point, width: f32, height: f32) -> Self {
        Self {
            min_x: min.x,
            min_y: min.y,
            max_x: min.x + width,
            max_y: min.y + height,
        }
    }

    #[inline(always)]
    pub fn left(self) -> f32 {
        self.min_x
    }

    #[inline(always)]
    pub fn top(self) -> f32 {
        self.min_y
    }

    #[inline(always)]
    pub fn width(self) -> f32 {
        self.max_x - self.min_x
    }

    #[inline(always)]
    pub fn height(self) -> f32 {
        self.max_y - self.min_y
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Breadth {
    #[allow(dead_code)]
    Fixed(f32),
    Fill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sense {
    #[allow(dead_code)]
    Hover,
    Click,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonShape {
    Round,
    Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonSize {
    Regular,
    Small,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Stop,
    Latch,
    Unlatch,
    Clear,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonContent<'a> {
    Text(&'a str),
    Icon(Icon),
    IconText(Icon, &'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Button<'a> {
    pub shape: ButtonShape,
    pub size: ButtonSize,
    pub content: ButtonContent<'a>,
    pub enabled: bool,
    pub active: bool,
}

impl<'a> Button<'a> {
    pub const fn small_rect(label: &'a str) -> Self {
        Self {
            shape: ButtonShape::Rect,
            size: ButtonSize::Small,
            content: ButtonContent::Text(label),
            enabled: true,
            active: false,
        }
    }

    pub const fn rect_icon_text(icon: Icon, label: &'a str) -> Self {
        Self {
            shape: ButtonShape::Rect,
            size: ButtonSize::Regular,
            content: ButtonContent::IconText(icon, label),
            enabled: true,
            active: false,
        }
    }

    pub const fn round_icon(icon: Icon) -> Self {
        Self {
            shape: ButtonShape::Round,
            size: ButtonSize::Regular,
            content: ButtonContent::Icon(icon),
            enabled: true,
            active: false,
        }
    }

    pub const fn rect_icon(icon: Icon) -> Self {
        Self {
            shape: ButtonShape::Rect,
            size: ButtonSize::Regular,
            content: ButtonContent::Icon(icon),
            enabled: true,
            active: false,
        }
    }

    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
}

/// Bulk paint into one allocated rectangle.
pub trait Painter {
    fn fill(&mut self, rect: Rect, radius: f32, color: Color);
    fn text_centered(&mut self, at: Point, text: &str, size: f32, color: Color);
}

/// Backend-agnostic UI surface mirroring Sonomori's `Surface` trait.
pub trait Surface: Sized {
    type Painter<'a>: Painter
    where
        Self: 'a;

    fn brand_right(&mut self);
    fn header_split(&mut self, left: impl FnOnce(&mut Self), right: impl FnOnce(&mut Self));
    fn chord_title(&mut self, title: &str, subtitle: &str);
    fn note_badge(&mut self);
    fn lane_tag(&mut self, color: Color, name: &str, body: impl FnOnce(&mut Self));
    fn button(&mut self, button: Button<'_>) -> bool;
    fn dark_button(&mut self, button: Button<'_>) -> bool;
    fn row(&mut self, body: impl FnOnce(&mut Self));
    fn col(&mut self, body: impl FnOnce(&mut Self));
    fn deck_row(&mut self, body: impl FnOnce(&mut Self));
    fn deck_section(&mut self, portion: u16, title: &str, meta: &str, body: impl FnOnce(&mut Self));
    fn deck_section_with_header(
        &mut self,
        portion: u16,
        title: &str,
        header_right: impl FnOnce(&mut Self),
        body: impl FnOnce(&mut Self),
    );
    fn knob_row(&mut self, body: impl FnOnce(&mut Self));
    fn fader_row(&mut self, body: impl FnOnce(&mut Self));
    fn param_knob<P: Param>(&mut self, label: &str, param: &P, setter: &ParamSetter<'_>);
    fn param_fader<P: Param>(
        &mut self,
        label: &str,
        param: &P,
        bipolar: bool,
        setter: &ParamSetter<'_>,
    );
    fn stepper(&mut self, label: &str, value: &str, can_dec: bool, can_inc: bool) -> i32;
    fn segmented(&mut self, label: &str, options: &[&str], active: usize) -> Option<usize>;
    fn switch(&mut self, checked: bool, off_label: &str, on_label: &str) -> Option<bool>;
    fn disabled_knob(&mut self, label: &str, fraction: f32, readout: &str);
    fn footer(&mut self, left: &str, center: &str, right: &str);
    fn animate_keys(&mut self) {}
    fn animate_steps(&mut self, _steps: u16) {}
    fn hint(&mut self, _text: &'static str) {}
    fn canvas<'a, R>(
        &'a mut self,
        breadth: Breadth,
        height: f32,
        sense: Sense,
        draw: impl FnOnce(Rect, &mut Self::Painter<'a>, Option<Point>) -> R,
    ) -> R;
    fn shift_held(&self) -> bool {
        false
    }
    fn request_repaint(&mut self);
}
