//! Sizes, weights and opacities that everything is put together from. In pixels, unless said
//! otherwise.
//!
//! The scales are short on purpose: two steps that are hard to tell apart look like a mistake. Take
//! the nearest step rather than adding one in between.

use gpui_kit::FontWeight;

/// Font sizes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextSizes {
    /// Labels of rulers, keys and badges.
    pub caption: f32,
    /// Values, buttons and fields.
    pub label: f32,
    /// Names, rows of lists, and messages.
    pub body: f32,
    /// Panel titles, and the time in the transport bar.
    pub title: f32,
    /// Titles of dialogs.
    pub heading: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weights {
    pub regular: FontWeight,
    pub medium: FontWeight,
    pub strong: FontWeight,
}

/// Gaps, padding and margins. Steps are called by their size in the first theme. A denser or
/// airier theme gives them other values. For the width of a line, take [`Strokes`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    pub s2: f32,
    pub s4: f32,
    pub s6: f32,
    pub s8: f32,
    pub s12: f32,
    pub s16: f32,
}

/// Corner radii.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radii {
    /// What is too small for more: notes, swatches and badges.
    pub small: f32,
    /// Buttons, fields, frames in a bar, clips, cards and menus.
    pub medium: f32,
    /// Dialogs, and cards with controls in their corners.
    pub large: f32,
}

/// Widths of borders and lines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strokes {
    pub thin: f32,
    /// Playheads, curves, and the edges of what is selected.
    pub thick: f32,
}

/// Heights of buttons, fields, sliders and rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControlHeights {
    /// In a panel: pills, fields, sliders, and the lanes above a timeline.
    pub small: f32,
    /// Rows of lists, and buttons and fields in a dialog.
    pub medium: f32,
    /// The transport bar and panel headers.
    pub large: f32,
}

/// From 0 for invisible to 1 for opaque.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opacities {
    pub disabled: f32,
    /// A device whose plugin is not there.
    pub missing: f32,
    /// Behind selected text.
    pub text_selection: f32,

    pub time_selection: f32,
    /// A time selection inside of an automation lane.
    pub lane_selection: f32,
    /// The colour of the track beside an automation lane.
    pub lane_strip: f32,
    /// Behind the name on top of the waveform in the browser.
    pub file_name: f32,
    /// The rectangle drawn to select.
    pub marquee: f32,

    /// Over the tracks, between the ends of the loop.
    pub loop_fill: f32,
    pub loop_edge: f32,
    pub loop_edge_off: f32,

    /// The region a clip plays, in the lane it is dragged in.
    pub region_fill: f32,
    pub region_edge: f32,
    /// Over what a clip does not play.
    pub outside_shade: f32,
    pub outside_wave: f32,
    pub outside_values: f32,
    /// The dark edge of a line over the notes.
    pub bend_edge: f32,
    pub outside_note: f32,
    pub outside_note_edge: f32,

    /// A clip mirrored in the lanes of its track.
    pub mirror_fill: f32,
    pub mirror_edge: f32,
    pub mirror_content: f32,

    pub note_hover: f32,
    /// The softest note. The loudest is opaque.
    pub note_softest: f32,
    pub value_lowest: f32,
    /// Behind a value shown while it is dragged.
    pub value_pill: f32,

    pub warp_line: f32,
    pub warp_line_off: f32,
    pub warp_status: f32,

    pub automation_off: f32,
    pub automation_guide: f32,

    pub record_fill: f32,
    pub record_wave: f32,
    pub record_note: f32,

    /// Bars for the peaks, which are behind those for the average power.
    pub meter_peak: f32,
}

/// Characters used as icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    pub play: &'static str,
    pub stop: &'static str,
    /// Channels of an input or output.
    pub mono: &'static str,
    pub stereo: &'static str,
    pub record: &'static str,
    pub metronome: &'static str,
    pub follow: &'static str,
    pub folded: &'static str,
    pub unfolded: &'static str,
    /// On a field that opens a menu.
    pub menu: &'static str,
    pub check: &'static str,
    pub add: &'static str,
    pub remove: &'static str,
    /// Hides an automation lane.
    pub less: &'static str,
}
