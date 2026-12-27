//! What the system has to know about threads that render audio.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use parking_lot::Mutex;

#[cfg(target_os = "macos")]
#[path = "realtime/macos.rs"]
mod platform;
#[cfg(not(target_os = "macos"))]
#[path = "realtime/other.rs"]
mod platform;

pub(crate) use platform::{
    RealtimeThread, Workgroup, lower_thread_priority, recommended_threads,
};

/// Until the first block tells how long it plays.
const DEFAULT_BLOCK_NS: u64 = 10_000_000;

/// Settings of the threads, which they apply themselves with [`RealtimeThread::update`].
pub(crate) struct ThreadSettings {
    block_ns: AtomicU64,
    /// Never gets shorter: a thread may still be in an old workgroup, and must not be the one to
    /// free it.
    workgroups: Mutex<Vec<Workgroup>>,
    /// Address of the last one, 0 for none.
    workgroup: AtomicU64,
}

impl Default for ThreadSettings {
    fn default() -> Self {
        Self {
            block_ns: AtomicU64::new(DEFAULT_BLOCK_NS),
            workgroups: Mutex::default(),
            workgroup: AtomicU64::new(0),
        }
    }
}

impl ThreadSettings {
    #[inline]
    pub(crate) fn set_block_time(&self, block_ns: u64) {
        self.block_ns.store(block_ns, Relaxed);
    }

    pub(crate) fn set_workgroup(&self, workgroup: Workgroup) {
        let mut workgroups = self.workgroups.lock();
        let address = workgroup.address();
        workgroups.push(workgroup);
        self.workgroup.store(address, std::sync::atomic::Ordering::Release);
    }
}

/// How the processor treats tiny numbers. Threads must agree on that, or the same plugin would
/// sound different, and take longer, depending on the thread it runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FloatMode(u64);

impl FloatMode {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn current() -> Self {
        let mode: u64;
        // SAFETY: only reads the register.
        unsafe { std::arch::asm!("mrs {}, fpcr", out(reg) mode, options(nomem, nostack)) };
        Self(mode)
    }

    /// Have this thread use it.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn apply(self) {
        if Self::current() != self {
            // SAFETY: the value was read from the same register of another thread, which runs the
            // same kind of code.
            unsafe { std::arch::asm!("msr fpcr, {}", in(reg) self.0, options(nomem, nostack)) };
        }
    }

    #[cfg(target_arch = "x86_64")]
    pub(crate) fn current() -> Self {
        let mut mode = 0u32;
        // SAFETY: stores the register to `mode`.
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut mode, options(nostack)) };
        // Without the flags for what happened in the calculations so far.
        Self((mode & !0x3F) as u64)
    }

    #[cfg(target_arch = "x86_64")]
    pub(crate) fn apply(self) {
        if Self::current() != self {
            let mode = self.0 as u32;
            // SAFETY: the value was read from the same register of another thread, which runs the
            // same kind of code.
            unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &mode, options(nostack)) };
        }
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    pub(crate) fn current() -> Self {
        Self(0)
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    pub(crate) fn apply(self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn threads_take_over_the_float_mode() {
        const FLUSH_TO_ZERO: u64 = 1 << 24;
        let half_of_tiny = || std::hint::black_box(f32::MIN_POSITIVE) * std::hint::black_box(0.5);
        std::thread::spawn(move || {
            let normal = FloatMode::current();
            assert!(half_of_tiny() > 0.0);
            FloatMode(normal.0 | FLUSH_TO_ZERO).apply();
            assert_eq!(half_of_tiny(), 0.0);
            normal.apply();
            assert!(half_of_tiny() > 0.0);
        })
        .join()
        .unwrap();
    }
}
