//! Straight sRGB 8-bit color with iced conversions.

use nice_plug_iced::iced;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    #[inline(always)]
    pub fn fade(self, factor: f32) -> Self {
        Self {
            r: self.r,
            g: self.g,
            b: self.b,
            a: (self.a as f32 * factor + 0.5).clamp(0.0, 255.0) as u8,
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

    /// Convert to an `iced::Color`.
    ///
    /// iced stores sRGB and its shader multiplies rgb by alpha. Pass straight
    /// bytes without decoding or premultiplying.
    #[inline(always)]
    pub fn into_iced(self) -> iced::Color {
        iced::Color::from_rgba8(self.r, self.g, self.b, self.a as f32 / 255.0)
    }

    /// Convert from an `iced::Color` back into straight 8-bit sRGB.
    #[inline(always)]
    pub fn from_iced(c: iced::Color) -> Self {
        Self {
            r: (c.r.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            g: (c.g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            b: (c.b.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            a: (c.a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
        }
    }
}

impl From<Color> for iced::Color {
    #[inline(always)]
    fn from(color: Color) -> Self {
        color.into_iced()
    }
}

impl From<iced::Color> for Color {
    #[inline(always)]
    fn from(color: iced::Color) -> Self {
        Self::from_iced(color)
    }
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

    #[test]
    fn iced_roundtrip_preserves_bytes() {
        let orig = Color::rgba(86, 196, 184, 128);
        let round = Color::from_iced(orig.into_iced());
        assert_eq!(round, orig);
    }
}
