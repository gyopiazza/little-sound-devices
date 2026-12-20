//! Environment-driven hooks for release CPU and overlay verification.
//!
//! - `ARP_PLAY=1`: seeds a C-major-7 virtual chord at startup so steady-state
//!   playing CPU, `present_hz`, and `overlay_hz` can be measured without manual clicks.
//! - `ARP_STATS=<path>`: writes frame and overlay counters at most once per second.

use std::sync::OnceLock;

pub(crate) fn auto_play() -> bool {
    std::env::var_os("ARP_PLAY")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false)
}

pub(crate) fn stats_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| std::env::var("ARP_STATS").ok().filter(|s| !s.is_empty()))
        .as_deref()
}
