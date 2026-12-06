//! The iced editor.
//!
//! Uses `ui::core::shell` (`always_redraw = false`, `1/64` s poll, wgpu only)
//! and `ui::core::overlay` for 8 Hz Core Animation live motion.

mod face;

use std::sync::Arc;

use nice_plug::prelude::ResizeHint;

use crate::editor::SonomoriEditor;
use face::{Screen, window_style};

pub use ui::core::shell::{
    EditorState, PluginEditor, Repaint, is_open, new_repaint, new_state, request_repaint,
};

pub fn open(
    state: Arc<EditorState>,
    repaint: Repaint,
    title: &str,
    resize: ResizeHint,
    editor: SonomoriEditor,
) -> Option<PluginEditor> {
    ui::core::shell::open_editor(
        state,
        editor,
        repaint,
        title,
        resize,
        Screen::boot,
        Screen::update,
        Screen::view,
        Screen::subscription,
        window_style,
    )
}
