//! Studio Light skin: tokens-only swap on top of the default recessed geometry.

use crate::kit::Skin;
use crate::kit::tokens::studio_light;

use super::SkinPreset;

pub const SKIN: Skin = Skin::from_tokens(studio_light::TOKENS);

pub const PRESET: SkinPreset = SkinPreset {
    id: "hardware-light",
    name: "Studio Light",
    subtitle: "Daylight matte-aluminum faceplate with default recessed geometry",
    skin: SKIN,
};
