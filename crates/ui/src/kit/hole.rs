//! The recessed black well a knob or button sits in. Figma component `Hole`.
//!
//! [`paint`] draws a circular hole and [`paint_rounded_rect`] draws its
//! rounded-rectangle counterpart. Both share the same drop shadow, top lip,
//! black well, and bottom inner light so knobs and buttons belong to one
//! surface.

use nice_plug_iced::iced::border::Radius;
use nice_plug_iced::iced::widget::canvas::{self, Path};
use nice_plug_iced::iced::{Color, Point, Rectangle, Size};

use super::theme::{
    FIGMA_HOLE, FIGMA_HOLE_LIGHT_OFFSET_Y, FIGMA_HOLE_LIGHT_SPREAD, FIGMA_LIP_OFFSET_Y,
    FIGMA_SHADOW_BLUR, FIGMA_SHADOW_OFFSET_Y, Theme,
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
    /// Extracts the default recessed-well colors from a [`Theme`].
    pub const fn from_theme(theme: &Theme) -> Self {
        Self {
            hole: theme.palette.knob_hole,
            hole_light: theme.palette.knob_hole_light,
            hole_lip: theme.palette.knob_hole_lip,
            shadow: theme.palette.knob_shadow,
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
    frame.fill(&Path::circle(center, hole_r), colors.hole);
    paint_inner_light(frame, center, hole_r, scale, colors.hole_light);
}

/// Draws a rounded-rectangle recessed well with the same shadow, lip, well,
/// and bottom inner light as [`paint`]. `scale` is `reference_extent / FIGMA_HOLE`.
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
    let band = rect_light_band(rect.height, radius, scale);
    if band > 0.0 {
        // Fill the well in the inner-light color, then cover everything above
        // the bottom band in black. Shrinking the bottom corner radii by `band`
        // keeps the cover tangent to the vertical sides and leaves a clean
        // bottom highlight that tapers around the lower corners.
        frame.fill(
            &Path::rounded_rectangle(rect.position(), rect.size(), Radius::new(radius)),
            colors.hole_light,
        );
        let cover_radius = Radius {
            top_left: radius,
            top_right: radius,
            bottom_right: (radius - band).max(0.0),
            bottom_left: (radius - band).max(0.0),
        };
        frame.fill(
            &Path::rounded_rectangle(
                rect.position(),
                Size::new(rect.width, (rect.height - band).max(0.0)),
                cover_radius,
            ),
            colors.hole,
        );
    } else {
        frame.fill(
            &Path::rounded_rectangle(rect.position(), rect.size(), Radius::new(radius)),
            colors.hole,
        );
    }
}

fn rect_light_band(height: f32, radius: f32, scale: f32) -> f32 {
    let raw = (-FIGMA_HOLE_LIGHT_OFFSET_Y - FIGMA_HOLE_LIGHT_SPREAD) * scale;
    raw.max(0.0).min(radius).min(height * 0.5)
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

fn paint_inner_light(
    frame: &mut canvas::Frame,
    center: Point,
    hole_r: f32,
    scale: f32,
    light_color: Color,
) {
    let Some(light) = hole_light(hole_r, scale) else {
        return;
    };
    let knockout = Point::new(center.x, center.y + light.offset_y);
    let path = Path::new(|path| {
        push_arc(path, center, hole_r, light.start, light.sweep, 64, true);
        push_arc(
            path,
            knockout,
            light.knockout_r,
            light.knockout_start,
            light.knockout_sweep,
            64,
            false,
        );
        path.close();
    });
    frame.fill(&path, light_color);
}

/// The part of the hole the inner shadow leaves painted.
///
/// Offset `(0, -4)`, spread `-1`, blur `0`. That is the hole minus a circle
/// shifted up and shrunk by the spread. Angles are clockwise from the
/// positive x axis, in y-down space.
struct HoleLight {
    start: f32,
    sweep: f32,
    knockout_start: f32,
    knockout_sweep: f32,
    offset_y: f32,
    knockout_r: f32,
}

fn hole_light(hole_r: f32, scale: f32) -> Option<HoleLight> {
    let offset_y = FIGMA_HOLE_LIGHT_OFFSET_Y * scale;
    let knockout_r = hole_r + FIGMA_HOLE_LIGHT_SPREAD * scale;
    let distance = offset_y.abs();
    if hole_r <= 0.0 || knockout_r <= 0.0 || distance <= 0.0 {
        return None;
    }
    if distance >= hole_r + knockout_r || distance <= (hole_r - knockout_r).abs() {
        return None;
    }
    let cos_phi = ((distance * distance + hole_r * hole_r - knockout_r * knockout_r)
        / (2.0 * distance * hole_r))
        .clamp(-1.0, 1.0);
    let phi = cos_phi.acos();
    let toward_knockout = if offset_y >= 0.0 {
        std::f32::consts::FRAC_PI_2
    } else {
        -std::f32::consts::FRAC_PI_2
    };
    let start = toward_knockout + phi;
    let mut end = toward_knockout - phi;
    if end <= start {
        end += std::f32::consts::TAU;
    }
    let sweep = end - start;
    let hole = Point::new(0.0, 0.0);
    let knockout = Point::new(0.0, offset_y);
    let far = polar(hole, hole_r, start + sweep);
    let near = polar(hole, hole_r, start);
    let knockout_far = (far.y - knockout.y).atan2(far.x - knockout.x);
    let knockout_near = (near.y - knockout.y).atan2(near.x - knockout.x);
    let mut clockwise = knockout_near - knockout_far;
    if clockwise <= 0.0 {
        clockwise += std::f32::consts::TAU;
    }
    let counter = clockwise - std::f32::consts::TAU;
    let clockwise_mid = polar(knockout, knockout_r, knockout_far + clockwise * 0.5);
    let knockout_sweep = if clockwise_mid.x * clockwise_mid.x + clockwise_mid.y * clockwise_mid.y
        <= hole_r * hole_r
    {
        clockwise
    } else {
        counter
    };
    Some(HoleLight {
        start,
        sweep,
        knockout_start: knockout_far,
        knockout_sweep,
        offset_y,
        knockout_r,
    })
}

/// `point` is relative to the hole center.
#[cfg(test)]
fn in_hole_light(point: Point, hole_r: f32, scale: f32) -> bool {
    let offset_y = FIGMA_HOLE_LIGHT_OFFSET_Y * scale;
    let knockout_r = hole_r + FIGMA_HOLE_LIGHT_SPREAD * scale;
    if point.x * point.x + point.y * point.y > hole_r * hole_r {
        return false;
    }
    let ky = point.y - offset_y;
    point.x * point.x + ky * ky > knockout_r * knockout_r
}

fn push_arc(
    path: &mut canvas::path::Builder,
    center: Point,
    radius: f32,
    start: f32,
    sweep: f32,
    steps: u16,
    first: bool,
) {
    let steps = steps.max(1);
    for index in 0..=steps {
        let t = start + sweep * (f32::from(index) / f32::from(steps));
        let point = polar(center, radius, t);
        if index == 0 && first {
            path.move_to(point);
        } else {
            path.line_to(point);
        }
    }
}

fn polar(center: Point, radius: f32, angle: f32) -> Point {
    Point::new(
        center.x + radius * angle.cos(),
        center.y + radius * angle.sin(),
    )
}

#[cfg(test)]
mod tests {
    use nice_plug_iced::iced::Point;

    use super::{hole_light, in_hole_light, rect_light_band};
    use crate::kit::theme::{
        FIGMA_HOLE, FIGMA_LIP_OFFSET_Y, FIGMA_SHADOW_BLUR, FIGMA_SHADOW_OFFSET_Y,
    };

    #[test]
    fn the_figma_hole_shadow_overhangs_the_disc() {
        let top = (FIGMA_SHADOW_BLUR - FIGMA_SHADOW_OFFSET_Y).max(-FIGMA_LIP_OFFSET_Y);
        let side = FIGMA_SHADOW_BLUR;
        let bottom = FIGMA_SHADOW_OFFSET_Y + FIGMA_SHADOW_BLUR;
        assert!((top - 3.0).abs() < 1.0e-3);
        assert!((side - 6.0).abs() < 1.0e-3);
        assert!((bottom - 9.0).abs() < 1.0e-3);
    }

    #[test]
    fn the_inner_light_is_a_band_along_the_bottom() {
        let hole_r = FIGMA_HOLE * 0.5;
        let light = hole_light(hole_r, 1.0).expect("the shifted circle cuts the hole");
        assert!(light.sweep > 0.0);
        assert!(light.sweep < std::f32::consts::TAU);
        assert!(in_hole_light(Point::new(0.0, hole_r - 1.0), hole_r, 1.0));
        assert!(!in_hole_light(Point::new(0.0, 1.0 - hole_r), hole_r, 1.0));
        assert!(!in_hole_light(Point::new(0.0, 0.0), hole_r, 1.0));
    }

    #[test]
    fn the_rect_inner_light_matches_the_hole_band_and_stays_inside_the_corner() {
        let radius = 9.0_f32;
        let height = 30.0_f32;
        let scale = height / FIGMA_HOLE;
        let band = rect_light_band(height, radius, scale);
        assert!(band > 0.0 && band < radius);
        // Bottom-right inner corner arc stays within the outer corner circle.
        let r_in = radius - band;
        for step in 0..=16 {
            let theta = std::f32::consts::FRAC_PI_2 * (step as f32 / 16.0);
            let dx = band + r_in * theta.cos();
            let dy = r_in * theta.sin();
            assert!(
                dx * dx + dy * dy <= radius * radius + 1.0e-4,
                "inner arc stepped outside at step {step}"
            );
        }
    }
}
