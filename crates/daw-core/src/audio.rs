//! Zero-cost audio and MIDI primitives + backend traits.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::expression::SLIDE_CC;
use crate::time::{DEFAULT_BEATS_PER_BAR, DEFAULT_BPM, DEFAULT_SAMPLE_RATE, samples_to_beats};

static NEXT_AUDIO_BUFFER_ID: AtomicU64 = AtomicU64::new(1);

/// Frames per waveform overview peak bucket (legacy / default level).
pub const PEAK_BLOCK_SIZE: usize = 256;

/// Power-of-4 mipmap block sizes (in audio frames) for O(1) LOD waveform queries.
///
/// - Spans `< 64` frames query raw PCM directly (at most 63 frames per pixel).
/// - Larger spans select the coarsest level with `block_size <= span`, scanning
///   at most ~4–5 buckets per pixel regardless of zoom level or file duration.
pub const WAVEFORM_PYRAMID_BLOCKS: [usize; 5] = [64, 256, 1024, 4096, 16384];

/// Multi-resolution min/max peak pyramid built once at audio load time.
#[derive(Debug, Clone)]
pub struct WaveformPyramid {
    pub levels: [Box<[(f32, f32)]>; 5],
}

impl WaveformPyramid {
    /// Build all 5 mipmap levels in a single pass over raw PCM followed by
    /// hierarchical 4-to-1 reductions (~16% of raw stereo PCM memory total).
    pub fn build(left: &[f32], right: &[f32]) -> Self {
        let len = left.len().min(right.len());
        let left = &left[..len];
        let right = &right[..len];

        // Level 0: 64 frames/peak directly from mono-mixed stereo PCM.
        let b0 = WAVEFORM_PYRAMID_BLOCKS[0];
        let mut l0 = Vec::with_capacity(len.div_ceil(b0));
        let mut i = 0;
        while i < len {
            let end = (i + b0).min(len);
            let mut min_v = f32::INFINITY;
            let mut max_v = f32::NEG_INFINITY;
            for (&l, &r) in left[i..end].iter().zip(&right[i..end]) {
                let s = 0.5 * (l + r);
                if s < min_v {
                    min_v = s;
                }
                if s > max_v {
                    max_v = s;
                }
            }
            l0.push((min_v.min(0.0), max_v.max(0.0)));
            i = end;
        }
        let l0 = l0.into_boxed_slice();
        let l1 = Self::downsample_4x(&l0);
        let l2 = Self::downsample_4x(&l1);
        let l3 = Self::downsample_4x(&l2);
        let l4 = Self::downsample_4x(&l3);

        Self {
            levels: [l0, l1, l2, l3, l4],
        }
    }

    fn downsample_4x(src: &[(f32, f32)]) -> Box<[(f32, f32)]> {
        let mut out = Vec::with_capacity(src.len().div_ceil(4));
        let mut i = 0;
        while i < src.len() {
            let end = (i + 4).min(src.len());
            let mut min_v = src[i].0;
            let mut max_v = src[i].1;
            for &(mn, mx) in &src[i + 1..end] {
                if mn < min_v {
                    min_v = mn;
                }
                if mx > max_v {
                    max_v = mx;
                }
            }
            out.push((min_v, max_v));
            i = end;
        }
        out.into_boxed_slice()
    }

    /// Select the coarsest pyramid level index whose block size is `<= span_frames`.
    /// Returns `None` when `span_frames < WAVEFORM_PYRAMID_BLOCKS[0]` (caller should read raw PCM).
    #[inline]
    pub fn select_level(span_frames: usize) -> Option<usize> {
        if span_frames < WAVEFORM_PYRAMID_BLOCKS[0] {
            return None;
        }
        let log2 = (usize::BITS - 1 - span_frames.leading_zeros()) as usize;
        Some(((log2 - 6) / 2).min(4))
    }
}

/// Planar stereo (or mono-promoted-to-stereo) audio buffer with precomputed
/// multi-resolution waveform peak pyramid for zero-cost LOD UI rendering.
#[derive(Debug, Clone)]
pub struct AudioBuffer {
    /// Process-unique monotonic ID for ABA-safe waveform tile caching.
    pub id: u64,
    pub sample_rate: u32,
    pub left: Box<[f32]>,
    pub right: Box<[f32]>,
    /// Multi-resolution LOD peak pyramid (block sizes 64, 256, 1024, 4096, 16384).
    pub pyramid: WaveformPyramid,
    /// Differs between versions of the same file. 0 for audio that was not read from one.
    pub file_version: u64,
}

