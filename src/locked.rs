//! Slices the user locked to a lane.
//!
//! Locking a selected slice pins that lane to the slice's exact frame range
//! (`start..end`) and normalization gain, so moving Sensitivity, Position, or
//! Shift does not change that lane's slice. Unlocking lets the generator pick
//! a slice for that lane again as normal. Importing another sound clears all
//! locks.
//!
//! The audio thread parses this on change. Parsing does not allocate.

use crate::features::SliceInfo;
use crate::score::{LANES, Lane};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LockedSlice {
    pub start: usize,
    pub end: usize,
    pub norm_gain: f32,
}

impl LockedSlice {
    pub fn overlaps(&self, start: usize, end: usize) -> bool {
        self.start < end && start < self.end
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Locked {
    lanes: [Option<LockedSlice>; LANES],
}

impl Locked {
    /// Comma-separated `lane:start:end:norm_gain` tokens. Invalid tokens are skipped.
    pub fn from_persist(text: &str) -> Self {
        let mut locked = Self::default();
        for token in text.split(',') {
            let mut parts = token.trim().split(':');
            let (Some(lane), Some(start), Some(end), Some(gain)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if parts.next().is_some() {
                continue;
            }
            let (Ok(lane), Ok(start), Ok(end), Ok(norm_gain)) = (
                lane.parse::<usize>(),
                start.parse::<usize>(),
                end.parse::<usize>(),
                gain.parse::<f32>(),
            ) else {
                continue;
            };
            if lane < LANES && end > start && norm_gain.is_finite() && norm_gain > 0.0 {
                locked.lanes[lane] = Some(LockedSlice {
                    start,
                    end,
                    norm_gain,
                });
            }
        }
        locked
    }

    pub fn to_persist(&self) -> String {
        let mut text = String::new();
        for (index, slot) in self.lanes.iter().enumerate() {
            let Some(slice) = slot else {
                continue;
            };
            if !text.is_empty() {
                text.push(',');
            }
            text.push_str(&format!(
                "{index}:{}:{}:{}",
                slice.start, slice.end, slice.norm_gain
            ));
        }
        text
    }

    pub fn get(&self, lane: Lane) -> Option<LockedSlice> {
        self.lanes[lane.index()]
    }

    pub fn is_locked(&self, lane: Lane) -> bool {
        self.lanes[lane.index()].is_some()
    }

    pub fn any(&self) -> bool {
        self.lanes.iter().any(Option::is_some)
    }

    pub fn clear(&mut self) {
        self.lanes = [None; LANES];
    }

    pub fn lock(&mut self, lane: Lane, slice: LockedSlice) {
        if slice.end > slice.start {
            self.lanes[lane.index()] = Some(slice);
        }
    }

    pub fn unlock(&mut self, lane: Lane) {
        self.lanes[lane.index()] = None;
    }

    pub fn toggle(&mut self, lane: Lane, slice: LockedSlice) {
        if self.is_locked(lane) {
            self.unlock(lane);
        } else {
            self.lock(lane, slice);
        }
    }

    /// Returns the lane locked to this exact range, if any.
    pub fn lane_at(&self, start: usize, end: usize) -> Option<Lane> {
        Lane::ALL.into_iter().find(|&lane| {
            self.lanes[lane.index()]
                .is_some_and(|locked| locked.start == start && locked.end == end)
        })
    }

    /// Bit `i` is set when slice `i` overlaps any locked slice.
    pub fn overlap_mask(&self, slices: &[SliceInfo]) -> u64 {
        if !self.any() {
            return 0;
        }
        let mut mask = 0u64;
        for (index, slice) in slices.iter().take(crate::features::MAX_SLICES).enumerate() {
            if self
                .lanes
                .iter()
                .flatten()
                .any(|locked| locked.overlaps(slice.start, slice.end))
            {
                mask |= 1 << index;
            }
        }
        mask
    }
}

/// Builds the displayed slice list, keeping every locked slice's exact
/// boundaries intact even when Sensitivity reslices the surrounding audio.
pub fn effective_slices(slices: &[SliceInfo], locked: &Locked) -> Vec<SliceInfo> {
    if !locked.any() {
        return slices.to_vec();
    }

    let mut locks: Vec<LockedSlice> = Vec::with_capacity(LANES);
    for lane in Lane::ALL {
        if let Some(lock) = locked.get(lane)
            && !locks
                .iter()
                .any(|existing| existing.start == lock.start && existing.end == lock.end)
        {
            locks.push(lock);
        }
    }
    locks.sort_by_key(|lock| lock.start);

    let mut out = Vec::with_capacity(slices.len() + locks.len());
    for &slice in slices {
        let mut cursor = slice.start;
        for lock in &locks {
            if lock.end <= cursor {
                continue;
            }
            if lock.start >= slice.end {
                break;
            }
            if lock.start > cursor {
                out.push(SliceInfo {
                    start: cursor,
                    end: lock.start,
                    ..slice
                });
            }
            cursor = cursor.max(lock.end);
            if cursor >= slice.end {
                break;
            }
        }
        if cursor < slice.end {
            out.push(SliceInfo {
                start: cursor,
                end: slice.end,
                ..slice
            });
        }
    }

    for lock in locks {
        out.push(SliceInfo {
            start: lock.start,
            end: lock.end,
            brightness: 0.0,
            punch: 0.0,
            norm_gain: lock.norm_gain,
            rms: 0.0,
            transient: 0.5,
            low_ratio: 0.0,
            mid_ratio: 0.0,
            high_ratio: 0.0,
            seconds: 0.0,
            attack: 0.0,
        });
    }

    out.sort_by_key(|slice| (slice.start, slice.end));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slice(start: usize, end: usize) -> SliceInfo {
        SliceInfo {
            start,
            end,
            brightness: 0.0,
            punch: 0.0,
            norm_gain: 1.0,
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
    fn toggle_locks_and_unlocks_a_lane() {
        let mut locked = Locked::default();
        let s = LockedSlice {
            start: 100,
            end: 500,
            norm_gain: 1.2,
        };
        locked.toggle(Lane::Low, s);
        assert_eq!(locked.get(Lane::Low), Some(s));
        assert_eq!(locked.lane_at(100, 500), Some(Lane::Low));
        locked.toggle(Lane::Low, s);
        assert_eq!(locked.get(Lane::Low), None);
        assert_eq!(locked.lane_at(100, 500), None);
    }

    #[test]
    fn persist_round_trips_and_skips_noise() {
        let mut locked = Locked::default();
        locked.lock(
            Lane::Low,
            LockedSlice {
                start: 100,
                end: 400,
                norm_gain: 1.25,
            },
        );
        locked.lock(
            Lane::High,
            LockedSlice {
                start: 900,
                end: 1200,
                norm_gain: 0.75,
            },
        );
        let text = locked.to_persist();
        assert_eq!(Locked::from_persist(&text), locked);
        assert_eq!(
            Locked::from_persist("0:100:400:1.25, bad, 9:0:10:1.0, 2:900:1200:0.75"),
            locked
        );
        assert_eq!(Locked::from_persist(""), Locked::default());
    }

    #[test]
    fn effective_slices_preserves_locked_boundaries_across_reslicing() {
        let mut locked = Locked::default();
        locked.lock(
            Lane::Mid,
            LockedSlice {
                start: 200,
                end: 500,
                norm_gain: 1.5,
            },
        );
        let bucket = [slice(0, 300), slice(300, 700), slice(700, 1000)];
        let merged = effective_slices(&bucket, &locked);
        let ranges: Vec<(usize, usize)> = merged.iter().map(|s| (s.start, s.end)).collect();
        assert_eq!(ranges, vec![(0, 200), (200, 500), (500, 700), (700, 1000)]);
        assert_eq!(merged[1].norm_gain, 1.5);
    }
}
