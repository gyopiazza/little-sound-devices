//! How the studio looks. Every colour, size and icon is a value of a [`Theme`], and views and
//! components read them from [`theme()`]. None of them has a literal of its own, which
//! `daw_views_have_no_literal_styles` in `daw-core` checks.
//!
//! To change the look, change [`dark`]. To try another one next to it, add a file with a `Theme`
//! that takes what it does not change from an existing one, and list it in [`THEMES`]:
//!
//! ```ignore
//! pub const PAPER: Theme = Theme {
//!     name: "paper",
//!     colors: StudioPalette { accent: 0xD0503A, ..DARK.colors },
//!     ..DARK
//! };
//! ```
//!
//! `DAW_THEME=paper` then starts the app with it.

mod colors;
pub mod dark;
mod kit;
mod metrics;
mod scale;

use std::sync::OnceLock;

pub use colors::{StudioPalette, tint, track_rgb};
pub use kit::{KitColors, apply_theme};
pub use metrics::*;
pub use scale::*;

/// Which of the themes of `gpui-kit` the rest is derived from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub appearance: Appearance,
    /// Font family. The time and the bars are in the system font during playback, whatever this
    /// is, because Core Animation draws them.
    pub font: &'static str,
    pub colors: StudioPalette,
    pub kit: KitColors,

    pub text: TextSizes,
    pub weight: Weights,
    pub space: Spacing,
    pub radius: Radii,
    pub stroke: Strokes,
    pub control: ControlHeights,
    pub opacity: Opacities,
    pub glyph: Glyphs,

    pub parts: PartMetrics,
    pub window: WindowMetrics,
    pub panels: PanelMetrics,
    pub slider: SliderMetrics,
    pub meter: MeterMetrics,
    pub menu: MenuMetrics,
    pub scrollbar: ScrollbarMetrics,
    pub transport: TransportMetrics,
    pub timeline: TimelineMetrics,
    pub arrangement: ArrangementMetrics,
    pub clip: ClipMetrics,
    pub automation: AutomationMetrics,
    pub clip_detail: ClipDetailMetrics,
    pub piano_roll: PianoRollMetrics,
    pub mixer: MixerMetrics,
    pub browser: BrowserMetrics,
    pub devices: DeviceMetrics,
    pub dialogs: DialogMetrics,
}

/// The first one is used unless `DAW_THEME` names another.
pub static THEMES: &[Theme] = &[dark::DARK];

/// The theme in use. It stays the same for as long as the app runs.
#[inline]
pub fn theme() -> &'static Theme {
    static CURRENT: OnceLock<&'static Theme> = OnceLock::new();
    CURRENT.get_or_init(|| {
        let Ok(name) = std::env::var("DAW_THEME") else {
            return &THEMES[0];
        };
        THEMES.iter().find(|theme| theme.name == name).unwrap_or_else(|| {
            let names: Vec<_> = THEMES.iter().map(|theme| theme.name).collect();
            eprintln!("DAW_THEME: no theme is called {name:?}, only {}", names.join(", "));
            &THEMES[0]
        })
    })
}