impl AudioBuffer {
    pub fn from_stereo(sample_rate: u32, left: Vec<f32>, right: Vec<f32>) -> Self {
        let id = NEXT_AUDIO_BUFFER_ID.fetch_add(1, Ordering::Relaxed);
        let pyramid = WaveformPyramid::build(&left, &right);
        Self {
            id,
            sample_rate,
            left: left.into_boxed_slice(),
            right: right.into_boxed_slice(),
            pyramid,
            file_version: 0,
        }
    }

    /// Downsampled min/max peak pairs (every `PEAK_BLOCK_SIZE` = 256 frames).
    #[inline]
    pub fn peaks(&self) -> &[(f32, f32)] {
        &self.pyramid.levels[1]
    }

    /// Remember which version of a file this is.
    pub fn with_file_version(mut self, version: u64) -> Self {
        self.file_version = version;
        self
    }

    #[inline]
    pub fn frame_count(&self) -> usize {
        self.left.len().min(self.right.len())
    }

    #[inline]
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frame_count() as f64 / self.sample_rate as f64
        }
    }

    /// Mono-mixed sample at `frame` (`0.5 * (L + R)`), or `0.0` if out of bounds.
    #[inline]
    pub fn sample_mono(&self, frame: usize) -> f32 {
        if frame < self.frame_count() {
            0.5 * (self.left[frame] + self.right[frame])
        } else {
            0.0
        }
    }

    /// Query the `(min, max)` mono-mixed amplitude over the frame range `[start_frame, end_frame)`.
    ///
    /// Automatically uses the coarsest [`WaveformPyramid`] level whose block size fits
    /// `end_frame - start_frame`, or raw PCM directly when the span is `< 64` frames.
    /// Runs in O(1) bounded work per pixel column at every zoom level.
    #[inline]
    pub fn query_min_max(&self, start_frame: usize, end_frame: usize) -> (f32, f32) {
        let total = self.frame_count();
        if total == 0 || start_frame >= total {
            return (0.0, 0.0);
        }
        let f0 = start_frame;
        let f1 = end_frame.clamp(f0 + 1, total);
        let span = f1 - f0;

        if let Some(level_idx) = WaveformPyramid::select_level(span) {
            let blk = WAVEFORM_PYRAMID_BLOCKS[level_idx];
            let level = &self.pyramid.levels[level_idx];
            if level.is_empty() {
                return (0.0, 0.0);
            }
            let b0 = (f0 / blk).min(level.len() - 1);
            let b1 = f1.div_ceil(blk).clamp(b0 + 1, level.len());
            let mut min_v = level[b0].0;
            let mut max_v = level[b0].1;
            for &(mn, mx) in &level[b0 + 1..b1] {
                if mn < min_v {
                    min_v = mn;
                }
                if mx > max_v {
                    max_v = mx;
                }
            }
            (min_v, max_v)
        } else {
            let s0 = 0.5 * (self.left[f0] + self.right[f0]);
            let mut min_v = s0;
            let mut max_v = s0;
            for (&l, &r) in self.left[f0 + 1..f1]
                .iter()
                .zip(&self.right[f0 + 1..f1])
            {
                let s = 0.5 * (l + r);
                if s < min_v {
                    min_v = s;
                }
                if s > max_v {
                    max_v = s;
                }
            }
            (min_v, max_v)
        }
    }
}

/// Lightweight real-time MIDI event (Copy, zero heap allocation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiEventKind {
    NoteOn { channel: u8, note: u8, velocity: u8 },
    NoteOff { channel: u8, note: u8, velocity: u8 },
    ControlChange { channel: u8, controller: u8, value: u8 },
    /// 14 bits, 8192 in the middle.
    PitchBend { channel: u8, value: u16 },
    ChannelPressure { channel: u8, value: u8 },
    PolyPressure { channel: u8, note: u8, value: u8 },
}

