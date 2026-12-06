//! Vector icons parsed once from embedded SVGs and painted as `canvas::Path`
//! geometry.
//!
//! No `resvg` or `tiny-skia` dependency is needed: each SVG `<path d="...">` is
//! decoded into normalized `[-0.5, 0.5]` commands on first use (`OnceLock`) and
//! scaled to any point size when a canvas frame or cache rebuilds.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use nice_plug_iced::iced::widget::canvas::{self, Path};
use nice_plug_iced::iced::{Color as IcedColor, Point};

/// Decoded path command in normalized `[-0.5, 0.5]` icon space.
#[derive(Clone, Copy, Debug)]
enum Cmd {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

/// Static SVG asset parsed lazily once via `OnceLock`.
#[derive(Debug)]
pub struct SvgAsset {
    svg: &'static str,
    cache: OnceLock<Vec<Cmd>>,
}

impl SvgAsset {
    pub const fn new(svg: &'static str) -> Self {
        Self {
            svg,
            cache: OnceLock::new(),
        }
    }

    fn commands(&self) -> &[Cmd] {
        self.cache.get_or_init(|| parse_svg(self.svg))
    }
}

/// Cheap handle to a statically defined [`SvgAsset`].
///
/// Equality and hashing use pointer identity so icon stamps can be hashed in
/// O(1) without touching the SVG text.
#[derive(Clone, Copy, Debug)]
pub struct SvgIcon(pub &'static SvgAsset);

impl PartialEq for SvgIcon {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for SvgIcon {}

impl Hash for SvgIcon {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

impl SvgIcon {
    #[inline]
    pub const fn new(asset: &'static SvgAsset) -> Self {
        Self(asset)
    }

    /// Stable pointer identity for fast scene cache hashing.
    #[inline]
    pub fn id(self) -> usize {
        std::ptr::from_ref(self.0) as usize
    }

    /// Builds a `canvas::Path` centered on `center` with box `size`.
    pub fn path(self, center: Point, size: f32) -> Path {
        let cmds = self.0.commands();
        Path::new(|builder| {
            for &cmd in cmds {
                match cmd {
                    Cmd::MoveTo(x, y) => {
                        builder.move_to(Point::new(center.x + x * size, center.y + y * size));
                    }
                    Cmd::LineTo(x, y) => {
                        builder.line_to(Point::new(center.x + x * size, center.y + y * size));
                    }
                    Cmd::QuadTo(cx, cy, x, y) => {
                        builder.quadratic_curve_to(
                            Point::new(center.x + cx * size, center.y + cy * size),
                            Point::new(center.x + x * size, center.y + y * size),
                        );
                    }
                    Cmd::CubicTo(c1x, c1y, c2x, c2y, x, y) => {
                        builder.bezier_curve_to(
                            Point::new(center.x + c1x * size, center.y + c1y * size),
                            Point::new(center.x + c2x * size, center.y + c2y * size),
                            Point::new(center.x + x * size, center.y + y * size),
                        );
                    }
                    Cmd::Close => builder.close(),
                }
            }
        })
    }

    /// Paints this icon filled with `color` into `frame`.
    pub fn paint(self, frame: &mut canvas::Frame, center: Point, size: f32, color: IcedColor) {
        let path = self.path(center, size);
        frame.fill(&path, color);
    }
}

fn parse_svg(svg: &str) -> Vec<Cmd> {
    let (vw, vh) = parse_viewbox(svg).unwrap_or((256.0, 256.0));
    let scale = 1.0 / vw.max(vh).max(1.0);
    let half_w = vw * 0.5;
    let half_h = vh * 0.5;

    let mut out = Vec::new();
    let mut rest = svg;
    while let Some(pos) = rest.find(" d=\"") {
        let after = &rest[pos + 4..];
        let Some(end) = after.find('"') else {
            break;
        };
        parse_path_data(&after[..end], half_w, half_h, scale, &mut out);
        rest = &after[end + 1..];
    }
    out
}

fn parse_viewbox(svg: &str) -> Option<(f32, f32)> {
    let pos = svg.find("viewBox=\"")?;
    let after = &svg[pos + 9..];
    let end = after.find('"')?;
    let mut nums = after[..end]
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok());
    let _x = nums.next()?;
    let _y = nums.next()?;
    let w = nums.next()?;
    let h = nums.next()?;
    Some((w, h))
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_sep(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' | b',' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_sep();
        self.bytes.get(self.pos).copied()
    }

    fn next_command(&mut self) -> Option<u8> {
        let b = self.peek()?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn has_number(&mut self) -> bool {
        matches!(self.peek(), Some(b'0'..=b'9' | b'-' | b'+' | b'.'))
    }

    fn next_number(&mut self) -> Option<f32> {
        self.skip_sep();
        let start = self.pos;
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut digits = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
            digits = true;
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                digits = true;
            }
        }
        if !digits {
            self.pos = start;
            return None;
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_start = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                exp_digits = true;
            }
            if !exp_digits {
                self.pos = exp_start;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .parse::<f32>()
            .ok()
    }

    /// SVG arc flags are single `0` or `1` characters that may be packed
    /// without separators (e.g. `01` for `large_arc = 0, sweep = 1`).
    fn next_flag(&mut self) -> Option<bool> {
        self.skip_sep();
        let b = *self.bytes.get(self.pos)?;
        match b {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }
}

fn parse_path_data(d: &str, half_w: f32, half_h: f32, scale: f32, out: &mut Vec<Cmd>) {
    let norm = |x: f32, y: f32| ((x - half_w) * scale, (y - half_h) * scale);

    let mut cur = Cursor::new(d);
    let mut x = 0.0_f32;
    let mut y = 0.0_f32;
    let mut start_x = 0.0_f32;
    let mut start_y = 0.0_f32;
    let mut last_cubic_ctrl: Option<(f32, f32)> = None;
    let mut last_quad_ctrl: Option<(f32, f32)> = None;
    let mut cmd = 0u8;

    loop {
        if let Some(next) = cur.next_command() {
            cmd = next;
        } else if !cur.has_number() || cmd == 0 {
            break;
        }

        match cmd {
            b'M' | b'm' => {
                let rel = cmd == b'm';
                let (Some(nx), Some(ny)) = (cur.next_number(), cur.next_number()) else {
                    break;
                };
                x = if rel { x + nx } else { nx };
                y = if rel { y + ny } else { ny };
                start_x = x;
                start_y = y;
                let (ux, uy) = norm(x, y);
                out.push(Cmd::MoveTo(ux, uy));
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                // Subsequent coordinate pairs after M/m are implicit L/l.
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' | b'l' => {
                let rel = cmd == b'l';
                let (Some(nx), Some(ny)) = (cur.next_number(), cur.next_number()) else {
                    break;
                };
                x = if rel { x + nx } else { nx };
                y = if rel { y + ny } else { ny };
                let (ux, uy) = norm(x, y);
                out.push(Cmd::LineTo(ux, uy));
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'H' | b'h' => {
                let rel = cmd == b'h';
                let Some(nx) = cur.next_number() else { break };
                x = if rel { x + nx } else { nx };
                let (ux, uy) = norm(x, y);
                out.push(Cmd::LineTo(ux, uy));
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'V' | b'v' => {
                let rel = cmd == b'v';
                let Some(ny) = cur.next_number() else { break };
                y = if rel { y + ny } else { ny };
                let (ux, uy) = norm(x, y);
                out.push(Cmd::LineTo(ux, uy));
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'C' | b'c' => {
                let rel = cmd == b'c';
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(nx), Some(ny)) = (
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                ) else {
                    break;
                };
                let (c1x, c1y) = if rel { (x + x1, y + y1) } else { (x1, y1) };
                let (c2x, c2y) = if rel { (x + x2, y + y2) } else { (x2, y2) };
                let (ex, ey) = if rel { (x + nx, y + ny) } else { (nx, ny) };
                let (u1x, u1y) = norm(c1x, c1y);
                let (u2x, u2y) = norm(c2x, c2y);
                let (uex, uey) = norm(ex, ey);
                out.push(Cmd::CubicTo(u1x, u1y, u2x, u2y, uex, uey));
                last_cubic_ctrl = Some((c2x, c2y));
                last_quad_ctrl = None;
                x = ex;
                y = ey;
            }
            b'S' | b's' => {
                let rel = cmd == b's';
                let (Some(x2), Some(y2), Some(nx), Some(ny)) = (
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                ) else {
                    break;
                };
                let (c1x, c1y) = match last_cubic_ctrl {
                    Some((px, py)) => (2.0 * x - px, 2.0 * y - py),
                    None => (x, y),
                };
                let (c2x, c2y) = if rel { (x + x2, y + y2) } else { (x2, y2) };
                let (ex, ey) = if rel { (x + nx, y + ny) } else { (nx, ny) };
                let (u1x, u1y) = norm(c1x, c1y);
                let (u2x, u2y) = norm(c2x, c2y);
                let (uex, uey) = norm(ex, ey);
                out.push(Cmd::CubicTo(u1x, u1y, u2x, u2y, uex, uey));
                last_cubic_ctrl = Some((c2x, c2y));
                last_quad_ctrl = None;
                x = ex;
                y = ey;
            }
            b'Q' | b'q' => {
                let rel = cmd == b'q';
                let (Some(x1), Some(y1), Some(nx), Some(ny)) = (
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                ) else {
                    break;
                };
                let (cx, cy) = if rel { (x + x1, y + y1) } else { (x1, y1) };
                let (ex, ey) = if rel { (x + nx, y + ny) } else { (nx, ny) };
                let (ucx, ucy) = norm(cx, cy);
                let (uex, uey) = norm(ex, ey);
                out.push(Cmd::QuadTo(ucx, ucy, uex, uey));
                last_quad_ctrl = Some((cx, cy));
                last_cubic_ctrl = None;
                x = ex;
                y = ey;
            }
            b'T' | b't' => {
                let rel = cmd == b't';
                let (Some(nx), Some(ny)) = (cur.next_number(), cur.next_number()) else {
                    break;
                };
                let (cx, cy) = match last_quad_ctrl {
                    Some((px, py)) => (2.0 * x - px, 2.0 * y - py),
                    None => (x, y),
                };
                let (ex, ey) = if rel { (x + nx, y + ny) } else { (nx, ny) };
                let (ucx, ucy) = norm(cx, cy);
                let (uex, uey) = norm(ex, ey);
                out.push(Cmd::QuadTo(ucx, ucy, uex, uey));
                last_quad_ctrl = Some((cx, cy));
                last_cubic_ctrl = None;
                x = ex;
                y = ey;
            }
            b'A' | b'a' => {
                let rel = cmd == b'a';
                let (
                    Some(rx),
                    Some(ry),
                    Some(x_rot),
                    Some(large_arc),
                    Some(sweep),
                    Some(nx),
                    Some(ny),
                ) = (
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_number(),
                    cur.next_flag(),
                    cur.next_flag(),
                    cur.next_number(),
                    cur.next_number(),
                )
                else {
                    break;
                };
                let (ex, ey) = if rel { (x + nx, y + ny) } else { (nx, ny) };
                arc_to_cubics(
                    (x, y),
                    (ex, ey),
                    rx,
                    ry,
                    x_rot,
                    large_arc,
                    sweep,
                    &norm,
                    out,
                );
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                x = ex;
                y = ey;
            }
            b'Z' | b'z' => {
                out.push(Cmd::Close);
                x = start_x;
                y = start_y;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                cmd = 0;
            }
            _ => break,
        }
    }
}

/// Converts an SVG elliptical arc (W3C SVG 1.1 F.6.5/F.6.6) into cubic Bézier
/// segments so `canvas::Path` can render it without a separate arc primitive.
#[allow(clippy::too_many_arguments)]
fn arc_to_cubics(
    from: (f32, f32),
    to: (f32, f32),
    rx: f32,
    ry: f32,
    x_rot_deg: f32,
    large_arc: bool,
    sweep: bool,
    norm: &impl Fn(f32, f32) -> (f32, f32),
    out: &mut Vec<Cmd>,
) {
    let (x1, y1) = from;
    let (x2, y2) = to;
    if (x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6 {
        return;
    }
    let mut rx = rx.abs();
    let mut ry = ry.abs();
    if rx < 1e-6 || ry < 1e-6 {
        let (ux, uy) = norm(x2, y2);
        out.push(Cmd::LineTo(ux, uy));
        return;
    }

    let phi = x_rot_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();

    let dx = (x1 - x2) * 0.5;
    let dy = (y1 - y2) * 0.5;
    let x1p = cos_phi * dx + sin_phi * dy;
    let y1p = -sin_phi * dx + cos_phi * dy;

    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;

    let lambda = x1p2 / rx2 + y1p2 / ry2;
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;

    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-12);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * (num / den).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);

    let cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5;

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut dtheta = angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    let segments = (dtheta.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = dtheta / segments as f32;
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let map = |px: f32, py: f32| {
        let ex = cos_phi * (rx * px) - sin_phi * (ry * py) + cx;
        let ey = sin_phi * (rx * px) + cos_phi * (ry * py) + cy;
        norm(ex, ey)
    };

    for i in 0..segments {
        let t1 = theta1 + i as f32 * delta;
        let t2 = t1 + delta;
        let (s1, c1) = t1.sin_cos();
        let (s2, c2) = t2.sin_cos();

        let (u1x, u1y) = map(c1 - alpha * s1, s1 + alpha * c1);
        let (u2x, u2y) = map(c2 + alpha * s2, s2 - alpha * c2);
        let (uex, uey) = map(c2, s2);
        out.push(Cmd::CubicTo(u1x, u1y, u2x, u2y, uex, uey));
    }
}

fn angle(ux: f32, uy: f32, vx: f32, vy: f32) -> f32 {
    let dot = ux * vx + uy * vy;
    let cross = ux * vy - uy * vx;
    cross.atan2(dot)
}

#[cfg(test)]
mod tests {
    use super::{Cmd, SvgAsset, SvgIcon};

    static BOX_SVG: SvgAsset = SvgAsset::new(
        r#"<svg viewBox="0 0 256 256"><path d="M32 32H224V224H32Z"/></svg>"#,
    );

    static ARC_SVG: SvgAsset = SvgAsset::new(
        r#"<svg viewBox="0 0 256 256"><path d="M128,24A104,104,0,1,0,232,128,104.11,104.11,0,0,0,128,24Z"/></svg>"#,
    );

    static CURVES_SVG: SvgAsset = SvgAsset::new(
        r#"<svg viewBox="0 0 100 100"><path d="M10 10 C 20 20, 40 20, 50 10 S 80 20, 90 10 Q 70 50, 50 50 T 10 90 z"/></svg>"#,
    );

    #[test]
    fn parses_paths_within_normalized_unit_bounds() {
        for asset in [&BOX_SVG, &ARC_SVG, &CURVES_SVG] {
            let cmds = asset.commands();
            assert!(!cmds.is_empty(), "SVG produced no commands");
            for &cmd in cmds {
                let points: &[(f32, f32)] = match cmd {
                    Cmd::MoveTo(x, y) | Cmd::LineTo(x, y) => &[(x, y)],
                    Cmd::QuadTo(cx, cy, x, y) => &[(cx, cy), (x, y)],
                    Cmd::CubicTo(c1x, c1y, c2x, c2y, x, y) => &[(c1x, c1y), (c2x, c2y), (x, y)],
                    Cmd::Close => &[],
                };
                for &(x, y) in points {
                    assert!(
                        x.is_finite()
                            && y.is_finite()
                            && (-0.6..=0.6).contains(&x)
                            && (-0.6..=0.6).contains(&y),
                        "out-of-bounds point ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn icon_equality_uses_pointer_identity() {
        let a1 = SvgIcon::new(&BOX_SVG);
        let a2 = SvgIcon::new(&BOX_SVG);
        let b = SvgIcon::new(&ARC_SVG);
        assert_eq!(a1, a2);
        assert_ne!(a1, b);
    }
}
