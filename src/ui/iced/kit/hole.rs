//! The black disc a knob sits in. Figma component `Hole`.
//!
//! [`paint`] is the reusable piece. A knob calls it into its own canvas, so
//! the disc, the face, and the dashes share one pass and one hit target.
//! The disc does not know about parameters, faces, or tick rings.

use nice_plug_iced::iced::widget::canvas::{self, Path};
use nice_plug_iced::iced::{Color, Point};

use super::tokens::{
    FIGMA_HOLE, FIGMA_HOLE_LIGHT_OFFSET_Y, FIGMA_HOLE_LIGHT_SPREAD, FIGMA_LIP_OFFSET_Y,
    FIGMA_SHADOW_BLUR, FIGMA_SHADOW_OFFSET_Y, PALETTE,
};

/// Draws the disc centered on `center`. The caller owns the bounds, so a
/// knob can seat the hole and still leave room for its own ring.
pub(super) fn paint(frame: &mut canvas::Frame, center: Point, diameter: f32) {
    if diameter <= 0.0 {
        return;
    }
    let hole_r = diameter * 0.5;
    let scale = diameter / FIGMA_HOLE;
    paint_shadow(frame, center, hole_r, scale);
    paint_lip(frame, center, hole_r, scale);
    frame.fill(&Path::circle(center, hole_r), PALETTE.knob_hole);
    paint_inner_light(frame, center, hole_r, scale);
}

fn paint_shadow(frame: &mut canvas::Frame, center: Point, hole_r: f32, scale: f32) {
    // Offset `(0, 3)`, blur `6`. A circle cannot use the quad blur, so the
    // same offset and extent are stacked discs. The fill covers the middle.
    let offset_y = FIGMA_SHADOW_OFFSET_Y * scale;
    let blur = FIGMA_SHADOW_BLUR * scale;
    let origin = Point::new(center.x, center.y + offset_y);
    for (t, alpha) in [(0.0, 0.2), (0.5, 0.1), (1.0, 0.05)] {
        frame.fill(
            &Path::circle(origin, hole_r + blur * t),
            Color {
                a: alpha,
                ..PALETTE.knob_shadow
            },
        );
    }
}

fn paint_lip(frame: &mut canvas::Frame, center: Point, hole_r: f32, scale: f32) {
    let origin = Point::new(center.x, center.y + FIGMA_LIP_OFFSET_Y * scale);
    frame.fill(&Path::circle(origin, hole_r), PALETTE.knob_hole_lip);
}

fn paint_inner_light(frame: &mut canvas::Frame, center: Point, hole_r: f32, scale: f32) {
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
    frame.fill(&path, PALETTE.knob_hole_light);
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

    use super::{hole_light, in_hole_light};
    use crate::ui::iced::kit::tokens::{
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
}