impl MidiEventKind {
    /// Read a channel message. A note-on without velocity is a note-off. `None` for messages the
    /// DAW does not use.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (&[status, data1], rest) = bytes.split_first_chunk()?;
        let (channel, data1) = (status & 0x0F, data1 & 0x7F);
        if status & 0xF0 == 0xD0 {
            return Some(Self::ChannelPressure { channel, value: data1 });
        }
        let data2 = rest.first()? & 0x7F;
        match status & 0xF0 {
            0x90 if data2 > 0 => Some(Self::NoteOn {
                channel,
                note: data1,
                velocity: data2,
            }),
            0x80 | 0x90 => Some(Self::NoteOff {
                channel,
                note: data1,
                velocity: data2,
            }),
            0xB0 => Some(Self::ControlChange {
                channel,
                controller: data1,
                value: data2,
            }),
            0xA0 => Some(Self::PolyPressure { channel, note: data1, value: data2 }),
            0xE0 => Some(Self::PitchBend {
                channel,
                value: u16::from(data2) << 7 | u16::from(data1),
            }),
            _ => None,
        }
    }

    /// Only the first [`byte_len`](Self::byte_len) bytes belong to the message.
    pub fn to_bytes(self) -> [u8; 3] {
        let (status, data1, data2) = match self {
            Self::NoteOn { note, velocity, .. } => (0x90, note, velocity),
            Self::NoteOff { note, velocity, .. } => (0x80, note, velocity),
            Self::ControlChange {
                controller, value, ..
            } => (0xB0, controller, value),
            Self::PolyPressure { note, value, .. } => (0xA0, note, value),
            Self::ChannelPressure { value, .. } => (0xD0, value, 0),
            Self::PitchBend { value, .. } => (0xE0, value as u8, (value >> 7) as u8),
        };
        [status | self.channel(), data1 & 0x7F, data2 & 0x7F]
    }

    pub fn byte_len(self) -> usize {
        if matches!(self, Self::ChannelPressure { .. }) { 2 } else { 3 }
    }

    /// Whether this is expression, which gives way to notes when there is little room. Only MPE
    /// has slide: elsewhere, its controller is one like any other.
    pub fn is_expression(self, is_mpe: bool) -> bool {
        match self {
            Self::PitchBend { .. } | Self::ChannelPressure { .. } | Self::PolyPressure { .. } => true,
            Self::ControlChange { controller, .. } => is_mpe && controller == SLIDE_CC,
            Self::NoteOn { .. } | Self::NoteOff { .. } => false,
        }
    }

    /// Channel, counted from 0.
    #[inline]
    pub fn channel(self) -> u8 {
        match self {
            Self::NoteOn { channel, .. }
            | Self::NoteOff { channel, .. }
            | Self::ControlChange { channel, .. }
            | Self::PitchBend { channel, .. }
            | Self::ChannelPressure { channel, .. }
            | Self::PolyPressure { channel, .. } => channel & 0x0F,
        }
    }

    #[inline]
    pub fn with_channel(mut self, new: u8) -> Self {
        match &mut self {
            Self::NoteOn { channel, .. }
            | Self::NoteOff { channel, .. }
            | Self::ControlChange { channel, .. }
            | Self::PitchBend { channel, .. }
            | Self::ChannelPressure { channel, .. }
            | Self::PolyPressure { channel, .. } => *channel = new & 0x0F,
        }
        self
    }
}

/// Sample-accurate MIDI event within the current audio block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiEvent {
    pub sample_offset: u32,
    pub kind: MidiEventKind,
}

/// Add `event` if there is room, without allocating. In a full list, it takes the place of the last
/// [expression](MidiEventKind::is_expression), unless it is some itself: that is hardly missed, but
/// without a note-off, the note hangs. Returns whether the event was added.
pub fn push_midi(events: &mut Vec<MidiEvent>, event: MidiEvent, is_mpe: bool) -> bool {
    if events.len() == events.capacity() {
        let last = events.iter().rposition(|e| e.kind.is_expression(is_mpe));
        let Some(last) = last.filter(|_| !event.kind.is_expression(is_mpe)) else {
            return false;
        };
        events.remove(last);
    }
    events.push(event);
    true
}

/// Order events by `key`, keeping the order of equal ones, without allocating. Fast for a list
/// that is almost sorted.
pub fn sort_midi<K: Ord>(events: &mut [MidiEvent], key: impl Fn(&MidiEvent) -> K) {
    for i in 1..events.len() {
        let event = events[i];
        let mut j = i;
        while j > 0 && key(&events[j - 1]) > key(&event) {
            events[j] = events[j - 1];
            j -= 1;
        }
        events[j] = event;
    }
}

