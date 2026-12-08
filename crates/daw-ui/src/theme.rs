//! Swappable studio color palette and audio formatting utilities.

use daw_core::TrackColor;
use gpui_kit::{Rgba, rgb};

/// Studio color tokens (Ableton Live–inspired dark defaults).
///
/// Pass a custom `StudioPalette` to any widget or use `StudioPalette::DARK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioPalette {
    pub bg_dark: u32,
    pub bg_panel: u32,
    pub bg_surface: u32,
    pub bg_elevated: u32,
    pub bg_selected: u32,
    pub border: u32,
    pub border_strong: u32,
    pub accent: u32,
    pub accent_dim: u32,
    pub text_primary: u32,
    pub text_muted: u32,
    pub mute_active: u32,
    pub mute_off: u32,
    pub solo_active: u32,
    pub meter_green: u32,
    pub meter_amber: u32,
    pub meter_red: u32,
}

impl StudioPalette {
    pub const DARK: Self = Self {
        bg_dark: 0x1A1C1F,
        bg_panel: 0x222428,
        bg_surface: 0x2B2E33,
        bg_elevated: 0x33373E,
        bg_selected: 0x383D47,
        border: 0x3A3E45,
        border_strong: 0x4C525C,
        accent: 0xE8A85A,
        accent_dim: 0x6E512E,
        text_primary: 0xE2E5EA,
        text_muted: 0x8E95A0,
        mute_active: 0xE8A85A,
        mute_off: 0x454A52,
        solo_active: 0x4B9CD3,
        meter_green: 0x52B788,
        meter_amber: 0xE8A85A,
        meter_red: 0xE05A5A,
    };
}

impl Default for StudioPalette {
    fn default() -> Self {
        Self::DARK
    }
}

#[inline]
pub fn track_rgb(color: TrackColor) -> Rgba {
    rgb(color.0)
}

/// Format linear gain as decibels (`-inf`, `-6.0`, `+0.0`, `+3.5`).
pub fn format_db(gain: f32) -> String {
    if gain <= 0.0005 {
        "-inf".to_string()
    } else {
        let db = 20.0 * gain.log10();
        if db >= 0.0 {
            format!("+{db:.1}")
        } else {
            format!("{db:.1}")
        }
    }
}

/// Format stereo pan (`-1.0..=1.0`) as `50L`, `C`, `50R`.
pub fn format_pan(pan: f32) -> String {
    if pan.abs() < 0.02 {
        "C".to_string()
    } else if pan < 0.0 {
        format!("{}L", (-pan * 50.0).round() as i32)
    } else {
        format!("{}R", (pan * 50.0).round() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_db_and_pan() {
        assert_eq!(format_db(0.0), "-inf");
        assert_eq!(format_db(1.0), "+0.0");
        assert_eq!(format_pan(0.0), "C");
        assert_eq!(format_pan(-1.0), "50L");
        assert_eq!(format_pan(0.5), "25R");
    }
}
