//! The waveform of what a device puts out, on its way from the audio thread to the screen.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::model::DeviceId;

/// Samples a scope shows: about two periods of a low note.
pub const SCOPE_FRAMES: usize = 1024;
/// How far back the scope looks for a place to start: more than one period of the lowest notes.
const SEARCH: usize = 1536;
/// Samples kept. More than are read, so that those that are read are not overwritten meanwhile.
const KEPT: usize = 8192;
/// A wave has to go this far below zero, as a share of its peak, to start again.
const DIP: f32 = 0.1;

/// The latest samples of one device. The audio thread writes and the main thread reads; neither
/// waits for the other.
struct ScopeBuffer {
    /// 0 while there is none.
    device: AtomicU64,
    /// Samples written so far.
    written: AtomicU64,
    /// Both channels in one, as the bits of `f32`s.
    samples: Box<[AtomicU32]>,
}

/// A buffer for every device a track can have.
pub struct Scopes(Vec<ScopeBuffer>);

impl Scopes {
    pub fn new(devices: usize) -> Self {
        let buffer = |_| ScopeBuffer {
            device: AtomicU64::new(0),
            written: AtomicU64::new(0),
            samples: (0..KEPT).map(|_| AtomicU32::new(0)).collect(),
        };
        Self((0..devices).map(buffer).collect())
    }

    /// Audio thread: `device`, the one at `index` in its chain, put these out. Only one thread may
    /// write for an index at a time.
    pub fn write(&self, index: usize, device: DeviceId, left: &[f32], right: &[f32]) {
        let Some(buffer) = self.0.get(index) else {
            return;
        };
        buffer.device.store(device.0, Ordering::Relaxed);
        let written = buffer.written.load(Ordering::Relaxed);
        for (i, (l, r)) in left.iter().zip(right).enumerate() {
            let at = (written as usize).wrapping_add(i) % KEPT;
            buffer.samples[at].store(((l + r) * 0.5).to_bits(), Ordering::Relaxed);
        }
        buffer.written.store(written + left.len().min(right.len()) as u64, Ordering::Release);
    }

    /// Main thread: put the latest wave of `device` in `wave`, starting where it goes up through
    /// zero, so that a steady sound stands still. Returns how many samples the device has put out
    /// so far, or `None` if it has not put out enough.
    pub fn read(&self, device: DeviceId, wave: &mut [f32; SCOPE_FRAMES]) -> Option<u64> {
        let is_it = |buffer: &&ScopeBuffer| buffer.device.load(Ordering::Relaxed) == device.0;
        let buffer = self.0.iter().find(is_it)?;
        let written = buffer.written.load(Ordering::Acquire);
        let first = written.checked_sub((SEARCH + SCOPE_FRAMES) as u64)?;
        let mut latest = [0.0; SEARCH + SCOPE_FRAMES];
        for (i, sample) in latest.iter_mut().enumerate() {
            let at = (first as usize).wrapping_add(i) % KEPT;
            let value = f32::from_bits(buffer.samples[at].load(Ordering::Relaxed));
            *sample = if value.is_finite() { value } else { 0.0 };
        }
        let start = wave_start(&latest);
        wave.copy_from_slice(&latest[start..start + SCOPE_FRAMES]);
        Some(written)
    }
}

/// The last place in the first [`SEARCH`] samples where a wave starts, or else the last of them.
fn wave_start(samples: &[f32]) -> usize {
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let mut start = SEARCH;
    let mut was_low = false;
    for (i, sample) in samples[..=SEARCH].iter().enumerate() {
        if *sample < -DIP * peak {
            was_low = true;
        } else if *sample >= 0.0 && was_low {
            was_low = false;
            start = i;
        }
    }
    start
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: DeviceId = DeviceId(7);

    fn sine(from: usize, frames: usize, period: f32) -> Vec<f32> {
        (from..from + frames).map(|i| (i as f32 / period * std::f32::consts::TAU).sin()).collect()
    }

    #[test]
    fn a_steady_wave_stands_still() {
        let scopes = Scopes::new(2);
        let mut wave = [0.0; SCOPE_FRAMES];
        assert_eq!(scopes.read(DEVICE, &mut wave), None);
        let mut first: Option<[f32; SCOPE_FRAMES]> = None;
        let mut played = 0;
        for block in [512, 4096, 300, 7, 1024, 511, 64] {
            let samples = sine(played, block, 200.0);
            scopes.write(1, DEVICE, &samples, &samples);
            played += block;
            if played < SEARCH + SCOPE_FRAMES {
                assert_eq!(scopes.read(DEVICE, &mut wave), None);
                continue;
            }
            assert_eq!(scopes.read(DEVICE, &mut wave), Some(played as u64));
            assert!(wave[0].abs() < 0.05 && wave[50] > 0.99, "{} {}", wave[0], wave[50]);
            let first = *first.get_or_insert(wave);
            assert!(first.iter().zip(&wave).all(|(a, b)| (a - b).abs() < 0.05));
        }
        assert_eq!(scopes.read(DeviceId(8), &mut wave), None);
    }

    #[test]
    fn shows_both_channels_and_survives_garbage() {
        let scopes = Scopes::new(1);
        let mut wave = [1.0; SCOPE_FRAMES];
        scopes.write(0, DEVICE, &[0.5; 3000], &[0.1; 3000]);
        assert!(scopes.read(DEVICE, &mut wave).is_some());
        assert!(wave.iter().all(|s| (s - 0.3).abs() < 1e-6));
        scopes.write(0, DEVICE, &[f32::NAN; 3000], &[0.1; 3000]);
        assert!(scopes.read(DEVICE, &mut wave).is_some());
        assert_eq!(wave, [0.0; SCOPE_FRAMES]);
        scopes.write(5, DEVICE, &[0.5], &[0.1]);
    }
}
