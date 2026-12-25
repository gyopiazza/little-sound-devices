//! What every timeline paints: lines, and the parts outside of a region.

use gpui_kit::{Background, Bounds, Pixels, Rgba, Window, fill, point, px, rgb, size};

use crate::theme::{theme, tint};

/// A rectangle at `x`, `y` in the window.
#[inline]
pub fn paint_rect(window: &mut Window, x: f32, y: f32, w: f32, h: f32, color: impl Into<Background>) {
    window.paint_quad(fill(Bounds::new(point(px(x), px(y)), size(px(w), px(h))), color));
}

/// The playhead at `x` from the left of `bounds`, if it is inside of them.
pub fn paint_playhead(window: &mut Window, bounds: Bounds<Pixels>, x: Option<f32>) {
    let t = theme();
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if let Some(x) = x.filter(|x| (0.0..=w).contains(x)) {
        paint_rect(window, left + x, top, t.stroke.thick, h, rgb(t.colors.accent));
    }
}

/// Lines at the start and end of a region, on the inside of it.
pub fn paint_region_edges(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    (start, end): (f32, f32),
    color: Rgba,
) {
    let line = theme().stroke.thick;
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if (0.0..=w).contains(&start) {
        paint_rect(window, left + start, top, line, h, color);
    }
    if (0.0..=w).contains(&end) {
        paint_rect(window, left + end - line, top, line, h, color);
    }
}

/// Darken what is before and after a region.
pub fn paint_outside_region(window: &mut Window, bounds: Bounds<Pixels>, (start, end): (f32, f32)) {
    let t = theme();
    let shade = tint(t.colors.shade, t.opacity.outside_shade);
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let start = start.clamp(0.0, w);
    let end = end.clamp(start, w);
    if start > 0.0 {
        paint_rect(window, left, top, start, h, shade);
    }
    if end < w {
        paint_rect(window, left + end, top, w - end, h, shade);
    }
}
