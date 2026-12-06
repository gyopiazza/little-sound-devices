//! Built-in themes, Tier 2 style presets, Tier 3 custom knob painters, and
//! bundled [`Skin`] definitions showcased in Storybook.

use ui::kit::knob::{SWEEP, SWEEP_START};
use ui::kit::{
    KnobPaintState, Palette, Radii, Skin, Theme, button, knob, panel, recessed_knob_painter,
};
use ui::nice_plug_iced::iced::widget::canvas::{self, LineCap, Path, Stroke};
use ui::nice_plug_iced::iced::{Color, Point, Radians, Size};

/// Descriptor for one selectable skin in the Storybook toolbar.
#[derive(Clone, Copy)]
pub struct SkinEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub tier_summary: &'static str,
    pub skin: Skin,
}

/// All skins available in Storybook.
pub const SKINS: &[SkinEntry] = &[
    SkinEntry {
        id: "hardware-dark",
        name: "Hardware Dark",
        subtitle: "Default Sonomori recessed hardware tokens & painters",
        tier_summary: "Theme::DEFAULT · Skin::DEFAULT · recessed_knob_painter",
        skin: Skin::DEFAULT,
    },
    SkinEntry {
        id: "hardware-light",
        name: "Studio Light",
        subtitle: "Daylight matte-aluminum faceplate with default recessed geometry",
        tier_summary: "Tier 1 Theme override · Skin::from_theme",
        skin: Skin::from_theme(STUDIO_LIGHT_THEME),
    },
    SkinEntry {
        id: "teal-synth",
        name: "Teal Synth",
        subtitle: "Borderless flat cards, sharp corners, and flat arc dials",
        tier_summary: "Tier 1 Theme + Tier 2 panel/button styles + Tier 3 flat_arc_knob_painter",
        skin: TEAL_SYNTH_SKIN,
    },
    SkinEntry {
        id: "amber-console",
        name: "Amber Console",
        subtitle: "Warm analog console palette with rounded cards and glowing dot dials",
        tier_summary: "Tier 1 Theme + Tier 2 panel style + Tier 3 ring_dot_knob_painter",
        skin: AMBER_CONSOLE_SKIN,
    },
    SkinEntry {
        id: "high-contrast",
        name: "High Contrast",
        subtitle: "Pure-black canvas, crisp edges, and electric lime accents",
        tier_summary: "Tier 1 Theme + Tier 2 high-contrast panel/button styles",
        skin: HIGH_CONTRAST_SKIN,
    },
];

// ---------------------------------------------------------------------------
// Tier 1 Themes
// ---------------------------------------------------------------------------

