//! Buffers that tracks mix into, and the inputs and outputs of the audio device.

use super::*;

/// Single contiguous flat audio bus slab for `MAX_TRACKS` channels, replacing nested
/// `Vec<Vec<f32>>` (1,024 separate heap allocations -> 8 contiguous slabs).
pub(super) struct FlatBusSlab {
    pub(super) data: Vec<f32>,
    pub(super) stride: usize,
}

impl FlatBusSlab {
    pub(super) fn new(tracks: usize, block: usize) -> Self {
        Self {
            data: vec![0.0; tracks * block],
            stride: block,
        }
    }

    pub(super) fn resize(&mut self, tracks: usize, block: usize) {
        self.stride = block;
        self.data.resize(tracks * block, 0.0);
    }

    #[inline]
    pub(super) fn slice(&self, track_idx: usize, frames: usize) -> &[f32] {
        let base = track_idx * self.stride;
        &self.data[base..base + frames]
    }

    #[inline]
    pub(super) fn slice_mut(&mut self, track_idx: usize, frames: usize) -> &mut [f32] {
        let base = track_idx * self.stride;
        &mut self.data[base..base + frames]
    }
}

/// Pre-allocated hardware audio input slot with its own lock-free ring buffer and resampler.
pub(super) struct AudioInputSlot {
    pub(super) rx: Option<rtrb::Consumer<f32>>,
    pub(super) channels: usize,
    pub(super) sample_rate: u32,
    pub(super) buf: Vec<f32>,
    pub(super) raw_buf: Vec<f32>,
    pub(super) resample_phase: f64,
    pub(super) prev_frame: [f32; MAX_HW_CHANNELS],
}

impl AudioInputSlot {
    pub(super) fn new(block: usize, sample_rate: u32) -> Self {
        Self {
            rx: None,
            channels: 0,
            sample_rate: sample_rate.max(1),
            buf: vec![0.0; block * MAX_HW_CHANNELS],
            raw_buf: vec![0.0; block * MAX_HW_CHANNELS * 4],
            resample_phase: 0.0,
            prev_frame: [0.0; MAX_HW_CHANNELS],
        }
    }

    pub(super) fn resize(&mut self, block: usize) {
        self.buf.resize(block * MAX_HW_CHANNELS, 0.0);
        self.raw_buf.resize(block * MAX_HW_CHANNELS * 4, 0.0);
    }

    pub(super) fn drain_idle(&mut self) {
        if let Some(ref mut rx) = self.rx {
            let avail = rx.slots();
            if avail > 0 {
                if let Ok(chunk) = rx.read_chunk(avail) {
                    chunk.commit_all();
                }
            }
        }
    }

