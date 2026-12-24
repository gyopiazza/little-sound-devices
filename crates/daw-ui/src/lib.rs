//! Reusable, zero-overhead GPUI audio UI components (`gpui-kit` + `gpui-fast`).
//!
//! `daw-ui` depends only on `daw-core` and `gpui-kit` — zero coupling to any
//! specific DAW app state, audio engine, or plugin host.

pub mod automation;
pub mod badge;
pub mod choice_menu;
pub mod controls;
pub mod divider;
pub mod grid;
pub mod input;
pub mod menu;
pub mod meter;
pub mod midi_preview;
pub mod region;
pub mod ruler;
pub mod scrollbar;
pub mod slider;
pub mod theme;
pub mod viewport;
pub mod waveform;

pub use automation::{
    AUTOMATION_LANE_PAD, AUTOMATION_POINT_HIT_RADIUS, AutomationLaneStyle, automation_value_to_y,
    automation_y_to_value, hit_test_automation_point, paint_automation_lane,
};
pub use badge::{FormatBadge, KindLabel, TogglePill, WrenchIcon};
pub use choice_menu::{Choice, ChoiceMenu};
pub use controls::{
    EmptyStateCard, ModalBackdrop, SectionHeader, SettingRow, StatusBanner, dialog_card,
};
pub use ruler::{RulerTick, TimeRuler, bar_ticks, fine_ticks};
pub use divider::{PANEL_GUTTER, panel_divider_appearance};
pub use grid::{
    FixedGrid, GridDensity, GridLineKind, GridMode, GridSelect, GridSettings, MIN_GRID_BEATS,
    grid_label, grid_line_kind, min_length, paint_timeline_grid, snap_to_grid, snap_to_grid_ceil,
    snap_to_grid_floor, zebra_bar_bands,
};
pub use input::{EditableReadout, InlineTextInput};
pub use menu::append_plugin_submenus;
pub use meter::PeakMeter;
pub use midi_preview::paint_midi_clip_preview;
pub use region::{RegionDrag, RegionHandle, RegionHandles, RegionPress};
pub use scrollbar::{OverlayScrollbar, ScrollbarDrag};
pub use slider::{HorizontalSlider, SliderDrag, VerticalFader};
pub use theme::{
    StudioPalette, format_db, format_pan, paint_text_cached, shape_line_cached, tint, track_rgb,
};
pub use viewport::{
    PanSession, PlayheadClock, ScrollResult, TimelineViewport, edge_autoscroll_velocity, is_pan_mod,
    is_primary_mod, wheel_zoom_factor,
};
pub use waveform::{
    PeakColumns, WaveformTiles, paint_down_marker_triangle, paint_region_marker_triangle,
    paint_scrub_area_canvas, paint_scrub_selection_markers, paint_time_selection_overlay,
    paint_waveform_segment,
};
