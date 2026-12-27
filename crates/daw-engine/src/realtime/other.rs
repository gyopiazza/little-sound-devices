//! Plain threads, for systems on which they do not run in real time yet.

use super::ThreadSettings;

pub(crate) struct Workgroup;

impl Workgroup {
    pub(super) fn address(&self) -> u64 {
        0
    }
}

pub(crate) struct RealtimeThread;

impl RealtimeThread {
    pub(crate) fn new(_settings: &ThreadSettings) -> Result<Self, String> {
        Ok(Self)
    }

    pub(crate) fn update(&mut self, _settings: &ThreadSettings) {}
}

/// Half of what the system can run at once: most processors count each core twice.
pub(crate) fn recommended_threads(_workgroup: Option<&Workgroup>) -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2))
}

pub(crate) fn lower_thread_priority() {}
