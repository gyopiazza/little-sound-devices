//! Memory the audio thread is done with, on its way to a thread that may free it.

use std::sync::Arc;

use daw_core::{
    AudioBuffer, AudioProcessor, AutomationLane, Clip, SendLevel, SetTrackRoutingPayload,
    SyncTracksPayload, TrackRuntimeState,
};

/// Heap-allocated objects retired by the audio thread and dropped on the UI thread.
/// Kept compact, so that the ring buffer stays cache-friendly.
pub enum RetiredResource {
    SyncPayload(Box<SyncTracksPayload>),
    TrackRouting(Box<SetTrackRoutingPayload>),
    Clips(Vec<Clip>),
    Sends(Vec<SendLevel>),
    Automation(Vec<AutomationLane>),
    Processor(Box<dyn AudioProcessor>),
    AudioInputRx(rtrb::Consumer<f32>),
    Preview(Arc<AudioBuffer>),
}

/// The audio thread's end of the queue.
pub struct RetireQueue(rtrb::Producer<RetiredResource>);

impl RetireQueue {
    pub fn new(tx: rtrb::Producer<RetiredResource>) -> Self {
        Self(tx)
    }

    /// Never frees anything here. If the UI thread has not emptied the queue for so long that it
    /// is full, the memory is lost instead: freeing it could make the audio drop out.
    #[inline]
    pub fn retire(&mut self, resource: RetiredResource) {
        if let Err(rtrb::PushError::Full(resource)) = self.0.push(resource) {
            std::mem::forget(resource);
        }
    }

    /// Retire the vectors of a track one by one, without allocating.
    #[inline]
    pub fn retire_track(&mut self, state: TrackRuntimeState) {
        if state.clips.capacity() > 0 {
            self.retire(RetiredResource::Clips(state.clips));
        }
        if state.sends.capacity() > 0 {
            self.retire(RetiredResource::Sends(state.sends));
        }
        if state.automation.capacity() > 0 {
            self.retire(RetiredResource::Automation(state.automation));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_freed_when_the_queue_is_full() {
        let (tx, mut rx) = rtrb::RingBuffer::new(1);
        let mut queue = RetireQueue::new(tx);
        let buffer = Arc::new(AudioBuffer::from_stereo(48_000, vec![0.0], vec![0.0]));
        for _ in 0..3 {
            queue.retire(RetiredResource::Preview(Arc::clone(&buffer)));
        }
        assert!(rx.pop().is_ok());
        assert!(rx.pop().is_err());
        assert_eq!(Arc::strong_count(&buffer), 3, "the two that did not fit are never freed");
    }

    #[test]
    fn retired_resource_stays_compact() {
        let size = std::mem::size_of::<RetiredResource>();
        assert!(size <= 40, "RetiredResource grew to {size} bytes; box large variants");
    }
}
