//! Zero-cost audio and MIDI primitives + backend traits.

use std::sync::Arc;

/// Planar stereo (or mono-promoted-to-stereo) audio buffer with precomputed
/// waveform overview peaks for zero-cost UI rendering.
#[derive(Debug, Clone)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub left: Arc<[f32]>,
    pub right: Arc<[f32]>,
    /// Downsampled min/max peak pairs (every `PEAK_BLOCK_SIZE` frames) for fast
    /// clip waveform rendering without scanning raw PCM on the UI thread.
    pub peaks: Arc<[(f32, f32)]>,
}

/// Frames per waveform overview peak bucket.
pub const PEAK_BLOCK_SIZE: usize = 256;

impl AudioBuffer {
    pub fn from_stereo(sample_rate: u32, left: Vec<f32>, right: Vec<f32>) -> Self {
        let len = left.len().min(right.len());
        let mut peaks = Vec::with_capacity(len.div_ceil(PEAK_BLOCK_SIZE));
        let mut i = 0;
        while i < len {
            let end = (i + PEAK_BLOCK_SIZE).min(len);
            let mut min_v = 0.0f32;
            let mut max_v = 0.0f32;
            for j in i..end {
                let s = 0.5 * (left[j] + right[j]);
                if s < min_v {
                    min_v = s;
                }
                if s > max_v {
                    max_v = s;
                }
            }
            peaks.push((min_v, max_v));
            i = end;
        }
        Self {
            sample_rate,
            left: left.into(),
            right: right.into(),
            peaks: peaks.into(),
        }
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
}

/// Lightweight real-time MIDI event (Copy, zero heap allocation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiEventKind {
    NoteOn { channel: u8, note: u8, velocity: u8 },
    NoteOff { channel: u8, note: u8, velocity: u8 },
    ControlChange { channel: u8, controller: u8, value: u8 },
}

/// Sample-accurate MIDI event within the current audio block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiEvent {
    pub sample_offset: u32,
    pub kind: MidiEventKind,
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
    /// Specific output device name, or `None` for the OS default output device.
    pub device_name: Option<String>,
    /// Specific input device name, or `None` for the OS default input device.
    #[serde(default)]
    pub input_device_name: Option<String>,
    /// Requested sample rate in Hz, or `None` for the device's default sample rate.
    pub sample_rate: Option<u32>,
    /// Requested fixed buffer size in frames (e.g. 64..=2048), or `None` for device default.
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

/// Zero-cost real-time audio processor trait implemented by hosted plugins
/// and built-in DSP devices.
///
/// Implementations MUST NOT allocate, lock mutexes, or perform I/O inside `process`.
pub trait AudioProcessor: Send {
    /// Prepare processor for playback at the given sample rate and maximum block size.
    fn prepare(&mut self, sample_rate: f64, max_block_size: usize);

    /// Process stereo audio in-place with sample-accurate MIDI events for this block.
    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi: &[MidiEvent],
        bpm: f64,
        is_playing: bool,
        sample_position: u64,
    );

    /// Reset internal DSP state (delay lines, tails, active voices).
    fn reset(&mut self) {}
}

/// Swappable audio I/O backend abstraction (e.g., `CpalBackend` with CoreAudio/WASAPI/ASIO/ALSA).
pub trait AudioBackend {
    type Stream;
    type Error: std::fmt::Display;

    fn list_output_devices(&self) -> Vec<AudioDeviceInfo>;

    fn start_output_stream<F>(
        &self,
        device_name: Option<&str>,
        render_callback: F,
    ) -> Result<(Self::Stream, u32, usize), Self::Error>
    where
        F: FnMut(&mut [f32], usize) + Send + 'static;
}
