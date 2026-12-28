//! Access to the tracks and their buffers from several threads at once.
//!
//! While a block renders, each task has what belongs to its track or return to itself, and reads
//! from tracks that are done. The compiler cannot see that, because it follows from the
//! [`TaskGraph`](crate::workers::TaskGraph): whenever one task touches what another one writes,
//! `rebuild_routing_plan` made one of them wait for the other.

use std::marker::PhantomData;

use super::{FlatBusSlab, StereoMut, StereoSlab};

/// A slice of which different threads borrow different elements.
pub(super) struct Cells<'a, T> {
    first: *mut T,
    len: usize,
    borrowed: PhantomData<&'a mut [T]>,
}

// SAFETY: hands out an element mutably to one thread at a time, for which `Send` is enough. Those
// that several threads read at once are tracks and their MIDI: the devices of tracks, which are not
// `Sync`, can only be used through a mutable reference.
unsafe impl<T: Send> Sync for Cells<'_, T> {}
unsafe impl<T: Send> Send for Cells<'_, T> {}

impl<'a, T> Cells<'a, T> {
    pub(super) fn new(items: &'a mut [T]) -> Self {
        Self {
            first: items.as_mut_ptr(),
            len: items.len(),
            borrowed: PhantomData,
        }
    }

    /// # Safety
    /// No other task that may run now writes to this element.
    #[inline]
    pub(super) unsafe fn get(&self, index: usize) -> &T {
        assert!(index < self.len);
        unsafe { &*self.first.add(index) }
    }

    /// # Safety
    /// No other task that may run now uses this element.
    #[inline]
    #[allow(clippy::mut_from_ref)]
    pub(super) unsafe fn get_mut(&self, index: usize) -> &mut T {
        assert!(index < self.len);
        unsafe { &mut *self.first.add(index) }
    }
}

struct SlabCells<'a> {
    samples: Cells<'a, f32>,
    stride: usize,
}

impl<'a> SlabCells<'a> {
    fn new(slab: &'a mut FlatBusSlab) -> Self {
        Self {
            stride: slab.stride,
            samples: Cells::new(&mut slab.data),
        }
    }

    #[inline]
    fn start(&self, index: usize, frames: usize) -> *mut f32 {
        let start = index * self.stride;
        assert!(frames <= self.stride && start + frames <= self.samples.len);
        // SAFETY: just checked to be inside.
        unsafe { self.samples.first.add(start) }
    }
}

/// The stereo buffers of a [`StereoSlab`].
pub(super) struct StereoCells<'a> {
    left: SlabCells<'a>,
    right: SlabCells<'a>,
}

impl<'a> StereoCells<'a> {
    pub(super) fn new(slab: &'a mut StereoSlab) -> Self {
        Self {
            left: SlabCells::new(&mut slab.left),
            right: SlabCells::new(&mut slab.right),
        }
    }

    /// # Safety
    /// No other task that may run now writes to this buffer.
    #[inline]
    pub(super) unsafe fn get(&self, index: usize, frames: usize) -> (&[f32], &[f32]) {
        unsafe {
            (
                std::slice::from_raw_parts(self.left.start(index, frames), frames),
                std::slice::from_raw_parts(self.right.start(index, frames), frames),
            )
        }
    }

    /// # Safety
    /// No other task that may run now uses this buffer.
    #[inline]
    pub(super) unsafe fn get_mut(&self, index: usize, frames: usize) -> StereoMut<'_> {
        unsafe {
            StereoMut {
                left: std::slice::from_raw_parts_mut(self.left.start(index, frames), frames),
                right: std::slice::from_raw_parts_mut(self.right.start(index, frames), frames),
            }
        }
    }
}
