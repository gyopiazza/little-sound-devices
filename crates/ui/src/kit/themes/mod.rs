//! Built-in Tier 1 design-token themes (pure data: colors, radii, spacing, strokes).
//!
//! Each module defines one [`crate::kit::Theme`] without custom widget styles
//! or painters. Built-in [`crate::kit::skins`] pair these themes with Tier 2
//! styles and Tier 3 painters, or plugins can pass any theme directly to
//! `Skin::from_theme(theme)` or widget `.theme(theme)` builders.

pub mod amber_console;
pub mod hardware_dark;
pub mod high_contrast;
pub mod studio_light;
pub mod teal_synth;
pub mod terracotta;

pub use amber_console::THEME as AMBER_CONSOLE;
pub use hardware_dark::THEME as HARDWARE_DARK;
pub use high_contrast::THEME as HIGH_CONTRAST;
pub use studio_light::THEME as STUDIO_LIGHT;
pub use teal_synth::THEME as TEAL_SYNTH;
pub use terracotta::THEME as TERRACOTTA;
