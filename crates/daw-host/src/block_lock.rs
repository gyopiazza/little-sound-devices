//! Sharing a plugin between the main thread and the audio thread.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use daw_core::audio::{MidiBuffer, MidiEvent};
use parking_lot::{Mutex, MutexGuard};

/// Without a block for this long, no audio is running. Longer than any usual block.
const IDLE: Duration = Duration::from_millis(60);
/// How often to check whether the present block is done.
const POLL: Duration = Duration::from_micros(50);

/// How many MIDI events of skipped blocks are kept.
pub(crate) const MISSED_MIDI: usize = 256;

/// Keep the MIDI of a block the plugin could not be used in, so that no note hangs.
pub(crate) fn keep_midi(missed: &mut MidiBuffer, midi: &[MidiEvent]) {
    missed.is_mpe = true;
    for event in midi {
        missed.push(MidiEvent {
            sample_offset: 0,
            ..*event
        });
    }
}

/// A mutex the audio thread never waits for: it skips the block when the main thread is using
/// the plugin. The main thread therefore does quick work right after a block, when the audio
/// thread is not back for a while.
pub(crate) struct BlockLock<T> {
    value: Mutex<T>,
    created: Instant,
    /// When the last block ended, in nanoseconds since `created`; 0 before the first.
    last_block: AtomicU64,
}

impl<T> BlockLock<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: Mutex::new(value),
            created: Instant::now(),
            last_block: AtomicU64::new(0),
        }
    }

    /// For work that takes long anyway, like opening an editor.
    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        self.value.lock()
    }

    /// For callbacks from the system, which may arrive while this thread already holds the lock
    /// further up: gives up after waiting longer than a block takes.
    pub(crate) fn lock_unless_held(&self) -> Option<MutexGuard<'_, T>> {
        self.value.try_lock_for(IDLE)
    }

    /// Main thread: wait for the end of a block, if audio is running, and lock. Takes at most
    /// about as long as one block.
    pub(crate) fn lock_between_blocks(&self) -> MutexGuard<'_, T> {
        let seen = self.last_block.load(Ordering::Acquire);
        while seen != 0
            && self.last_block.load(Ordering::Acquire) == seen
            && self.now().saturating_sub(seen) < IDLE.as_nanos() as u64
        {
            std::thread::sleep(POLL);
        }
        self.value.lock()
    }

    /// Audio thread: use the plugin for one block, which ends when the guard is dropped. `None`
    /// if the main thread is using it.
    pub(crate) fn try_lock_for_block(&self) -> Option<BlockGuard<'_, T>> {
        let value = self.value.try_lock();
        if value.is_none() {
            self.end_block();
        }
        value.map(|value| BlockGuard { value, lock: self })
    }

    fn end_block(&self) {
        self.last_block.store(self.now().max(1), Ordering::Release);
    }

    fn now(&self) -> u64 {
        self.created.elapsed().as_nanos() as u64
    }
}

pub(crate) struct BlockGuard<'a, T> {
    value: MutexGuard<'a, T>,
    lock: &'a BlockLock<T>,
}

impl<T> Deref for BlockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for BlockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

impl<T> Drop for BlockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.end_block();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn the_main_thread_waits_for_the_end_of_a_block_only_while_audio_runs() {
        let lock = BlockLock::new(0);
        *lock.lock_between_blocks() += 1; // Never processed: must not hang.
        assert_eq!(lock.try_lock_for_block().as_deref(), Some(&1));

        let second_block = AtomicBool::new(false);
        std::thread::scope(|s| {
            let waiting = s.spawn(|| {
                let _value = lock.lock_between_blocks();
                second_block.load(Ordering::SeqCst)
            });
            std::thread::sleep(Duration::from_millis(5));
            let block = lock.try_lock_for_block();
            second_block.store(true, Ordering::SeqCst);
            drop(block);
            assert!(waiting.join().unwrap(), "locked in the middle of a block period");
        });

        // Audio has stopped.
        let asked = Instant::now();
        drop(lock.lock_between_blocks());
        assert!(asked.elapsed() < IDLE * 10);
    }

    #[test]
    fn the_audio_thread_never_waits() {
        let lock = BlockLock::new(());
        let _busy = lock.lock();
        assert!(lock.try_lock_for_block().is_none());
    }
}