/// Fixed-capacity, zero-allocation MIDI event output buffer for real-time audio processing.
///
/// Passed to [`AudioProcessor::process`] alongside `midi_in`:
/// - Audio effects and instruments that do not emit MIDI leave `midi_out` untouched
///   (`is_replaced() == false`), so the device chain forwards `midi_in` unchanged.
/// - MIDI effects (arpeggiators, chord generators, note filters) call [`mark_replaced`](Self::mark_replaced)
///   and/or [`push`](Self::push) to emit transformed MIDI events. Their output replaces
///   the MIDI stream for subsequent devices in the chain — even when 0 events are emitted
///   in a block (e.g., an arpeggiator holding a chord between steps).
#[derive(Debug, Clone)]
pub struct MidiBuffer {
    events: Vec<MidiEvent>,
    replaced: bool,
    /// Whether slide gives way to notes, see [`MidiEventKind::is_expression`].
    pub is_mpe: bool,
}

impl MidiBuffer {
    /// Allocate a fixed-capacity buffer on a non-RT thread.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            events: Vec::with_capacity(capacity),
            replaced: false,
            is_mpe: false,
        }
    }

    /// Clear events and reset the replaced flag (zero allocation).
    #[inline]
    pub fn clear(&mut self) {
        self.events.clear();
        self.replaced = false;
    }

    /// Mark that this processor owns/replaces the MIDI stream for this block,
    /// even if it emits zero events.
    #[inline]
    pub fn mark_replaced(&mut self) {
        self.replaced = true;
    }

    /// Append a MIDI event without allocating (see [`push_midi`] for a full buffer) and mark the buffer as replacing the incoming MIDI stream.
    #[inline]
    pub fn push(&mut self, event: MidiEvent) {
        self.replaced = true;
        push_midi(&mut self.events, event, self.is_mpe);
    }

    /// Whether the processor replaced the incoming MIDI stream this block.
    #[inline]
    pub fn is_replaced(&self) -> bool {
        self.replaced
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    #[inline]
    pub fn as_slice(&self) -> &[MidiEvent] {
        &self.events
    }

    /// Order events by `sample_offset`, see [`sort_midi`].
    #[inline]
    pub fn sort_by_offset(&mut self) {
        sort_midi(&mut self.events, |event| event.sample_offset);
    }

    /// O(1) swap of the underlying pre-allocated event vector with `other` (zero copy, zero alloc).
    #[inline]
    pub fn swap_events(&mut self, other: &mut Vec<MidiEvent>) {
        std::mem::swap(&mut self.events, other);
        self.replaced = false;
    }
}

/// Information about a host audio input or output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub host_name: String,
    pub default_sample_rate: u32,
    pub supported_sample_rates: Vec<u32>,
    pub channels: u16,
    pub is_default: bool,
}

/// User-selected audio stream configuration (output + optional input interface).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AudioConfig {
    /// Specific output audio interface name, or `None` for the OS default output interface.
    #[serde(default, alias = "device_name")]
    pub output_device_name: Option<String>,
    /// Specific input audio interface name, or `None` for the OS default input interface.
    #[serde(default)]
    pub input_device_name: Option<String>,
    /// Requested sample rate in Hz, or `None` for the interface's default sample rate.
    pub sample_rate: Option<u32>,
    /// Requested fixed buffer size in frames (e.g. 64..=2048), or `None` for interface default.
    pub buffer_size: Option<u32>,
}

/// User-selected MIDI port enablement configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MidiConfig {
    /// MIDI input port names explicitly disabled for Track input.
    /// All discovered MIDI input ports are enabled by default unless listed here.
    #[serde(default)]
    pub disabled_inputs: Vec<String>,
    /// MIDI output port names explicitly enabled for Track output.
    #[serde(default)]
    pub enabled_outputs: Vec<String>,
}

impl MidiConfig {
    #[inline]
    pub fn is_input_enabled(&self, port_name: &str) -> bool {
        !self.disabled_inputs.iter().any(|p| p == port_name)
    }

    pub fn set_input_enabled(&mut self, port_name: &str, enabled: bool) {
        if enabled {
            self.disabled_inputs.retain(|p| p != port_name);
        } else if !self.disabled_inputs.iter().any(|p| p == port_name) {
            self.disabled_inputs.push(port_name.to_string());
        }
    }

    #[inline]
    pub fn is_output_enabled(&self, port_name: &str) -> bool {
        self.enabled_outputs.iter().any(|p| p == port_name)
    }

