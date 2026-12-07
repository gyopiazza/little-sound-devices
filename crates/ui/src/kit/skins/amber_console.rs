//! Amber Console skin: warm analog console panels with stepped dot-ring dials.

use nice_plug_iced::iced::widget::canvas::{self, Path, Stroke};
use nice_plug_iced::iced::{Point, Size};

use crate::kit::knob::{SWEEP, SWEEP_START};
use crate::kit::tokens::amber_console;
use crate::kit::{KnobPaintState, Skin, Tokens, button, knob, panel};

use super::SkinPreset;

pub fn warm_console_panel_style(tokens: &Tokens) -> panel::Style {
    panel::Style {
        stroke_width: 1.0,
        stroke_fade: 0.45,
        ..panel::default_style(tokens)
    }
}

/// Tier 3 console painter: stepped dot ring + recessed collar + luminous
/// indicator pip on the dial face.
pub fn ring_dot_knob_painter(
    frame: &mut canvas::Frame,
    _bounds: Size,
    state: KnobPaintState,
    _tokens: &Tokens,
    style: knob::Style,
) {
    let metrics = state.metrics;
    let center = frame.center();
    let val = state.value.clamp(0.0, 1.0);

    // Subtle outer collar.
    frame.fill(&Path::circle(center, metrics.hole * 0.5), style.hole);
    frame.fill(&Path::circle(center, metrics.face * 0.5), style.face);
    let ring_w = metrics.face_stroke.max(1.0);
    frame.stroke(
        &Path::circle(center, metrics.face * 0.5 - ring_w * 0.5),
        Stroke::default().with_color(style.edge).with_width(ring_w),
    );

    // Dot ring around the collar.
    let dots = metrics.tick_count.max(2);
    let dot_r = (metrics.tick_width * 0.85).max(1.1);
    let ring_r = metrics.hole * 0.5 + metrics.tick_gap + metrics.tick_length * 0.5;
    let lit = (val * f32::from(dots - 1)).round() as u16;
    for i in 0..dots {
        let frac = f32::from(i) / f32::from(dots - 1);
        let angle = SWEEP_START + SWEEP * frac;
        let (sin, cos) = angle.sin_cos();
        let pos = Point::new(center.x + cos * ring_r, center.y + sin * ring_r);
        let color = if val > 0.0 && i <= lit {
            style.accent
        } else {
            style.tick
        };
        frame.fill(&Path::circle(pos, dot_r), color);
    }

    // Indicator pip on the face.
    let angle = SWEEP_START + SWEEP * val;
    let (sin, cos) = angle.sin_cos();
    let pip_r = (metrics.indicator_thickness * 0.75).max(2.0);
    let pip_pos = Point::new(
        center.x + cos * metrics.indicator_distance,
        center.y + sin * metrics.indicator_distance,
    );
    frame.fill(&Path::circle(pip_pos, pip_r), style.mark);
}

pub const SKIN: Skin = Skin {
    tokens: amber_console::TOKENS,
    panel_style: warm_console_panel_style,
    button_style: button::default_style,
    knob_style: knob::default_style,
    knob_painter: ring_dot_knob_painter,
    ..Skin::DEFAULT
};

pub const PRESET: SkinPreset = SkinPreset {
    id: "amber-console",
    name: "Amber Console",
    subtitle: "Warm analog console palette with rounded cards and glowing dot dials",
    skin: SKIN,
};
