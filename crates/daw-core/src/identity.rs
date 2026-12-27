//! Product identity. Everything that names the app (window title, config folder, agent
//! server name) reads it from here, so rebranding is a change to this file only.

use std::path::PathBuf;

/// Name shown to people and agents.
pub const APP_NAME: &str = "DAW";

/// Who makes the app, as plugins are told.
pub const APP_VENDOR: &str = "Little Sound Devices";

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Machine-readable identifier used for folders and server ids.
pub const APP_ID: &str = "daw";

/// Per-user folder holding settings and runtime files.
pub fn app_config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(APP_ID))
}

/// Per-user folder for what can be made again.
pub fn app_cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join(APP_ID))
}