    pub fn set_output_enabled(&mut self, port_name: &str, enabled: bool) {
        if enabled {
            if !self.enabled_outputs.iter().any(|p| p == port_name) {
                self.enabled_outputs.push(port_name.to_string());
            }
        } else {
            self.enabled_outputs.retain(|p| p != port_name);
        }
    }
}

/// What the transport does during a block. Beats are quarter notes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProcessContext {
    pub sample_rate: f64,
    /// Song position of the block's first sample.
    pub sample_position: u64,
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub is_playing: bool,
    /// Start and end of the loop, if it is on.
    pub loop_beats: Option<(f64, f64)>,
}

impl Default for ProcessContext {
    /// A stopped transport at the start of a new project.
    fn default() -> Self {
        Self {
            sample_rate: DEFAULT_SAMPLE_RATE as f64,
            sample_position: 0,
            bpm: DEFAULT_BPM,
            beats_per_bar: DEFAULT_BEATS_PER_BAR,
            is_playing: false,
            loop_beats: None,
        }
    }
}

impl ProcessContext {
    #[inline]
    pub fn position_beats(&self) -> f64 {
        samples_to_beats(self.sample_position, self.sample_rate, self.bpm)
    }

    #[inline]
    pub fn beats_to_secs(&self, beats: f64) -> f64 {
        beats * 60.0 / self.bpm.max(1.0)
    }

    /// Number of the present bar, counted from 0, and the beat it starts at.
    #[inline]
    pub fn bar(&self) -> (i32, f64) {
        let beats_per_bar = self.beats_per_bar.max(1) as f64;
        let bar = (self.position_beats() / beats_per_bar).floor();
        (bar as i32, bar * beats_per_bar)
    }
}

/// Zero-cost real-time audio processor trait implemented by hosted plugins
/// and built-in DSP devices.
///
/// Implementations MUST NOT allocate, lock mutexes, or perform I/O inside `process`.
pub trait AudioProcessor: Send {
    /// Prepare processor for playback at the given sample rate and maximum block size.
    fn prepare(&mut self, sample_rate: f64, max_block_size: usize);

    /// Process stereo audio in-place with sample-accurate MIDI input and an optional
    /// zero-allocation MIDI output buffer for MIDI effects / note generators.
    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi_in: &[MidiEvent],
        midi_out: &mut MidiBuffer,
        context: &ProcessContext,
    );

    /// Reset internal DSP state (delay lines, tails, active voices).
    fn reset(&mut self) {}

    /// Queue an automation value (normalized `0.0..=1.0`) for parameter `param_id`,
    /// applied at the start of the next `process` call.
    ///
    /// Called on the audio thread right before `process`: implementations MUST NOT
    /// allocate, lock, or block (store into a pre-allocated queue instead).
    fn set_parameter(&mut self, _param_id: u32, _normalized: f64) {}
}

/// Maximum parameter changes a hosted processor buffers between two `process` calls.
pub const MAX_QUEUED_PARAM_CHANGES: usize = 64;

/// Fixed-capacity, allocation-free queue of pending `(param_id, normalized)` changes
/// for `AudioProcessor::set_parameter` implementations. A newer value for an already
/// queued parameter replaces the older one.
#[derive(Debug, Clone, Copy)]
pub struct ParamChangeQueue {
    items: [(u32, f64); MAX_QUEUED_PARAM_CHANGES],
    len: usize,
}

