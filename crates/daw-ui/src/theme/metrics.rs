//! Sizes of the parts of the studio, in pixels. What is not here comes from the
//! [scales](super::scale).

/// How tall a panel below the arrangement is at first, and at least.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelHeight {
    pub initial: f32,
    pub min: f32,
}

/// Small parts that are found all over the studio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartMetrics {
    /// Squares and dots that stand for a colour or a state.
    pub dot: f32,
    /// The colour of a track, along the edge of what belongs to it.
    pub color_strip: f32,
    /// An icon in a button.
    pub icon: f32,
    /// The button that mutes a track, with its number or letter.
    pub mute_w: f32,
    /// Buttons with a single letter or sign.
    pub toggle_w: f32,
    /// Of a text field that grows with what is around it.
    pub field_min_w: f32,
}

/// Width and height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowMetrics {
    pub initial: (f32, f32),
    pub min: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelMetrics {
    /// The seam between panels, which is where they are resized.
    pub gutter: f32,
    pub grip: f32,
    pub grip_idle: f32,
    pub grip_hover: f32,
    pub grip_drag: f32,
    pub browser_min_w: f32,
    pub browser_max_w: f32,
    pub beside_browser_min_w: f32,
    pub arrangement_min_h: f32,
    pub clip_detail: PanelHeight,
    pub mixer: PanelHeight,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderMetrics {
    pub fader_w: f32,
    pub fader_rail: f32,
    pub fader_cap: f32,
    pub fader_grip: f32,
    /// Across.
    pub knob: f32,
    /// How far the pointer moves to turn a knob all the way.
    pub knob_travel: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterMetrics {
    pub channel_w: f32,
    pub channel_gap: f32,
    /// Room for the marks in dB, with the space before them.
    pub marks_w: f32,
    pub mark: f32,
    /// The mark where clipping starts.
    pub zero_mark: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuMetrics {
    /// Short names, such as Warp Modes and channels.
    pub narrow_w: f32,
    /// Names of parameters, and choices with a shortcut.
    pub wide_w: f32,
    pub max_h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarMetrics {
    pub thickness: f32,
    pub min_thumb: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransportMetrics {
    pub height: f32,
    /// Buttons with an icon.
    pub button_w: f32,
    /// Buttons with a word.
    pub text_button_w: f32,
    pub metronome_menu_w: f32,
    /// The tempo and the time.
    pub readout_w: f32,
    pub bars_w: f32,
    /// The status, and the name of the audio device.
    pub info_max_w: f32,
}

/// What the arrangement and Clip Detail share.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineMetrics {
    /// The track headers.
    pub header_w: f32,
    pub ruler_h: f32,
    /// Below a ruler: the loop, the region of a clip, Warp Markers, and where to scrub.
    pub lane_h: f32,
    /// Room that a label in a ruler needs. A zoom that leaves less shows fewer labels.
    pub bar_label_w: f32,
    pub beat_label_w: f32,
    pub time_label_w: f32,
    pub scrub_tick_w: f32,
    /// Grid lines are never closer than this.
    pub min_grid_line: f32,
    /// Bars are shaded in groups of at least this width.
    pub min_bar_shade: f32,
    /// What is dragged in a lane: ends of the loop or of a region, and Warp Markers.
    pub handle_w: f32,
    /// Width and height of the top of the playhead, and of the insert marker.
    pub marker: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArrangementMetrics {
    /// A track as it is at first, which is also the least it is resized to.
    pub track_h: f32,
    pub track_collapsed_h: f32,
    pub track_max_h: f32,
    pub return_or_master_h: f32,
    pub automation_lane_h: f32,
    pub resize_handle_h: f32,
}

/// Clips in the arrangement, and the preview of what is in them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipMetrics {
    /// Above and below, to the edge of the lane.
    pub gap: f32,
    pub min_w: f32,
    /// Narrower clips do not show their name.
    pub named_w: f32,
    pub note_min_h: f32,
    pub note_max_h: f32,
    /// A sample of a waveform that is zoomed in far enough to show them one by one.
    pub sample_dot: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationMetrics {
    /// Keeps the line and its points off the edges of the lane.
    pub padding: f32,
    pub point: f32,
    pub point_center: f32,
    /// How close to a point the pointer has to be.
    pub hit_radius: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipDetailMetrics {
    /// Left of a waveform, and the keys left of the notes.
    pub gutter_w: f32,
    /// A clip bar above the notes, as it is at first and in the limits it is resized in.
    pub bar_h: f32,
    pub bar_min_h: f32,
    pub bar_max_h: f32,
    /// The rows of clip bars together, at most, until they are resized.
    pub bars_h: f32,
    /// What they take at most of the room they share with the notes and the lanes below.
    pub bars_max: f32,
    /// What the clip bars are resized by.
    pub bars_edge_h: f32,
    pub warp_grid_beat: f32,
    pub warp_grid_sub: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PianoRollMetrics {
    pub row_h: f32,
    pub note_min_w: f32,
    /// Narrower notes do not show their name.
    pub note_named_w: f32,
    /// The corner that marks a note that is not always played.
    pub probability_corner: f32,
    /// What the lanes leave of the notes in a low panel.
    pub grid_min_h: f32,
    /// How much of the panel they take at most, from 0 to 1.
    pub lanes_max: f32,
    /// A lane below the grid.
    pub lane_h: f32,
    /// Above and below the values in a lane. The stems go through it to the bottom edge.
    pub lane_padding: f32,
    /// Radii of the end of a value, and of one that is selected or under the pointer.
    pub head: f32,
    pub head_active: f32,
    /// Width of the value shown while it is dragged.
    pub value_w: f32,
    /// A Pitch Bend and its points, which have to stand out from the notes.
    pub bend_line: f32,
    pub bend_point: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MixerMetrics {
    pub strip_w: f32,
    /// With the routing or the devices shown.
    pub strip_io_w: f32,
    /// The bar with the buttons that show and hide sections.
    pub rail_w: f32,
    /// How many sends are shown at once, without and with the routing.
    pub sends_max: usize,
    pub sends_io_max: usize,
    pub fader_min_h: f32,
    pub meter_min_h: f32,
    pub io_label_h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrowserMetrics {
    pub sidebar_w: f32,
    /// Per level of folders.
    pub indent: f32,
    pub preview_h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceMetrics {
    pub card_min_w: f32,
    pub scope_w: f32,
    /// A control with its name and value.
    pub control_w: f32,
    pub control_h: f32,
    /// Each of the two lines below a control.
    pub line_h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DialogMetrics {
    pub confirm_w: f32,
    pub palette_w: f32,
    pub palette_list_h: f32,
    /// Width and height.
    pub settings: (f32, f32),
    pub settings_header_h: f32,
    /// Tabs, and buttons that turn something on and off.
    pub settings_button_w: f32,
    pub settings_select_w: f32,
}
