//! High-performance `iced` + macOS Core Animation GUI runtime and 3-tier
//! themeable widget kit for audio plugins.
//!
//! - [`core`]: zero-present editor shell, single instanced quad batch + cached
//!   text/icon scene, generic macOS Core Animation overlay host, drag-and-drop
//!   file import, SVG path parser, parameter gesture bridge, and perf counters.
//! - [`kit`]: 3-tier customizable widget kit (`Theme` tokens, per-widget
//!   `Style` overrides, and swappable `KnobPainterFn` painters).

pub use nice_plug;
pub use nice_plug_iced;

pub mod core;
pub mod kit;

pub use core::color::Color;
pub use core::icon::{SvgAsset, SvgIcon};
pub use core::param::Gesture;
pub use kit::{Skin, Theme};

#[cfg(test)]
mod tests {
    use super::*;
    use nice_plug_iced::iced::widget::canvas;
    use nice_plug_iced::iced::{Color as IcedColor, Size};

    #[test]
    fn three_tier_customization_compiles_and_resolves() {
        // Tier 1: App-wide design tokens override via struct update syntax.
        const CUSTOM_ACCENT: IcedColor = IcedColor::from_rgb(0.18, 0.85, 0.72);
        const SYNTH_THEME: Theme = Theme {
            palette: kit::Palette {
                accent: CUSTOM_ACCENT,
                ..Theme::DEFAULT.palette
            },
            radii: kit::Radii {
                panel: 2.0,
                ..Theme::DEFAULT.radii
            },
            ..Theme::DEFAULT
        };
        assert_eq!(SYNTH_THEME.palette.accent, CUSTOM_ACCENT);
        assert_eq!(SYNTH_THEME.radii.panel, 2.0);
        assert_eq!(SYNTH_THEME.space, Theme::DEFAULT.space);

        // Tier 2: Per-widget style override.
        let panel_style = kit::panel::Style {
            stroke_width: 0.0,
            ..kit::panel::default_style(&SYNTH_THEME)
        };
        assert_eq!(panel_style.stroke_width, 0.0);
        assert_eq!(panel_style.radius, 2.0);

        let _btn_el: nice_plug_iced::iced::Element<'static, (), nice_plug_iced::iced::Theme, nice_plug_iced::iced::Renderer> =
            SYNTH_THEME
                .button(
                    kit::ButtonContent::Text("SYNC".into()),
                    kit::ButtonShape::Rect,
                    kit::ButtonSize::Regular,
                    true,
                    (),
                )
                .style(|t, status| kit::button::Style {
                    active_content: t.palette.accent,
                    ..kit::button::default_style(t, status)
                })
                .into();

        // Tier 3: Completely custom knob painter reusing kit drag/gesture behavior.
        fn flat_arc_painter(
            _frame: &mut canvas::Frame,
            _bounds: Size,
            _state: kit::KnobPaintState,
            _theme: &Theme,
            _style: kit::knob::Style,
        ) {
        }

        let _knob_el: nice_plug_iced::iced::Element<'static, (), nice_plug_iced::iced::Theme, nice_plug_iced::iced::Renderer> =
            SYNTH_THEME
                .knob(0.5, "50%", "CUTOFF", kit::KnobSize::Small, kit::Track::Ticks, |_| ())
                .painter(flat_arc_painter)
                .into();
    }
}
