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

    /// Scale opacity. RGB stays straight; the backend premultiplies when it paints.
    #[allow(dead_code)]
    #[inline(always)]
    pub fn fade(self, factor: f32) -> Self {
        Self {
            r: self.r,
            g: self.g,
            b: self.b,
            a: (self.a as f32 * factor + 0.5) as u8,
        }
    }

    /// Move the ink toward white. `amount` is 0 for this color and 1 for white.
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

    /// Blend from `self` toward `other` in straight sRGB.
    #[inline(always)]
    pub fn mix(self, other: Self, amount: f32) -> Self {
        let t = amount.clamp(0.0, 1.0);
        let channel =
            |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t + 0.5).clamp(0.0, 255.0) as u8;
        Self {
            r: channel(self.r, other.r),
            g: channel(self.g, other.g),
            b: channel(self.b, other.b),
            a: channel(self.a, other.a),
        }
    }
}

#[allow(dead_code)]
pub const ACCENT: Color = Color::rgb(86, 196, 184);
#[allow(dead_code)]
pub const MUTED: Color = Color::rgb(140, 144, 150);
#[allow(dead_code)]
pub const TRACK: Color = Color::rgb(38, 40, 46);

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

    #[inline(always)]
    pub fn center(self) -> Point {
        Point {
            x: (self.min_x + self.max_x) * 0.5,
            y: (self.min_y + self.max_y) * 0.5,
        }
    }

    #[allow(dead_code)]
    #[inline(always)]
    pub fn shrink(self, amount: f32) -> Self {
        Self {
            min_x: self.min_x + amount,
            min_y: self.min_y + amount,
            max_x: self.max_x - amount,
            max_y: self.max_y - amount,
        }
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
    Import,
    Randomize,
    Undo,
    Save,
    Load,
}

