//! Environment-driven hooks for release CPU and overlay verification.
//!
//! - `BASSLINE_PLAY=1`: presses Run at startup so steady-state playing CPU,
//!   `present_hz`, and `overlay_hz` can be measured without manual clicks.
//! - `BASSLINE_STATS=<path>`: writes frame and overlay counters at most once per second.

use std::sync::OnceLock;

pub(crate) fn auto_play() -> bool {
    std::env::var_os("BASSLINE_PLAY").is_some_and(|v| !v.is_empty() && v != "0")
}

pub(crate) fn stats_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::var("BASSLINE_STATS")
            .ok()
            .filter(|s| !s.is_empty())
    })
    .as_deref()
}
