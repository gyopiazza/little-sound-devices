//! Performance-critical core runtime for audio plugin GUIs.
//!
//! Provides the iced shell configuration (`1/64` s poll, `always_redraw = false`),
//! single-quad-batch scene host, macOS Core Animation overlay host (8 Hz),
//! native drag-and-drop, cached vector SVG icons, parameter gesture helpers,
//! and audio-thread wake gating / frame rate counters.

pub mod color;
pub mod drop;
pub mod icon;
pub mod keys;
pub mod overlay;
pub mod param;
pub mod perf;
pub mod scene;
pub mod shell;
