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

    /// Have the system provide the memory now. It would otherwise do so when a track first writes
    /// to its buffer, which takes the audio thread longer than rendering the track.
    fn touch(&mut self) {
        // 4 KiB, the smallest memory page of any system.
        for sample in self.data.iter_mut().step_by(1024) {
            // SAFETY: a valid reference. Volatile, as writing zeros over zeros is optimized out.
            unsafe { std::ptr::write_volatile(sample, 0.0) };
        }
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

/// A stereo buffer for each track or return.
pub(super) struct StereoSlab {
    pub(super) left: FlatBusSlab,
    pub(super) right: FlatBusSlab,
}

impl StereoSlab {
    pub(super) fn new(tracks: usize, block: usize) -> Self {
        Self {
            left: FlatBusSlab::new(tracks, block),
            right: FlatBusSlab::new(tracks, block),
        }
    }

    pub(super) fn resize(&mut self, tracks: usize, block: usize) {
        self.left.resize(tracks, block);
        self.right.resize(tracks, block);
    }

    pub(super) fn touch(&mut self) {
        self.left.touch();
        self.right.touch();
    }

    #[inline]
    pub(super) fn get(&self, idx: usize, frames: usize) -> (&[f32], &[f32]) {
        (self.left.slice(idx, frames), self.right.slice(idx, frames))
    }

    #[inline]
    pub(super) fn of(&mut self, idx: usize, frames: usize) -> StereoMut<'_> {
        StereoMut {
            left: self.left.slice_mut(idx, frames),
            right: self.right.slice_mut(idx, frames),
        }
    }
}

/// One stereo buffer, as long as the block.
pub(super) struct StereoMut<'a> {
    pub(super) left: &'a mut [f32],
    pub(super) right: &'a mut [f32],
}

impl StereoMut<'_> {
    pub(super) fn clear(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
    }

    pub(super) fn add(&mut self, (left, right): (&[f32], &[f32])) {
        add(self.left, left);
        add(self.right, right);
    }

    pub(super) fn copy_from(&mut self, other: &StereoMut<'_>) {
        self.left.copy_from_slice(other.left);
        self.right.copy_from_slice(other.right);
    }

    /// Replace this with `other`, and leave `other` silent. Returns whether it was not before.
    pub(super) fn take(&mut self, mut other: StereoMut<'_>) -> bool {
        self.copy_from(&other);
        other.clear();
        self.left.iter().chain(self.right.iter()).any(|&s| s != 0.0)
    }
}

/// The buffers of all tracks. A track writes only to its own.
pub(super) struct TrackBuses {
    /// What the track plays: its input and clips, then the output of its devices, and in the end
    /// what the master and the returns get.
    pub(super) signal: StereoSlab,
    /// `Audio From`, before faders and devices.
    pub(super) input: StereoSlab,
    /// Taps for tracks that have this one as `Audio From`. `post_mixer` also is what a track
    /// gets that this one has as `Audio To`.
    pub(super) pre_fx: StereoSlab,
    pub(super) post_fx: StereoSlab,
    pub(super) post_mixer: StereoSlab,
    /// Sum of the tracks that have this one as `Audio To`.
    pub(super) in_bus: StereoSlab,
}

/// The buffers of one track.
pub(super) struct TrackAudio<'a> {
    pub(super) signal: StereoMut<'a>,
    pub(super) input: StereoMut<'a>,
    pub(super) pre_fx: StereoMut<'a>,
    pub(super) post_fx: StereoMut<'a>,
    pub(super) post_mixer: StereoMut<'a>,
    pub(super) in_bus: StereoMut<'a>,
}

impl TrackBuses {
    pub(super) fn new(block: usize) -> Self {
        let slab = || StereoSlab::new(MAX_TRACKS, block);
        // The others are used by few tracks, if any, and would take five times the memory.
        let mut signal = slab();
        signal.touch();
        Self {
            signal,
            input: slab(),
            pre_fx: slab(),
            post_fx: slab(),
            post_mixer: slab(),
            in_bus: slab(),
        }
    }

    pub(super) fn resize(&mut self, block: usize) {
        for slab in [
            &mut self.signal,
            &mut self.input,
            &mut self.pre_fx,
            &mut self.post_fx,
            &mut self.post_mixer,
            &mut self.in_bus,
        ] {
            slab.resize(MAX_TRACKS, block);
        }
        self.signal.touch();
    }

    pub(super) fn cells(&mut self) -> TrackBusCells<'_> {
        TrackBusCells {
            signal: StereoCells::new(&mut self.signal),
            input: StereoCells::new(&mut self.input),
            pre_fx: StereoCells::new(&mut self.pre_fx),
            post_fx: StereoCells::new(&mut self.post_fx),
            post_mixer: StereoCells::new(&mut self.post_mixer),
            in_bus: StereoCells::new(&mut self.in_bus),
        }
    }
}

/// [`TrackBuses`] while several threads render.
pub(super) struct TrackBusCells<'a> {
    pub(super) signal: StereoCells<'a>,
    pub(super) input: StereoCells<'a>,
    pub(super) pre_fx: StereoCells<'a>,
    pub(super) post_fx: StereoCells<'a>,
    pub(super) post_mixer: StereoCells<'a>,
    pub(super) in_bus: StereoCells<'a>,
}

impl TrackBusCells<'_> {
    /// # Safety
    /// No other task that may run now uses the buffers of this track.
    #[inline]
    pub(super) unsafe fn get_mut(&self, idx: usize, frames: usize) -> TrackAudio<'_> {
        unsafe {
            TrackAudio {
                signal: self.signal.get_mut(idx, frames),
                input: self.input.get_mut(idx, frames),
                pre_fx: self.pre_fx.get_mut(idx, frames),
                post_fx: self.post_fx.get_mut(idx, frames),
                post_mixer: self.post_mixer.get_mut(idx, frames),
                in_bus: self.in_bus.get_mut(idx, frames),
            }
        }
    }
}

/// The MIDI of a track during a block.
pub(super) struct TrackMidi {
    /// What the devices of the track get, and then what they put out.
    pub(super) events: Vec<MidiEvent>,
    /// What to record: everything but clips.
    pub(super) recorded: Vec<MidiEvent>,
    /// `MIDI From`.
    pub(super) incoming: Vec<MidiEvent>,
    /// From tracks that have this one as `MIDI To`.
    pub(super) routed: Vec<MidiEvent>,
    /// What other tracks get from this one.
    pub(super) last: Vec<MidiEvent>,
    /// Scratch space for the output of a device.
    pub(super) from_device: MidiBuffer,
}

impl TrackMidi {
    pub(super) fn new() -> Self {
        Self {
            events: Vec::with_capacity(MAX_MIDI_EVENTS),
            recorded: Vec::with_capacity(MAX_MIDI_EVENTS),
            incoming: Vec::with_capacity(MAX_MIDI_EVENTS),
            routed: Vec::with_capacity(MAX_MIDI_EVENTS),
            last: Vec::with_capacity(MAX_MIDI_EVENTS),
            from_device: MidiBuffer::with_capacity(MAX_MIDI_EVENTS),
        }
    }
}

#[inline]
pub(super) fn add(dst: &mut [f32], src: &[f32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += s;
    }
}

#[inline]
pub(super) fn add_scaled(dst: &mut [f32], src: &[f32], gain: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += s * gain;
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
