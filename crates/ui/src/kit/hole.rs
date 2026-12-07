//! The recessed black well a knob or button sits in. Figma component `Hole`.
//!
//! [`paint`] draws a circular hole and [`paint_rounded_rect`] draws its
//! rounded-rectangle counterpart. Both share the same drop shadow, top lip,
//! black well, and bottom inner light so knobs and buttons belong to one
//! surface.

use nice_plug_iced::iced::border::Radius;
use nice_plug_iced::iced::widget::canvas::{self, Path};
use nice_plug_iced::iced::{Color, Point, Rectangle, Size};

use super::tokens::{
    FIGMA_HOLE, FIGMA_HOLE_LIGHT_OFFSET_Y, FIGMA_LIP_OFFSET_Y, FIGMA_SHADOW_BLUR,
    FIGMA_SHADOW_OFFSET_Y, Tokens,
};

/// Colors used to paint a recessed well.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoleColors {
    pub hole: Color,
    pub hole_light: Color,
    pub hole_lip: Color,
    pub shadow: Color,
}

impl HoleColors {
    /// Extracts the default recessed-well colors from [`Tokens`].
    pub const fn from_tokens(tokens: &Tokens) -> Self {
        Self {
            hole: tokens.palette.knob_hole,
            hole_light: tokens.palette.knob_hole_light,
            hole_lip: tokens.palette.knob_hole_lip,
            shadow: tokens.palette.knob_shadow,
        }
    }
}

/// Draws the circular recessed well centered on `center`.
pub fn paint(frame: &mut canvas::Frame, center: Point, diameter: f32, colors: HoleColors) {
    if diameter <= 0.0 {
        return;
    }
    let hole_r = diameter * 0.5;
    let scale = diameter / FIGMA_HOLE;
    paint_shadow(frame, center, hole_r, scale, colors.shadow);
    paint_lip(frame, center, hole_r, scale, colors.hole_lip);
    paint_bottom_light(frame, center, hole_r, scale, colors.hole_light);
    frame.fill(&Path::circle(center, hole_r), colors.hole);
}

/// Draws a rounded-rectangle recessed well with the same shadow, lip, bottom
/// catch-light, and well as [`paint`]. `scale` is `reference_extent / FIGMA_HOLE`.
pub fn paint_rounded_rect(
    frame: &mut canvas::Frame,
    rect: Rectangle,
    radius: f32,
    scale: f32,
    colors: HoleColors,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 || scale <= 0.0 {
        return;
    }
    let radius = radius.clamp(0.0, rect.width.min(rect.height) * 0.5);
    paint_rect_shadow(frame, rect, radius, scale, colors.shadow);
    paint_rect_lip(frame, rect, radius, scale, colors.hole_lip);
    paint_rect_bottom_light(frame, rect, radius, scale, colors.hole_light);
    frame.fill(
        &Path::rounded_rectangle(rect.position(), rect.size(), Radius::new(radius)),
        colors.hole,
    );
}

fn paint_rect_shadow(
    frame: &mut canvas::Frame,
    rect: Rectangle,
    radius: f32,
    scale: f32,
    shadow: Color,
) {
    if shadow.a <= 0.0 {
        return;
    }
    let alpha_scale = shadow.a / 0.35;
    let offset_y = FIGMA_SHADOW_OFFSET_Y * scale;
    let blur = FIGMA_SHADOW_BLUR * scale;
    for (t, alpha) in [(0.0, 0.2), (0.5, 0.1), (1.0, 0.05)] {
        let pad = blur * t;
        frame.fill(
            &Path::rounded_rectangle(
                Point::new(rect.x - pad, rect.y + offset_y - pad),
                Size::new(rect.width + pad * 2.0, rect.height + pad * 2.0),
                Radius::new(radius + pad),
            ),
            Color {
                a: (alpha * alpha_scale).clamp(0.0, 1.0),
                ..shadow
            },
        );
    }
}

fn paint_rect_lip(
    frame: &mut canvas::Frame,
    rect: Rectangle,
    radius: f32,
    scale: f32,
    lip: Color,
) {
    let origin = Point::new(rect.x, rect.y + FIGMA_LIP_OFFSET_Y * scale);
    frame.fill(
        &Path::rounded_rectangle(origin, rect.size(), Radius::new(radius)),
        lip,
    );
}

fn paint_rect_bottom_light(
    frame: &mut canvas::Frame,
    rect: Rectangle,
    radius: f32,
    scale: f32,
    light: Color,
) {
    let origin = Point::new(rect.x, rect.y + FIGMA_HOLE_LIGHT_OFFSET_Y * scale);
    frame.fill(
        &Path::rounded_rectangle(origin, rect.size(), Radius::new(radius)),
        light,
    );
}

fn paint_shadow(
    frame: &mut canvas::Frame,
    center: Point,
    hole_r: f32,
    scale: f32,
    shadow: Color,
) {
    if shadow.a <= 0.0 {
        return;
    }
    let alpha_scale = shadow.a / 0.35;
    // Offset `(0, 3)`, blur `6`. A circle cannot use the quad blur, so the
    // same offset and extent are stacked discs. The fill covers the middle.
    let offset_y = FIGMA_SHADOW_OFFSET_Y * scale;
    let blur = FIGMA_SHADOW_BLUR * scale;
    let origin = Point::new(center.x, center.y + offset_y);
    for (t, alpha) in [(0.0, 0.2), (0.5, 0.1), (1.0, 0.05)] {
        frame.fill(
            &Path::circle(origin, hole_r + blur * t),
            Color {
                a: (alpha * alpha_scale).clamp(0.0, 1.0),
                ..shadow
            },
        );
    }
}

fn paint_lip(frame: &mut canvas::Frame, center: Point, hole_r: f32, scale: f32, lip: Color) {
    let origin = Point::new(center.x, center.y + FIGMA_LIP_OFFSET_Y * scale);
    frame.fill(&Path::circle(origin, hole_r), lip);
}

fn paint_bottom_light(
    frame: &mut canvas::Frame,
    center: Point,
    hole_r: f32,
    scale: f32,
    light_color: Color,
) {
    let origin = Point::new(center.x, center.y + FIGMA_HOLE_LIGHT_OFFSET_Y * scale);
    frame.fill(&Path::circle(origin, hole_r), light_color);
}

#[cfg(test)]
mod tests {
    use crate::kit::tokens::{
        FIGMA_HOLE_LIGHT_OFFSET_Y, FIGMA_LIP_OFFSET_Y, FIGMA_SHADOW_BLUR, FIGMA_SHADOW_OFFSET_Y,
    };

    #[test]
    fn the_figma_hole_shadow_overhangs_the_disc() {
        let top = (FIGMA_SHADOW_BLUR - FIGMA_SHADOW_OFFSET_Y).max(-FIGMA_LIP_OFFSET_Y);
        let side = FIGMA_SHADOW_BLUR;
        let bottom = FIGMA_SHADOW_OFFSET_Y + FIGMA_SHADOW_BLUR;
        assert!((top - 3.0).abs() < 1.0e-3);
        assert!((side - 6.0).abs() < 1.0e-3);
        assert!((bottom - 9.0).abs() < 1.0e-3);
        // Bottom rim catch-light sits outside the hole, well inside the shadow overhang.
        assert!(FIGMA_HOLE_LIGHT_OFFSET_Y > 0.0);
        assert!(FIGMA_HOLE_LIGHT_OFFSET_Y < bottom);
    }
}
