//! Every cap on what one call may send or return. They keep answers small enough for an
//! agent's context and calls short enough not to stall the app.

/// Edits accepted by one call.
pub const MAX_EDITS: usize = 64;
/// Notes accepted by one call.
pub const MAX_NOTES_WRITTEN: usize = 2048;
/// Pitches one call can pick; there are no more.
pub const MAX_PITCHES: usize = 128;
/// Automation points accepted by one call.
pub const MAX_POINTS_WRITTEN: usize = 512;

/// Notes returned by one call, or more if they start together.
pub const NOTES_PAGE: usize = 256;
/// Expression points returned with them, unless the first notes have more.
pub const EXPRESSION_PAGE: usize = 1024;
/// Clips listed by one call.
pub const CLIPS_PAGE: usize = 50;
/// Automation points returned per lane by one call.
pub const POINTS_PER_LANE: usize = 64;
/// Undo steps listed by one call.
pub const HISTORY_PAGE: usize = 10;

/// Plugins with at most this many parameters are listed whole.
pub const SMALL_PLUGIN_PARAMS: usize = 20;
/// Default and largest page of a search.
pub const SEARCH_PAGE: usize = 20;
pub const MAX_SEARCH_PAGE: usize = 50;
/// Parameter groups listed by one call.
pub const GROUPS_PAGE: usize = 40;
/// Parameters with at most this many choices list them all.
pub const MAX_CHOICES: u32 = 12;
/// Matches quoted when a name is ambiguous.
pub const MAX_CANDIDATES: usize = 8;

/// Longest stretch of audio rendered by one call, in seconds.
pub const MAX_RENDER_SECS: f64 = 120.0;
pub const DEFAULT_RENDER_SECS: f64 = 30.0;

/// Largest request or answer on the wire, in bytes.
pub const MAX_MESSAGE_BYTES: u64 = 4 * 1024 * 1024;
