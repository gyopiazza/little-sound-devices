//! How much of the available time rendering takes.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// Render times of the blocks since the last [`Self::take`]. Written by the audio thread only.
#[derive(Debug, Default)]
pub struct AudioLoad {
    render_ns: AtomicU64,
    available_ns: AtomicU64,
    /// Highest share of a single block, as the bits of an `f32`.
    peak: AtomicU32,
}

/// Shares of the time that is available: at `1.0` or more, the audio drops out.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LoadSnapshot {
    pub average: f32,
    pub peak: f32,
}

impl AudioLoad {
    /// Audio thread: a block took `render` and plays for `available`.
    #[inline]
    pub fn record(&self, render: Duration, available: Duration) {
        let (render, available) = (render.as_nanos() as u64, available.as_nanos() as u64);
        if available == 0 {
            return;
        }
        self.render_ns.fetch_add(render, Ordering::Relaxed);
        self.available_ns.fetch_add(available, Ordering::Relaxed);
        // Shares are never negative, and the bits of such floats are in the order of their values.
        let share = render as f32 / available as f32;
        self.peak.fetch_max(share.to_bits(), Ordering::Relaxed);
    }

    /// The load since the last call.
    pub fn take(&self) -> LoadSnapshot {
        let render = self.render_ns.swap(0, Ordering::Relaxed);
        let available = self.available_ns.swap(0, Ordering::Relaxed);
        LoadSnapshot {
            average: render as f32 / available.max(1) as f32,
            peak: f32::from_bits(self.peak.swap(0, Ordering::Relaxed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_average_and_peak_since_the_last_time() {
        let load = AudioLoad::default();
        let ms = Duration::from_millis;
        load.record(ms(1), ms(10));
        load.record(ms(5), ms(10));
        load.record(ms(0), ms(10));
        assert_eq!(load.take(), LoadSnapshot { average: 0.2, peak: 0.5 });
        assert_eq!(load.take(), LoadSnapshot::default());
    }
}
