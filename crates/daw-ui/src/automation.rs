//! Automation lane painting (point polyline, curved segments, stepped
//! discrete values, bipolar center guide) shared by every timeline that shows
//! automation lanes.

use daw_core::{AutomationLane, AutomationPoint, AutomationValueKind};
use gpui_kit::{Bounds, Hsla, PathBuilder, Pixels, Window, fill, point, px, size};

/// Vertical inset (px) keeping the automation line and points off the lane edges.
pub const AUTOMATION_LANE_PAD: f32 = 5.0;
/// Hit radius (px) for grabbing an automation point.
pub const AUTOMATION_POINT_HIT_RADIUS: f32 = 6.0;
const POINT_SIZE: f32 = 7.0;
/// Horizontal sampling step (px) for curved segments.
const CURVE_SAMPLE_PX: f32 = 3.0;

/// Colors used by [`paint_automation_lane`].
#[derive(Debug, Clone, Copy)]
pub struct AutomationLaneStyle {
    /// Active automation line + points.
    pub line: Hsla,
    /// Point centers (gives the hollow Ableton-style look).
    pub point_center: Hsla,
    /// Flat line shown while the lane has no points yet.
    pub inactive_line: Hsla,
    /// Bipolar center reference line.
    pub guide: Hsla,
}

/// Map a normalized value to a lane Y coordinate (window space).
#[inline]
pub fn automation_value_to_y(value: f32, top: f32, height: f32) -> f32 {
    let usable = (height - 2.0 * AUTOMATION_LANE_PAD).max(1.0);
    top + AUTOMATION_LANE_PAD + (1.0 - value.clamp(0.0, 1.0)) * usable
}

/// Map a lane Y coordinate (window space) back to a normalized value.
#[inline]
pub fn automation_y_to_value(y: f32, top: f32, height: f32) -> f32 {
    let usable = (height - 2.0 * AUTOMATION_LANE_PAD).max(1.0);
    (1.0 - (y - top - AUTOMATION_LANE_PAD) / usable).clamp(0.0, 1.0)
}

/// Index of the automation point within [`AUTOMATION_POINT_HIT_RADIUS`] of window position
/// `(x, y)`, preferring the closest one.
#[allow(clippy::too_many_arguments)]
pub fn hit_test_automation_point(
    lane: &AutomationLane,
    x: f32,
    y: f32,
    origin_x: f32,
    top: f32,
    height: f32,
    px_per_beat: f32,
    scroll_x: f32,
) -> Option<usize> {
    if px_per_beat <= 0.0 || lane.points.is_empty() {
        return None;
    }
    let r2 = AUTOMATION_POINT_HIT_RADIUS * AUTOMATION_POINT_HIT_RADIUS;
    let min_beat = (((x - AUTOMATION_POINT_HIT_RADIUS - origin_x) + scroll_x) / px_per_beat)
        .max(0.0) as f64;
    let max_x = x + AUTOMATION_POINT_HIT_RADIUS;
    let start = lane.points.partition_point(|p| p.beat < min_beat);
    let mut best: Option<(usize, f32)> = None;
    for (offset, p) in lane.points[start..].iter().enumerate() {
        let px_x = origin_x + (p.beat as f32) * px_per_beat - scroll_x;
        if px_x > max_x {
            break;
        }
        let px_y = automation_value_to_y(p.value, top, height);
        let d2 = (px_x - x).powi(2) + (px_y - y).powi(2);
        if d2 <= r2 && best.is_none_or(|(_, bd)| d2 < bd) {
            best = Some((start + offset, d2));
        }
    }
    best.map(|(i, _)| i)
}

