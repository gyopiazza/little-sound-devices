//! Global allocator that gives big blocks back to macOS as soon as they are freed.
//!
//! The system allocator keeps freed blocks of any size for reuse, and they go on counting as memory
//! the app uses until the whole system runs short. For a DAW that is every audio file, warp render
//! and waveform tile ever let go. Blocks of [`BIG`] bytes and more therefore get their own mapping;
//! everything smaller goes to the system allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr::{self, NonNull};

/// Smallest block with its own mapping. Mapping costs a few microseconds, so blocks that are
/// allocated often must stay below it.
const BIG: usize = 64 * 1024;
/// Mappings are aligned to at least this on every Mac.
const PAGE: usize = 4096;
/// Shown as "Memory Tag 240" by `footprint` and `vmmap`, to tell our big blocks from others.
const VM_TAG: i32 = 240 << 24;

pub struct ReturningAllocator;

const fn is_big(size: usize, align: usize) -> bool {
    size >= BIG && align <= PAGE
}

fn map(size: usize) -> *mut u8 {
    let access = libc::PROT_READ | libc::PROT_WRITE;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
    // SAFETY: a new anonymous mapping does not touch existing memory.
    let block = unsafe { libc::mmap(ptr::null_mut(), size, access, flags, VM_TAG, 0) };
    if block == libc::MAP_FAILED { ptr::null_mut() } else { block.cast() }
}

// SAFETY: whether a block has its own mapping depends only on its layout, which the caller passes
// back unchanged, so each block is resized and freed by the allocator that made it. Mappings are
// page-aligned, zeroed and at least as large as asked for.
unsafe impl GlobalAlloc for ReturningAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_big(layout.size(), layout.align()) {
            map(layout.size())
        } else {
            unsafe { System.alloc(layout) }
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_big(layout.size(), layout.align()) {
            map(layout.size())
        } else {
            unsafe { System.alloc_zeroed(layout) }
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if is_big(layout.size(), layout.align()) {
            unsafe { libc::munmap(block.cast(), layout.size()) };
        } else {
            unsafe { System.dealloc(block, layout) }
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if !is_big(layout.size(), layout.align()) && !is_big(new_size, layout.align()) {
            return unsafe { System.realloc(block, layout, new_size) };
        }
        // SAFETY: the caller guarantees that `new_size` is valid for this alignment.
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        let Some(new_block) = NonNull::new(unsafe { self.alloc(new_layout) }) else {
            return ptr::null_mut();
        };
        unsafe {
            ptr::copy_nonoverlapping(block, new_block.as_ptr(), layout.size().min(new_size));
            self.dealloc(block, layout);
        }
        new_block.as_ptr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_keep_their_content_across_the_size_limit() {
        let content: Vec<u8> = (0..BIG * 3).map(|i| (i % 251) as u8).collect();
        let mut bytes: Vec<u8> = Vec::new();
        for chunk in content.chunks(1000) {
            bytes.extend_from_slice(chunk);
        }
        assert_eq!(bytes, content);
        for len in [BIG * 2, BIG, BIG - 1, 10] {
            bytes.truncate(len);
            bytes.shrink_to_fit();
            assert_eq!(bytes, content[..len]);
        }
    }

    #[test]
    fn big_blocks_are_zeroed_and_aligned() {
        for size in [BIG - 1, BIG, BIG + 1, BIG * 10] {
            let zeroed = vec![0u64; size.div_ceil(8)];
            assert!(zeroed.iter().all(|&x| x == 0));
        }
        for align in [8, PAGE, PAGE * 16] {
            let layout = Layout::from_size_align(BIG, align).unwrap();
            unsafe {
                let block = ReturningAllocator.alloc(layout);
                assert!(!block.is_null() && block as usize % align == 0);
                ReturningAllocator.dealloc(block, layout);
            }
        }
    }
}