/// Glyph on a slice card's badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeIcon {
    /// Take the slice out of the pick.
    Exclude,
    /// Put an excluded slice back.
    Restore,
    /// Slice is locked; clicking unlocks it.
    Lock,
    /// Selected slice is unlocked; clicking locks it.
    Unlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonContent<'a> {
    Text(&'a str),
    Icon(Icon),
    #[allow(dead_code)]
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
    #[allow(dead_code)]
    pub const fn rect(label: &'a str) -> Self {
        Self {
            shape: ButtonShape::Rect,
            size: ButtonSize::Regular,
            content: ButtonContent::Text(label),
            enabled: true,
            active: false,
        }
    }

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

    #[allow(dead_code)]
    pub const fn small_icon(icon: Icon) -> Self {
        Self {
            shape: ButtonShape::Rect,
            size: ButtonSize::Small,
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

/// Bulk paint into one allocated rectangle. Methods are static dispatch.
pub trait Painter {
    fn fill(&mut self, rect: Rect, radius: f32, color: Color);
    fn line(&mut self, from: Point, to: Point, width: f32, color: Color);
    fn text_centered(&mut self, at: Point, text: &str, size: f32, color: Color);

    /// Playhead mark. It moves every step. The default paints it with `fill`.
    /// A backend can keep it out of a cached mesh so the cells under it stay put.
    fn highlight(&mut self, rect: Rect, radius: f32, color: Color) {
        self.fill(rect, radius, color);
    }

    /// Button that shows while the pointer is over slice card `card`, counted
    /// in paint order. `hit` is the clickable area: X in canvas units, Y in
    /// points. The glyph is drawn at a fixed point size centered on `hit`, so
    /// it stays round when the canvas X is scaled. The default draws nothing.
    fn badge(&mut self, _card: usize, _hit: Rect, _icon: BadgeIcon) {}
}

/// What the editor can draw. A UI library implements this once.
///
/// The paint loop is generic over the backend, so line and fill calls inline
/// into that library. There is no intermediate command list.
pub trait Surface: Sized {
    type Painter<'a>: Painter
    where
        Self: 'a;

    fn status_right(&mut self, text: &str);
    fn brand_right(&mut self);
    fn header_split(&mut self, left: impl FnOnce(&mut Self), right: impl FnOnce(&mut Self));
    fn sample_title(&mut self, title: &str, subtitle: &str);
    fn header_meter(&mut self, fraction: f32, text: &str);
    fn lane_tag(&mut self, color: Color, name: &str, body: impl FnOnce(&mut Self));
    fn button(&mut self, button: Button<'_>) -> bool;
    fn dark_button(&mut self, button: Button<'_>) -> bool;
    fn row(&mut self, body: impl FnOnce(&mut Self));
    fn col(&mut self, body: impl FnOnce(&mut Self));

    /// One horizontal deck of columnar control modules separated by vertical hairlines.
    fn deck_row(&mut self, body: impl FnOnce(&mut Self));

    /// One columnar module in the control deck with uppercase header and optional meta.
    fn deck_section(&mut self, portion: u16, title: &str, meta: &str, body: impl FnOnce(&mut Self));

    /// One columnar module in the control deck with custom right-aligned header controls.
    fn deck_section_with_header(
        &mut self,
        portion: u16,
        title: &str,
        header_right: impl FnOnce(&mut Self),
        body: impl FnOnce(&mut Self),
    );

    /// One horizontal row of knobs inside a control section.
    fn knob_row(&mut self, body: impl FnOnce(&mut Self));

    /// One horizontal bank of vertical faders inside a control section.
    fn fader_row(&mut self, body: impl FnOnce(&mut Self));

    /// Rotary control for one parameter. The name and the readout belong to
    /// the control. The readout is centered under the dial. A gesture opens
    /// and closes on the host.
    fn param_knob<P: Param>(&mut self, label: &str, param: &P, setter: &ParamSetter<'_>);

    /// Large focal rotary control for a primary parameter.
    fn hero_knob<P: Param>(&mut self, label: &str, param: &P, setter: &ParamSetter<'_>);

    /// Vertical fader for one parameter.
    fn param_fader<P: Param>(
        &mut self,
        label: &str,
        param: &P,
        bipolar: bool,
        setter: &ParamSetter<'_>,
    );

    /// Discrete `< value >` stepper with a label underneath. Returns -1, 0, or +1.
    fn stepper(&mut self, label: &str, value: &str, can_dec: bool, can_inc: bool) -> i32;

    /// Compact inline `< value >` stepper for the header bar. Returns -1, 0, or +1.
    fn inline_stepper(&mut self, value: &str, can_dec: bool, can_inc: bool) -> i32;

    /// Segmented toggle pill group with a label underneath. Returns clicked index.
    fn segmented(&mut self, label: &str, options: &[&str], active: usize) -> Option<usize>;

    /// Binary toggle switch with flanking off/on labels. Returns `Some(next)` when toggled.
    fn switch(&mut self, checked: bool, off_label: &str, on_label: &str) -> Option<bool>;

    /// Read-only disabled rotary control (e.g. BPM synced to the DAW host).
    fn disabled_knob(&mut self, label: &str, fraction: f32, readout: &str);
    fn footer(&mut self, left: &str, center: &str, right: &str);

    /// The next `canvas` is the waveform. `frames` is the loaded sample length.
    /// A backend can redraw playheads over a cached waveform.
    fn animate_wave(&mut self, _frames: u32) {}

    /// The next `canvas` is one pattern lane. `steps` is the grid length.
    /// A backend can move that lane's playhead without rebuilding the cells.
    fn animate_lane(&mut self, _steps: u16) {}

    /// Hover description shown centered in the footer while the pointer is over
    /// the next interactive control (button, knob, fader, stepper, segmented
    /// toggle, or canvas).
    fn hint(&mut self, _text: &'static str) {}

    fn canvas<'a, R>(
        &'a mut self,
        breadth: Breadth,
        height: f32,
        sense: Sense,
        draw: impl FnOnce(Rect, &mut Self::Painter<'a>, Option<Point>) -> R,
    ) -> R;
    /// True while the Shift modifier is held (e.g. Shift+Click to cycle flams).
    fn shift_held(&self) -> bool {
        false
    }

    fn request_repaint(&mut self);
}

#[cfg(test)]
mod tests {
    use super::Color;

    #[test]
    fn fade_scales_opacity_not_the_ink() {
        let color = Color::rgb(232, 168, 74).fade(0.28);
        assert_eq!((color.r, color.g, color.b), (232, 168, 74));
        assert!(color.a < 255);
    }

    #[test]
    fn lift_moves_toward_white_and_keeps_the_alpha() {
        let color = Color::rgba(42, 41, 46, 200).lift(0.5);
        assert_eq!((color.r, color.g, color.b), (149, 148, 151));
        assert_eq!(color.a, 200);
        assert_eq!(Color::rgb(10, 20, 30).lift(0.0), Color::rgb(10, 20, 30));
    }

    #[test]
    fn mix_interpolates_between_endpoints() {
        let low = Color::rgb(30, 30, 34);
        let high = Color::rgb(230, 170, 74);
        assert_eq!(low.mix(high, 0.0), low);
        assert_eq!(low.mix(high, 1.0), high);
        assert_eq!(low.mix(high, 0.5), Color::rgb(130, 100, 54));
    }
}
