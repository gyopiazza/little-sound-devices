//! Product identity. Everything that names the app (window title, config folder, agent
//! server name) reads it from here, so rebranding is a change to this file only.

use std::path::PathBuf;

/// Name shown to people and agents.
pub const APP_NAME: &str = "DAW";

/// Machine-readable identifier used for folders and server ids.
pub const APP_ID: &str = "daw";

/// Per-user folder holding settings and runtime files.
pub fn app_config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(APP_ID))
}
