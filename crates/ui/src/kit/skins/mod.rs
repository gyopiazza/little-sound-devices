//! Built-in [`crate::kit::Skin`] presets ready for any plugin to use.
//!
//! Each module pairs Tier 1 [`crate::kit::Tokens`] from [`crate::kit::tokens`]
//! with any Tier 2 per-widget style functions and Tier 3 custom painters that
//! define that skin's visual behavior.

pub mod amber_console;
pub mod hardware_dark;
pub mod high_contrast;
pub mod studio_light;
pub mod teal_synth;
pub mod terracotta;

use crate::kit::Skin;

pub use amber_console::{SKIN as AMBER_CONSOLE, ring_dot_knob_painter};
pub use hardware_dark::SKIN as HARDWARE_DARK;
pub use high_contrast::SKIN as HIGH_CONTRAST;
pub use studio_light::SKIN as STUDIO_LIGHT;
pub use teal_synth::{SKIN as TEAL_SYNTH, flat_arc_knob_painter};
pub use terracotta::{SKIN as TERRACOTTA, dark_dock_button_style, line_dial_knob_painter};

/// Descriptor for one built-in skin preset.
#[derive(Clone, Copy)]
pub struct SkinPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub skin: Skin,
}

/// All built-in skins shipped with `ui::kit`.
pub const ALL: &[SkinPreset] = &[
    hardware_dark::PRESET,
    studio_light::PRESET,
    teal_synth::PRESET,
    amber_console::PRESET,
    high_contrast::PRESET,
    terracotta::PRESET,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::metrics_fit;

    #[test]
    fn all_builtin_skins_have_unique_ids_and_valid_metrics() {
        assert!(ALL.len() >= 5);
        let mut ids = std::collections::HashSet::new();
        for preset in ALL {
            assert!(ids.insert(preset.id), "duplicate skin id {}", preset.id);
            assert!(!preset.name.is_empty());
            assert!(metrics_fit(preset.skin.tokens.knob_small));
            assert!(metrics_fit(preset.skin.tokens.knob_medium));
            assert!(metrics_fit(preset.skin.tokens.knob_large));
            let win = preset.skin.window_style();
            assert_eq!(win.background_color, preset.skin.tokens.palette.canvas);
            assert_eq!(win.text_color, preset.skin.tokens.palette.text);
        }
    }
}