impl Default for ParamChangeQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ParamChangeQueue {
    pub const fn new() -> Self {
        Self {
            items: [(0, 0.0); MAX_QUEUED_PARAM_CHANGES],
            len: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, param_id: u32, normalized: f64) {
        let v = if normalized.is_finite() {
            normalized.clamp(0.0, 1.0)
        } else {
            return;
        };
        if let Some(slot) = self.items[..self.len].iter_mut().find(|(id, _)| *id == param_id) {
            slot.1 = v;
        } else if self.len < MAX_QUEUED_PARAM_CHANGES {
            self.items[self.len] = (param_id, v);
            self.len += 1;
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn as_slice(&self) -> &[(u32, f64)] {
        &self.items[..self.len]
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_bytes_roundtrip_and_channels_change() {
        for event in [
            MidiEventKind::NoteOn { channel: 2, note: 60, velocity: 100 },
            MidiEventKind::NoteOff { channel: 0, note: 64, velocity: 0 },
            MidiEventKind::ControlChange { channel: 5, controller: 74, value: 127 },
            MidiEventKind::PitchBend { channel: 15, value: 8193 },
            MidiEventKind::ChannelPressure { channel: 1, value: 90 },
            MidiEventKind::PolyPressure { channel: 1, note: 60, value: 90 },
        ] {
            let bytes = &event.to_bytes()[..event.byte_len()];
            assert_eq!(MidiEventKind::from_bytes(bytes), Some(event));
            assert_eq!(MidiEventKind::from_bytes(&bytes[..bytes.len() - 1]), None);
            assert_eq!(event.with_channel(9).channel(), 9);
        }
        assert_eq!(
            MidiEventKind::from_bytes(&[0x90, 64, 0]),
            Some(MidiEventKind::NoteOff { channel: 0, note: 64, velocity: 0 })
        );
        assert_eq!(MidiEventKind::from_bytes(&[0xF8]), None);
        assert_eq!(MidiEventKind::from_bytes(&[0xC0, 1, 0]), None);
    }

    #[test]
    fn full_lists_drop_expression_before_notes() {
        let at = |sample_offset, kind| MidiEvent { sample_offset, kind };
        let on = at(0, MidiEventKind::NoteOn { channel: 1, note: 60, velocity: 100 });
        let bend = at(1, MidiEventKind::PitchBend { channel: 1, value: 0 });
        let slide = at(1, MidiEventKind::ControlChange { channel: 1, controller: 74, value: 0 });
        let off = at(2, MidiEventKind::NoteOff { channel: 1, note: 60, velocity: 0 });
        for (expression, is_mpe, gives_way) in
            [(bend, true, true), (bend, false, true), (slide, true, true), (slide, false, false)]
        {
            let mut events = Vec::with_capacity(2);
            let mut push = |event| push_midi(&mut events, event, is_mpe);
            assert!(push(on) && push(expression) && !push(expression));
            assert_eq!(push(off), gives_way);
            assert!(!push(off));
            assert_eq!(events, [on, if gives_way { off } else { expression }]);
        }
    }

    #[test]
    fn bars_follow_the_time_signature() {
        let context = ProcessContext {
            sample_position: 48_000 * 4, // Beat 8 at 120 BPM.
            beats_per_bar: 3,
            ..Default::default()
        };
        assert_eq!(context.position_beats(), 8.0);
        assert_eq!(context.bar(), (2, 6.0));
    }

    #[test]
    fn waveform_pyramid_selects_coarsest_fitting_level_and_preserves_extrema() {
        assert_eq!(WaveformPyramid::select_level(1), None);
        assert_eq!(WaveformPyramid::select_level(63), None);
        assert_eq!(WaveformPyramid::select_level(64), Some(0));
        assert_eq!(WaveformPyramid::select_level(255), Some(0));
        assert_eq!(WaveformPyramid::select_level(256), Some(1));
        assert_eq!(WaveformPyramid::select_level(1024), Some(2));
        assert_eq!(WaveformPyramid::select_level(4096), Some(3));
        assert_eq!(WaveformPyramid::select_level(16384), Some(4));
        assert_eq!(WaveformPyramid::select_level(500_000), Some(4));

        // 40_000 frames with known positive/negative spikes at specific offsets.
        let mut left = vec![0.0f32; 40_000];
        let mut right = vec![0.0f32; 40_000];
        left[100] = 0.8;
        right[100] = 0.8;
        left[5_000] = -0.9;
        right[5_000] = -0.9;
        left[30_000] = 0.95;
        right[30_000] = 0.95;

        let buf = AudioBuffer::from_stereo(48_000, left, right);
        assert_eq!(buf.peaks().len(), 40_000usize.div_ceil(PEAK_BLOCK_SIZE));
        assert_eq!(buf.pyramid.levels[4].len(), 40_000usize.div_ceil(16384));

        // Raw PCM query (< 64 frames)
        let (mn, mx) = buf.query_min_max(90, 110);
        assert!((mx - 0.8).abs() < 1e-5);
        assert!(mn <= 0.0);

        // Medium pyramid query (level 2 = 1024 frames)
        let (mn2, mx2) = buf.query_min_max(4_096, 6_144);
        assert!((mn2 + 0.9).abs() < 1e-5);
        assert!(mx2 >= 0.0);

        // Coarsest pyramid query (full buffer, level 4 = 16384 frames)
        let (mn_all, mx_all) = buf.query_min_max(0, 40_000);
        assert!((mn_all + 0.9).abs() < 1e-5);
        assert!((mx_all - 0.95).abs() < 1e-5);
    }
}
