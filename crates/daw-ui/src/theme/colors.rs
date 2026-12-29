//! The colours of a [`Theme`](super::Theme).

use daw_core::TrackColor;
use gpui_kit::{Rgba, rgb, rgba};

use crate::grid::GridLineKind;

/// Colours by what they are for, as `0xRRGGBB`, or `0xRRGGBBAA` where that is said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioPalette {
    pub bg_dark: u32,
    pub bg_panel: u32,
    pub bg_surface: u32,
    pub bg_elevated: u32,
    pub bg_selected: u32,
    /// Base background of an unselected track's timeline lane.
    pub bg_lane: u32,
    /// Body of a selected mixer strip (subtler than `bg_selected`).
    pub bg_selected_soft: u32,
    /// Lane tint behind a selected track's timeline row.
    pub bg_selected_lane: u32,
    /// Name/header bar of a selected track (one step above `bg_selected`).
    pub bg_selected_strong: u32,
    /// Outline drawn around a selected mixer strip.
    pub selected_outline: u32,
    pub border: u32,
    pub border_strong: u32,
    pub accent: u32,
    pub accent_dim: u32,
    pub text_primary: u32,
    pub text_muted: u32,
    pub mute_active: u32,
    pub mute_off: u32,
    pub solo_active: u32,
    pub arm_active: u32,
    pub meter_green: u32,
    pub meter_amber: u32,
    pub meter_red: u32,
    /// Near-black gutter separating the main panels (doubles as the resize grab area).
    pub seam: u32,
    /// Resting color of the grip drawn in each panel resize gutter.
    pub seam_grip: u32,
    /// Timeline grid lines as translucent white (`0xRRGGBBAA`), so they keep
    /// the same relative contrast over any lane, selection, or editor background.
    pub grid_bar: u32,
    pub grid_beat: u32,
    pub grid_sub: u32,
    /// Translucent white lift laid over every other bar (zebra columns); a lift
    /// rather than a shade so it reads on near-black editor backgrounds too.
    pub bar_shade: u32,
    /// Scrollbars over content (`0xRRGGBBAA`).
    pub scroll_rail: u32,
    pub scroll_thumb: u32,

    /// Wells: the audio editor, note lanes, the master's lane and number fields.
    pub bg_inset: u32,
    /// Rulers and marker lanes along the timelines.
    pub bg_ruler: u32,
    pub bg_ruler_hover: u32,
    /// Where dragged files, plugins and clips can be dropped.
    pub bg_drop: u32,
    /// Lines inside an editor that separate less than `border` does.
    pub border_faint: u32,
    /// Notes and bars of clips that make way for another one.
    pub clip_receded: u32,
    /// Hints that are read once.
    pub text_faint: u32,
    /// Behind selected text, seen at about half strength.
    pub text_selection: u32,
    pub warning: u32,
    /// Laid thinly over what a clip does not play.
    pub shade: u32,
    /// Behind dialogs (`0xRRGGBBAA`).
    pub backdrop: u32,

    /// The time selection, and rectangles drawn to select.
    pub selection: u32,
    pub selection_edge: u32,
    pub insert_marker: u32,
    /// Start and end of the loop, and of the region a clip plays.
    pub region_edge: u32,
    /// Outline of the clip under the pointer.
    pub hover_outline: u32,
    /// Note or marker under the pointer.
    pub hover: u32,
    /// Selected notes and markers, and the outline of selected clips and devices.
    pub bright: u32,

    pub record: u32,
    pub record_dim: u32,
    pub record_edge: u32,
    /// Waveform and notes of the take being recorded.
    pub record_text: u32,
    pub automation: u32,
    pub warp: u32,
    pub probability: u32,
    /// Pitch Bend, Slide, Pressure and Release Velocity of notes.
    pub expression: u32,
    pub send_fill: u32,
    /// Waveform outside the region a clip plays.
    pub wave_outside: u32,

    pub key_white: u32,
    pub key_black: u32,
    pub key_line: u32,
    /// Line under each C.
    pub key_octave: u32,

    pub format_vst3: u32,
    pub format_clap: u32,
    pub format_au: u32,
    pub format_native: u32,
}

impl StudioPalette {
    /// Grid line color for a bar, beat, or subdivision line.
    #[inline]
    pub fn grid_line(&self, kind: GridLineKind) -> Rgba {
        rgba(match kind {
            GridLineKind::Bar => self.grid_bar,
            GridLineKind::Beat => self.grid_beat,
            GridLineKind::Sub => self.grid_sub,
        })
    }
}

/// `color` (`0xRRGGBB`) at `alpha`, for fills that let what is below show through.
#[inline]
pub fn tint(color: u32, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..rgb(color) }
}

#[inline]
pub fn track_rgb(color: TrackColor) -> Rgba {
    rgb(color.0)
}
