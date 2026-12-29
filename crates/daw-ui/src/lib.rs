//! Reusable, zero-overhead GPUI audio UI components (`gpui-kit` + `gpui-fast`).
//!
//! `daw-ui` depends only on `daw-core` and `gpui-kit` — zero coupling to any
//! specific DAW app state, audio engine, or plugin host.

pub mod automation;
pub mod badge;
pub mod button;
pub mod controls;
pub mod divider;
pub mod format;
pub mod grid;
pub mod input;
pub mod knob;
pub mod menu;
pub mod meter;
pub mod midi_preview;
pub mod paint;
pub mod parts;
pub mod region;
pub mod ruler;
pub mod scrollbar;
pub mod slider;
pub mod text;
pub mod theme;
pub mod viewport;
pub mod waveform;

pub use automation::{
    AutomationLaneStyle, automation_value_to_y, automation_y_to_value, hit_test_automation_point, paint_automation_lane,
    paint_envelope_point,
};
pub use badge::{FormatBadge, KindLabel, TogglePill, WrenchIcon};
pub use button::{Chooser, button, dialog_button, disabled_chooser, icon_button};
pub use controls::{
    EmptyStateCard, ModalBackdrop, SectionHeader, SettingRow, StatusBanner, dialog_card,
};
pub use ruler::{RulerTick, TimeRuler, bar_ticks, fine_ticks};
pub use divider::{panel_divider_appearance, panel_edge};
pub use format::{format_db, format_pan};
pub use grid::{
    FixedGrid, GridDensity, GridLineKind, GridMode, GridSelect, GridSettings, MIN_GRID_BEATS,
    grid_label, grid_line_kind, min_length, paint_timeline_grid, snap_to_grid, snap_to_grid_ceil,
    snap_to_grid_floor, zebra_bar_bands,
};
pub use input::{EditableReadout, InlineTextInput};
pub use knob::{KNOB_ANGLES, Knob, KnobRadii};
pub use menu::{MenuGroup, append_plugin_submenus};
pub use meter::PeakMeter;
pub use midi_preview::paint_midi_clip_preview;
pub use paint::{paint_outside_regions, paint_playhead, paint_rect, paint_region_edges};
pub use parts::{
    control_field, control_frame, drag_preview, end_inset, field_value, fold_arrow,
    header_end_inset, name_label, nested_radius, panel_header, panel_message, panel_title, segment,
    stack, swatch, vertical_rule,
};
pub use region::{RegionDrag, RegionHandle, RegionHandles, RegionPress};
pub use scrollbar::{OverlayScrollbar, ScrollbarDrag};
pub use slider::{HorizontalSlider, SliderDrag, VerticalFader};
pub use text::{paint_text_cached, shape_line_cached};
pub use theme::{Theme, apply_theme, theme, tint, track_rgb};
pub use viewport::{
    PanSession, PlayheadClock, ScrollResult, TimelineViewport, edge_autoscroll_velocity, is_copy_mod,
    is_pan_mod, is_primary_mod, wheel_zoom_factor,
};
pub use waveform::{
    PeakColumns, WaveformTiles, paint_down_marker_triangle, paint_region_marker_triangle,
    paint_scrub_area_canvas, paint_scrub_selection_markers, paint_time_selection_overlay,
    paint_waveform_segment,
};
