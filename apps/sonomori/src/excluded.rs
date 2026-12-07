//! Slices the user took out of the pick.
//!
//! A slice is remembered by its start frame, not its index, so it keeps its
//! mark while the sensitivity moves and gets it back when the same onset
//! returns. Importing another sound clears the list.
//!
//! The audio thread parses this on change. Parsing does not allocate.

use crate::features::{MAX_SLICES, SliceInfo};

/// Starts remembered across every sensitivity. The oldest falls off past this.
const CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Excluded {
    starts: [usize; CAPACITY],
    len: usize,
}

impl Default for Excluded {
    fn default() -> Self {
        Self {
            starts: [0; CAPACITY],
            len: 0,
        }
    }
}

impl Excluded {
    /// Comma-separated start frames. A token that is not a number is skipped.
    pub fn from_persist(text: &str) -> Self {
        let mut excluded = Self::default();
        for token in text.split(',') {
            if let Ok(start) = token.trim().parse::<usize>()
                && !excluded.contains(start)
            {
                excluded.push(start);
            }
        }
        excluded
    }

    pub fn to_persist(&self) -> String {
        let mut text = String::new();
        for (index, start) in self.starts[..self.len].iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str(&start.to_string());
        }
        text
    }

    pub fn contains(&self, start: usize) -> bool {
        self.starts[..self.len].contains(&start)
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Exclude the slice that starts at `start`, or restore it if it is out.
    pub fn toggle(&mut self, start: usize) {
        if let Some(at) = self.starts[..self.len].iter().position(|&s| s == start) {
            self.starts.copy_within(at + 1..self.len, at);
            self.len -= 1;
        } else {
            self.push(start);
        }
    }

    fn push(&mut self, start: usize) {
        if self.len == CAPACITY {
            self.starts.copy_within(1.., 0);
            self.len -= 1;
        }
        self.starts[self.len] = start;
        self.len += 1;
    }

    /// Bit `i` is set when slice `i` is excluded. Only the slices the
    /// generator can pick are counted.
    pub fn mask(&self, slices: &[SliceInfo]) -> u64 {
        if self.len == 0 {
            return 0;
        }
        let mut mask = 0u64;
        for (index, slice) in slices.iter().take(MAX_SLICES).enumerate() {
            if self.contains(slice.start) {
                mask |= 1 << index;
            }
        }
        mask
    }
}

/// Bits for the first `count` pickable slices.
pub fn pickable(count: usize) -> u64 {
    let count = count.min(MAX_SLICES);
    if count >= 64 { u64::MAX } else { (1u64 << count) - 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slice_at(start: usize) -> SliceInfo {
        SliceInfo {
            start,
            end: start + 10,
            brightness: 0.0,
            punch: 0.0,
            norm_gain: 1.0,
            lufs: -14.0,
            rms: 0.0,
            transient: 0.5,
            low_ratio: 0.0,
            mid_ratio: 0.0,
            high_ratio: 0.0,
            seconds: 0.0,
            attack: 0.0,
        }
    }

    #[test]
    fn a_toggle_excludes_then_restores() {
        let mut excluded = Excluded::default();
        excluded.toggle(300);
        excluded.toggle(100);
        assert!(excluded.contains(300) && excluded.contains(100));
        excluded.toggle(300);
        assert!(!excluded.contains(300));
        assert!(excluded.contains(100));
    }

    #[test]
    fn persist_round_trips_and_skips_noise() {
        let mut excluded = Excluded::default();
        excluded.toggle(48_000);
        excluded.toggle(12);
        assert_eq!(excluded.to_persist(), "48000,12");
        assert_eq!(Excluded::from_persist(&excluded.to_persist()), excluded);
        assert_eq!(
            Excluded::from_persist("7, x,7,,9"),
            Excluded::from_persist("7,9")
        );
        assert_eq!(Excluded::from_persist(""), Excluded::default());
    }

    #[test]
    fn the_mask_follows_the_start_not_the_index() {
        let excluded = Excluded::from_persist("200");
        let coarse = [slice_at(0), slice_at(200)];
        let fine = [slice_at(0), slice_at(100), slice_at(200)];
        assert_eq!(excluded.mask(&coarse), 0b10);
        assert_eq!(excluded.mask(&fine), 0b100);
    }

    #[test]
    fn the_oldest_start_falls_off_when_full() {
        let mut excluded = Excluded::default();
        for start in 0..=CAPACITY {
            excluded.toggle(start);
        }
        assert!(!excluded.contains(0));
        assert!(excluded.contains(CAPACITY));
    }

    #[test]
    fn pickable_covers_the_generator_limit() {
        assert_eq!(pickable(0), 0);
        assert_eq!(pickable(3), 0b111);
        assert_eq!(pickable(1000).count_ones() as usize, MAX_SLICES);
    }
}