pub const STUDIO_LIGHT_THEME: Theme = Theme {
    palette: Palette {
        canvas: Color::from_rgba8(212, 214, 218, 1.0),
        surface: Color::from_rgba8(232, 234, 238, 1.0),
        panel_stroke: Color::from_rgba8(255, 255, 255, 1.0),
        text: Color::from_rgba8(28, 30, 34, 1.0),
        muted: Color::from_rgba8(102, 106, 114, 1.0),
        accent: Color::from_rgba8(232, 68, 28, 1.0),
        knob_hole: Color::from_rgba8(178, 181, 188, 1.0),
        knob_face: Color::from_rgba8(238, 240, 244, 1.0),
        knob_edge: Color::from_rgba8(255, 255, 255, 1.0),
        knob_hole_light: Color::from_rgba8(246, 247, 250, 1.0),
        knob_mark: Color::from_rgba8(44, 46, 52, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
        knob_hole_lip: Color::from_rgba(0.35, 0.37, 0.42, 0.28),
        tick: Color::from_rgba8(146, 150, 158, 1.0),
    },
    ..Theme::DEFAULT
};

pub const TEAL_SYNTH_THEME: Theme = Theme {
    palette: Palette {
        canvas: Color::from_rgba8(12, 16, 20, 1.0),
        surface: Color::from_rgba8(22, 29, 36, 1.0),
        panel_stroke: Color::from_rgba8(46, 62, 76, 1.0),
        text: Color::from_rgba8(226, 240, 244, 1.0),
        muted: Color::from_rgba8(116, 140, 154, 1.0),
        accent: Color::from_rgba8(46, 217, 184, 1.0),
        knob_hole: Color::from_rgba8(10, 14, 18, 1.0),
        knob_face: Color::from_rgba8(30, 39, 48, 1.0),
        knob_edge: Color::from_rgba8(62, 82, 98, 1.0),
        knob_hole_light: Color::from_rgba8(38, 52, 64, 1.0),
        knob_mark: Color::from_rgba8(226, 240, 244, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.30),
        knob_hole_lip: Color::from_rgba(0.18, 0.85, 0.72, 0.14),
        tick: Color::from_rgba8(68, 86, 100, 1.0),
    },
    radii: Radii { panel: 2.0 },
    panel_stroke: 0.0,
    ..Theme::DEFAULT
};

pub const AMBER_CONSOLE_THEME: Theme = Theme {
    palette: Palette {
        canvas: Color::from_rgba8(22, 19, 17, 1.0),
        surface: Color::from_rgba8(38, 33, 29, 1.0),
        panel_stroke: Color::from_rgba8(74, 62, 52, 1.0),
        text: Color::from_rgba8(242, 232, 218, 1.0),
        muted: Color::from_rgba8(162, 146, 130, 1.0),
        accent: Color::from_rgba8(245, 166, 35, 1.0),
        knob_hole: Color::from_rgba8(15, 12, 10, 1.0),
        knob_face: Color::from_rgba8(46, 40, 35, 1.0),
        knob_edge: Color::from_rgba8(90, 76, 64, 1.0),
        knob_hole_light: Color::from_rgba8(68, 56, 46, 1.0),
        knob_mark: Color::from_rgba8(245, 166, 35, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.42),
        knob_hole_lip: Color::from_rgba(0.96, 0.65, 0.14, 0.18),
        tick: Color::from_rgba8(102, 90, 78, 1.0),
    },
    radii: Radii { panel: 8.0 },
    ..Theme::DEFAULT
};

pub const HIGH_CONTRAST_THEME: Theme = Theme {
    palette: Palette {
        canvas: Color::from_rgba8(0, 0, 0, 1.0),
        surface: Color::from_rgba8(16, 16, 18, 1.0),
        panel_stroke: Color::from_rgba8(130, 136, 148, 1.0),
        text: Color::from_rgba8(255, 255, 255, 1.0),
        muted: Color::from_rgba8(178, 184, 196, 1.0),
        accent: Color::from_rgba8(216, 255, 42, 1.0),
        knob_hole: Color::from_rgba8(0, 0, 0, 1.0),
        knob_face: Color::from_rgba8(28, 28, 32, 1.0),
        knob_edge: Color::from_rgba8(170, 176, 188, 1.0),
        knob_hole_light: Color::from_rgba8(90, 96, 108, 1.0),
        knob_mark: Color::from_rgba8(255, 255, 255, 1.0),
        knob_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.6),
        knob_hole_lip: Color::from_rgba(0.85, 1.0, 0.16, 0.25),
        tick: Color::from_rgba8(120, 126, 138, 1.0),
    },
    radii: Radii { panel: 4.0 },
    panel_stroke: 1.5,
    panel_stroke_fade: 0.65,
    ..Theme::DEFAULT
};

// ---------------------------------------------------------------------------
// Tier 2 Style Functions
// ---------------------------------------------------------------------------

pub fn flat_panel_style(theme: &Theme) -> panel::Style {
    panel::Style {
        stroke_width: 0.0,
        ..panel::default_style(theme)
    }
}

pub fn warm_console_panel_style(theme: &Theme) -> panel::Style {
    panel::Style {
        stroke_width: 1.0,
        stroke_fade: 0.45,
        ..panel::default_style(theme)
    }
}

pub fn high_contrast_panel_style(theme: &Theme) -> panel::Style {
    panel::Style {
        stroke_width: 1.5,
        stroke_fade: 0.85,
        ..panel::default_style(theme)
    }
}

pub fn synth_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let base = button::default_style(theme, status);
    match status {
        button::Status::Active => button::Style {
            edge: theme.palette.accent,
            active_content: theme.palette.accent,
            ..base
        },
        button::Status::Hovered => button::Style {
            edge: Color {
                a: 0.75,
                ..theme.palette.accent
            },
            ..base
        },
        _ => base,
    }
}

pub fn high_contrast_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let base = button::default_style(theme, status);
    match status {
        button::Status::Active => button::Style {
            edge: theme.palette.accent,
            face: Color::from_rgba8(34, 40, 12, 1.0),
            ..base
        },
        _ => base,
    }
}

// ---------------------------------------------------------------------------
// Tier 3 Custom Knob Painters
// ---------------------------------------------------------------------------