/// Paint `lane` into `bounds` for the visible timeline window.
///
/// `fallback_value` is the (normalized) parameter value drawn as a flat inactive line
/// while the lane has no points. Only the visible portion is walked, so cost is
/// proportional to on-screen points.
pub fn paint_automation_lane(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    lane: &AutomationLane,
    fallback_value: f32,
    px_per_beat: f32,
    scroll_x: f32,
    style: &AutomationLaneStyle,
) {
    let left = f32::from(bounds.origin.x);
    let top = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 1.0 || h <= 2.0 * AUTOMATION_LANE_PAD || px_per_beat <= 0.0 {
        return;
    }
    let right = left + w;
    let y_of = |v: f32| automation_value_to_y(v, top, h);
    let x_of = |beat: f64| left + (beat as f32) * px_per_beat - scroll_x;
    let beat_of = |x: f32| (((x - left) + scroll_x) / px_per_beat).max(0.0) as f64;

    if lane.kind == AutomationValueKind::Bipolar {
        window.paint_quad(fill(
            Bounds::new(point(px(left), px(y_of(0.5))), size(px(w), px(1.0))),
            style.guide,
        ));
    }

    let points = &lane.points;
    if points.is_empty() {
        let y = y_of(fallback_value);
        window.paint_quad(fill(
            Bounds::new(point(px(left), px(y - 0.75)), size(px(w), px(1.5))),
            style.inactive_line,
        ));
        return;
    }

    let b_left = beat_of(left);
    let b_right = beat_of(right);
    let discrete = lane.kind.is_discrete();

    let mut builder = PathBuilder::stroke(px(1.5));
    let mut cur_x = left;
    let mut cur_v = lane.value_at(b_left).unwrap_or(points[0].value);
    builder.move_to(point(px(cur_x), px(y_of(cur_v))));

    // Draw from (cur_x, cur_v) to `to_x` following segment `seg` (None = flat hold).
    let draw_to = |builder: &mut PathBuilder,
                       cur_x: &mut f32,
                       cur_v: &mut f32,
                       to_x: f32,
                       seg: Option<(AutomationPoint, AutomationPoint)>| {
        match seg {
            Some((p0, p1)) if !discrete && p0.curve.abs() > 1e-3 => {
                let dx = to_x - *cur_x;
                let steps = ((dx / CURVE_SAMPLE_PX).ceil() as usize).clamp(1, 2048);
                let inv_steps = 1.0 / (steps as f32);
                let mut last_v = *cur_v;
                for s in 1..=steps {
                    let x = *cur_x + dx * (s as f32 * inv_steps);
                    let v = lane.segment_value(p0, p1, beat_of(x).clamp(p0.beat, p1.beat));
                    builder.line_to(point(px(x), px(y_of(v))));
                    last_v = v;
                }
                *cur_v = last_v;
            }
            Some((p0, p1)) if !discrete => {
                let v = lane.segment_value(p0, p1, beat_of(to_x).clamp(p0.beat, p1.beat));
                builder.line_to(point(px(to_x), px(y_of(v))));
                *cur_v = v;
            }
            _ => {
                builder.line_to(point(px(to_x), px(y_of(*cur_v))));
            }
        }
        *cur_x = to_x;
    };

    let start = points.partition_point(|p| p.beat <= b_left);
    let mut idx = start;
    while idx < points.len() && points[idx].beat <= b_right {
        let p = points[idx];
        let px_x = x_of(p.beat).clamp(left, right);
        let seg = (idx > 0).then(|| (points[idx - 1], p));
        draw_to(&mut builder, &mut cur_x, &mut cur_v, px_x, seg);
        // Vertical jump to the breakpoint value (steps, or coincident breakpoints).
        builder.line_to(point(px(px_x), px(y_of(p.value))));
        cur_v = p.value;
        idx += 1;
    }
    let tail_seg = (idx > 0 && idx < points.len()).then(|| (points[idx - 1], points[idx]));
    draw_to(&mut builder, &mut cur_x, &mut cur_v, right, tail_seg);

    if let Ok(path) = builder.build() {
        window.paint_path(path, style.line);
    }

    let half = POINT_SIZE * 0.5;
    for p in &points[start..idx] {
        let x = x_of(p.beat).clamp(left, right);
        let y = y_of(p.value);
        window.paint_quad(
            fill(
                Bounds::new(point(px(x - half), px(y - half)), size(px(POINT_SIZE), px(POINT_SIZE))),
                style.line,
            )
            .corner_radii(px(half)),
        );
        window.paint_quad(
            fill(
                Bounds::new(point(px(x - 1.5), px(y - 1.5)), size(px(3.0), px(3.0))),
                style.point_center,
            )
            .corner_radii(px(1.5)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_y_mapping_round_trips_and_clamps() {
        for v in [0.0f32, 0.25, 0.5, 1.0] {
            let y = automation_value_to_y(v, 100.0, 60.0);
            assert!((automation_y_to_value(y, 100.0, 60.0) - v).abs() < 1e-5);
        }
        assert_eq!(automation_y_to_value(0.0, 100.0, 60.0), 1.0);
        assert_eq!(automation_y_to_value(500.0, 100.0, 60.0), 0.0);
    }

    #[test]
    fn hit_test_finds_nearest_point() {
        use daw_core::{AutomationTarget, MixerParam};
        let mut lane = AutomationLane::new(
            AutomationTarget::Mixer(MixerParam::Volume),
            "Volume",
            AutomationValueKind::Continuous,
            0.5,
        );
        lane.insert_point(1.0, 1.0);
        lane.insert_point(2.0, 0.0);
        let y_top = automation_value_to_y(1.0, 0.0, 60.0);
        // origin 10px, 20 px/beat, no scroll -> point 0 at x = 30.
        assert_eq!(
            hit_test_automation_point(&lane, 31.0, y_top + 1.0, 10.0, 0.0, 60.0, 20.0, 0.0),
            Some(0)
        );
        assert_eq!(
            hit_test_automation_point(&lane, 40.0, y_top, 10.0, 0.0, 60.0, 20.0, 0.0),
            None
        );
    }
}