    pub(super) fn drain_and_resample(&mut self, frames: usize, out_sr: u32) {
        let Some(ref mut rx) = self.rx else {
            return;
        };
        let ext_in_ch = self.channels;
        if ext_in_ch == 0 {
            let avail = rx.slots();
            if avail > 0 {
                if let Ok(chunk) = rx.read_chunk(avail) {
                    chunk.commit_all();
                }
            }
            return;
        }
        let needed = (frames * ext_in_ch).min(self.buf.len());
        self.buf[..needed].fill(0.0);
        let in_sr = self.sample_rate.max(1);
        let out_sr = out_sr.max(1);
        if in_sr == out_sr {
            let to_read = needed.min(rx.slots());
            if to_read > 0 {
                if let Ok(chunk) = rx.read_chunk(to_read) {
                    let (first, second) = chunk.as_slices();
                    let n1 = first.len();
                    self.buf[..n1].copy_from_slice(first);
                    self.buf[n1..to_read].copy_from_slice(second);
                    chunk.commit_all();
                }
            }
        } else {
            let ratio = in_sr as f64 / out_sr as f64;
            let end_pos = self.resample_phase + frames as f64 * ratio;
            let raw_frames_needed =
                (end_pos.ceil() as usize + 1).min(self.raw_buf.len() / ext_in_ch);
            let raw_samples = raw_frames_needed * ext_in_ch;
            let to_read = raw_samples.min(rx.slots());
            if to_read > 0 {
                if let Ok(chunk) = rx.read_chunk(to_read) {
                    let (first, second) = chunk.as_slices();
                    let n1 = first.len();
                    self.raw_buf[..n1].copy_from_slice(first);
                    self.raw_buf[n1..to_read].copy_from_slice(second);
                    chunk.commit_all();
                }
            }
            if to_read < raw_samples {
                self.raw_buf[to_read..raw_samples].fill(0.0);
            }
            let popped = to_read;
            let available_frames = popped / ext_in_ch;
            if available_frames > 0 {
                let mut phase = self.resample_phase;
                for out_i in 0..frames {
                    let idx = phase.floor() as isize;
                    let frac = (phase - idx as f64) as f32;
                    let out_base = out_i * ext_in_ch;
                    for c in 0..ext_in_ch {
                        let s0 = if idx <= 0 {
                            self.prev_frame[c]
                        } else {
                            let f0 = ((idx - 1) as usize).min(available_frames - 1);
                            self.raw_buf[f0 * ext_in_ch + c]
                        };
                        let f1 = (idx.max(0) as usize).min(available_frames - 1);
                        let s1 = self.raw_buf[f1 * ext_in_ch + c];
                        if out_base + c < self.buf.len() {
                            self.buf[out_base + c] = s0 + (s1 - s0) * frac;
                        }
                    }
                    phase += ratio;
                }
                let consumed = (phase.floor() as usize).min(available_frames);
                if consumed > 0 {
                    let last_base = (consumed - 1) * ext_in_ch;
                    for c in 0..ext_in_ch {
                        self.prev_frame[c] = self.raw_buf[last_base + c];
                    }
                }
                self.resample_phase = (phase - consumed as f64).max(0.0);
            }
        }
    }
}

pub(super) fn mix_ext_audio_in(
    ext_in: &[f32],
    in_channels: usize,
    channel: AudioChannel,
    out_l: &mut [f32],
    out_r: &mut [f32],
    frames: usize,
) {
    if in_channels == 0 {
        return;
    }
    match channel {
        AudioChannel::Stereo(first) => {
            let c0 = (first.saturating_sub(1) as usize).min(in_channels - 1);
            let c1 = (c0 + 1).min(in_channels - 1);
            for i in 0..frames {
                let base = i * in_channels;
                if base + c1 < ext_in.len() {
                    out_l[i] += ext_in[base + c0];
                    out_r[i] += ext_in[base + c1];
                }
            }
        }
        AudioChannel::Mono(ch) => {
            let c = (ch.saturating_sub(1) as usize).min(in_channels - 1);
            for i in 0..frames {
                let base = i * in_channels;
                if base + c < ext_in.len() {
                    let s = ext_in[base + c];
                    out_l[i] += s;
                    out_r[i] += s;
                }
            }
        }
    }
}

pub(super) fn add_to_hw_out(
    out_interleaved: &mut [f32],
    hw_channels: usize,
    channel: AudioChannel,
    in_l: &[f32],
    in_r: &[f32],
    frames: usize,
) {
    if hw_channels == 0 {
        return;
    }
    if hw_channels == 1 {
        for i in 0..frames {
            out_interleaved[i] += 0.5 * (in_l[i] + in_r[i]);
        }
        return;
    }
    match channel {
        AudioChannel::Stereo(first) => {
            let c0 = first.saturating_sub(1) as usize;
            let c1 = c0 + 1;
            if c1 < hw_channels {
                for i in 0..frames {
                    let base = i * hw_channels;
                    out_interleaved[base + c0] += in_l[i];
                    out_interleaved[base + c1] += in_r[i];
                }
            }
        }
        AudioChannel::Mono(ch) => {
            let c = ch.saturating_sub(1) as usize;
            if c < hw_channels {
                for i in 0..frames {
                    let base = i * hw_channels;
                    out_interleaved[base + c] += 0.5 * (in_l[i] + in_r[i]);
                }
            }
        }
    }
}