/// Tier 3 flat vector arc painter: clean 270° background arc, accent progress
/// arc, flat circular cap, and crisp radial pointer line.
pub fn flat_arc_knob_painter(
    frame: &mut canvas::Frame,
    _bounds: Size,
    state: KnobPaintState,
    _theme: &Theme,
    style: knob::Style,
) {
    let metrics = state.metrics;
    let center = frame.center();
    let arc_r = metrics.hole * 0.5 + metrics.tick_gap + metrics.tick_length * 0.5;
    let arc_width = (metrics.tick_length * 0.65).max(2.0);
    let cap_r = metrics.face * 0.5;

    // Background 270° track arc.
    let track = Path::new(|b| {
        b.arc(canvas::path::Arc {
            center,
            radius: arc_r,
            start_angle: Radians(SWEEP_START),
            end_angle: Radians(SWEEP_START + SWEEP),
        });
    });
    frame.stroke(
        &track,
        Stroke::default()
            .with_color(style.tick)
            .with_width(arc_width)
            .with_line_cap(LineCap::Round),
    );

    // Active value arc.
    let val = state.value.clamp(0.0, 1.0);
    if val > 0.004 {
        let active_arc = Path::new(|b| {
            b.arc(canvas::path::Arc {
                center,
                radius: arc_r,
                start_angle: Radians(SWEEP_START),
                end_angle: Radians(SWEEP_START + SWEEP * val),
            });
        });
        frame.stroke(
            &active_arc,
            Stroke::default()
                .with_color(style.accent)
                .with_width(arc_width)
                .with_line_cap(LineCap::Round),
        );
    }

    // Flat dial cap + crisp outline.
    frame.fill(&Path::circle(center, cap_r), style.face);
    let outline_w = (metrics.face_stroke * 0.9).max(1.0);
    frame.stroke(
        &Path::circle(center, cap_r - outline_w * 0.5),
        Stroke::default()
            .with_color(style.edge)
            .with_width(outline_w),
    );

    // Radial pointer line.
    let angle = SWEEP_START + SWEEP * val;
    let (sin, cos) = angle.sin_cos();
    let inner = cap_r * 0.34;
    let outer = cap_r * 0.80;
    let pointer = Path::line(
        Point::new(center.x + cos * inner, center.y + sin * inner),
        Point::new(center.x + cos * outer, center.y + sin * outer),
    );
    frame.stroke(
        &pointer,
        Stroke::default()
            .with_color(style.mark)
            .with_width(metrics.indicator_thickness.max(1.8))
            .with_line_cap(LineCap::Round),
    );
}

/// Tier 3 console painter: stepped dot ring + recessed collar + luminous
/// indicator pip on the dial face.
pub fn ring_dot_knob_painter(
    frame: &mut canvas::Frame,
    _bounds: Size,
    state: KnobPaintState,
    _theme: &Theme,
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

// ---------------------------------------------------------------------------
// Bundled Skins
// ---------------------------------------------------------------------------

pub const TEAL_SYNTH_SKIN: Skin = Skin {
    theme: TEAL_SYNTH_THEME,
    panel_style: flat_panel_style,
    button_style: synth_button_style,
    knob_style: knob::default_style,
    knob_painter: flat_arc_knob_painter,
};

pub const AMBER_CONSOLE_SKIN: Skin = Skin {
    theme: AMBER_CONSOLE_THEME,
    panel_style: warm_console_panel_style,
    button_style: button::default_style,
    knob_style: knob::default_style,
    knob_painter: ring_dot_knob_painter,
};

pub const HIGH_CONTRAST_SKIN: Skin = Skin {
    theme: HIGH_CONTRAST_THEME,
    panel_style: high_contrast_panel_style,
    button_style: high_contrast_button_style,
    knob_style: knob::default_style,
    knob_painter: recessed_knob_painter,
};

#[cfg(test)]
mod tests {
    use super::*;
    use ui::kit::metrics_fit;

    #[test]
    fn all_skins_have_unique_ids_and_valid_metrics() {
        assert!(SKINS.len() >= 5);
        let mut ids = std::collections::HashSet::new();
        for entry in SKINS {
            assert!(ids.insert(entry.id), "duplicate skin id {}", entry.id);
            assert!(!entry.name.is_empty());
            assert!(metrics_fit(entry.skin.theme.knob_small));
            assert!(metrics_fit(entry.skin.theme.knob_medium));
            assert!(metrics_fit(entry.skin.theme.knob_large));
            let win = entry.skin.window_style();
            assert_eq!(win.background_color, entry.skin.theme.palette.canvas);
            assert_eq!(win.text_color, entry.skin.theme.palette.text);
        }
    }
}
