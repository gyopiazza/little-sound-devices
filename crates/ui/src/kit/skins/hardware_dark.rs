//! Hardware Dark skin: default recessed hardware tokens, styles, and painters.

use crate::kit::Skin;
use crate::kit::themes::hardware_dark;

use super::SkinPreset;

pub const SKIN: Skin = Skin::from_theme(hardware_dark::THEME);

pub const PRESET: SkinPreset = SkinPreset {
    id: "hardware-dark",
    name: "Hardware Dark",
    subtitle: "Default recessed hardware tokens & painters",
    skin: SKIN,
};
