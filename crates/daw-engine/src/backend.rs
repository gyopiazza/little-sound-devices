//! Cross-platform audio I/O backend implemented on top of `cpal` (CoreAudio, WASAPI/ASIO, ALSA/JACK).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, HostId, SampleFormat, SizedSample, Stream, StreamConfig};
use daw_core::{AudioConfig, AudioDeviceInfo, DEFAULT_SAMPLE_RATE, STANDARD_SAMPLE_RATES};

use crate::realtime::Workgroup;

/// Default pre-allocated scratch block size used when the host uses a dynamic buffer size.
pub const DEFAULT_MAX_BLOCK_SIZE: usize = 4096;

/// Opens audio devices through CPAL.
#[derive(Debug, Default, Clone, Copy)]
pub struct CpalBackend;

/// An output device and the format its stream will have. Known before the stream starts, so that
/// everything it plays can be prepared for exactly that format.
pub struct OutputDevice {
    device: cpal::Device,
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Requested frames per block; `None` leaves the choice to the device.
    pub buffer_size: Option<u32>,
}

impl OutputDevice {
    /// Longest block to prepare for.
    pub fn max_block_size(&self) -> usize {
        self.buffer_size
            .map_or(DEFAULT_MAX_BLOCK_SIZE, |b| (b as usize).max(DEFAULT_MAX_BLOCK_SIZE))
    }

    /// The threads that macOS schedules together with the one of this device.
    #[cfg(target_os = "macos")]
    pub(crate) fn workgroup(&self) -> Option<Workgroup> {
        workgroup_of(&self.device)
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn workgroup(&self) -> Option<Workgroup> {
        None
    }

    /// Start calling `render` for interleaved blocks, with the number of channels. The stream
    /// may move to another device when the default one of the system changes; `on_moved` gets
    /// the workgroup of that one.
    pub(crate) fn start<F, G>(&self, mut render: F, on_moved: G) -> Result<Stream, String>
    where
        F: FnMut(&mut [f32], usize) + Send + 'static,
        G: Fn(Workgroup) + Send + 'static,
    {
        let name = &self.name;
        let channels = self.channels as usize;
        let silent = std::env::var("DAW_SILENT_OUTPUT").is_ok_and(|v| v == "1");
        let config = StreamConfig {
            channels: self.channels,
            sample_rate: self.sample_rate,
            buffer_size: self
                .buffer_size
                .map_or(BufferSize::Default, BufferSize::Fixed),
        };
        let stream = self
            .device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    render(data, channels);
                    if silent {
                        data.fill(0.0);
                    }
                },
                move |err| {
                    eprintln!("[daw-engine] audio stream error: {err}");
                    #[cfg(target_os = "macos")]
                    if err.kind() == cpal::ErrorKind::DeviceChanged {
                        let device = Direction::Output.default_device();
                        if let Some(workgroup) = device.as_ref().and_then(workgroup_of) {
                            on_moved(workgroup);
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    let _ = &on_moved;
                },
                None,
            )
            .map_err(|e| format!("failed to build output stream on '{name}': {e}"))?;
        stream
            .play()
            .map_err(|e| format!("failed to start output stream on '{name}': {e}"))?;
        Ok(stream)
    }
}

#[cfg(target_os = "macos")]
fn workgroup_of(device: &cpal::Device) -> Option<Workgroup> {
    Workgroup::of_device(device.id().ok()?.id())
}

impl CpalBackend {
    pub fn new() -> Self {
        Self
    }

    /// Inspect an audio input device's display name, channel count, and default sample rate
    /// without opening an active CoreAudio capture stream.
    pub fn probe_input_device(&self, preferred: Option<&str>) -> Option<(String, u16, u32)> {
        let (device, name) = Direction::Input.find_device(preferred).ok()?;
        let cfg = device.default_input_config().ok()?;
        Some((name, cfg.channels().max(1), cfg.sample_rate()))
    }

    /// Find the output device `audio_cfg` asks for and settle on the format it will run at.
    pub fn open_output(&self, audio_cfg: &AudioConfig) -> Result<OutputDevice, String> {
        let (device, name) = Direction::Output.find_device(audio_cfg.output_device_name.as_deref())?;
        let default_cfg = device
            .default_output_config()
            .map_err(|e| format!("failed to query output config for '{name}': {e}"))?;
        Ok(OutputDevice {
            device,
            name,
            sample_rate: audio_cfg
                .sample_rate
                .unwrap_or_else(|| default_cfg.sample_rate())
                .max(1),
            channels: default_cfg.channels().max(1),
            buffer_size: audio_cfg.buffer_size,
        })
    }

    pub fn list_output_devices(&self) -> Vec<AudioDeviceInfo> {
        Direction::Output.list_devices()
    }

    pub fn list_input_devices(&self) -> Vec<AudioDeviceInfo> {
        Direction::Input.list_devices()
    }

    /// Start an audio input capture stream pushing interleaved `f32` samples into a
    /// newly created lock-free `rtrb` ring buffer of `ring_capacity` samples.
    ///
    /// Negotiates sample rate (preferring `preferred_sample_rate` when supported by the
    /// input device, falling back to the device default), handles fixed vs. default buffer
    /// size fallback, and converts native sample formats (`f32`, `i16`, `u16`, `i32`, `f64`)
    /// to normalized `f32`.
    ///
    /// Returns `(stream, consumer, input_channels, actual_input_sample_rate, resolved_device_name)`.
    pub fn start_input_stream_with_config(
        &self,
        audio_cfg: &AudioConfig,
        preferred_sample_rate: u32,
        ring_capacity: usize,
    ) -> Result<(Stream, rtrb::Consumer<f32>, usize, u32, String), String> {
        let (device, resolved_name) =
            Direction::Input.find_device(audio_cfg.input_device_name.as_deref())?;
        let default_cfg = device
            .default_input_config()
            .map_err(|e| format!("failed to query input config for '{resolved_name}': {e}"))?;

        let channels = default_cfg.channels().max(1);
        let sample_format = default_cfg.sample_format();
        let default_sr = default_cfg.sample_rate();

        // Prefer the output stream's sample rate if this input device supports it.
        let target_sr = if preferred_sample_rate > 0 {
            preferred_sample_rate
        } else {
            audio_cfg.sample_rate.unwrap_or(default_sr)
        };
        let supports_target_sr = device
            .supported_input_configs()
            .ok()
            .is_some_and(|configs| {
                configs.into_iter().any(|c| {
                    c.channels() == channels
                        && c.sample_format() == sample_format
                        && target_sr >= c.min_sample_rate()
                        && target_sr <= c.max_sample_rate()
                })
            });
        let chosen_sr = if supports_target_sr {
            target_sr
        } else {
            default_sr
        };

        let mut candidates: Vec<(u32, BufferSize)> = Vec::new();
        if let Some(buf) = audio_cfg.buffer_size {
            candidates.push((chosen_sr, BufferSize::Fixed(buf)));
        }
        candidates.push((chosen_sr, BufferSize::Default));
        if chosen_sr != default_sr {
            candidates.push((default_sr, BufferSize::Default));
        }

        let mut last_err = String::new();
        for (sr, buffer_size) in candidates {
            let config = StreamConfig {
                channels,
                sample_rate: sr,
                buffer_size,
            };
            let (tx, rx) = rtrb::RingBuffer::new(ring_capacity);
            match build_input_stream_for_format(&device, config, sample_format, tx) {
                Ok(stream) => {
                    stream.play().map_err(|e| {
                        format!("failed to start input stream on '{resolved_name}': {e}")
                    })?;
                    return Ok((stream, rx, channels as usize, sr, resolved_name));
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }

        Err(format!(
            "failed to build input stream on '{resolved_name}': {last_err}"
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

impl Direction {
    fn default_device(self) -> Option<cpal::Device> {
        let host = cpal::default_host();
        match self {
            Self::Input => host.default_input_device(),
            Self::Output => host.default_output_device(),
        }
    }

    /// Every device of all audio systems, with the system it belongs to.
    fn devices(self) -> Vec<(HostId, cpal::Device)> {
        let mut out = Vec::new();
        for id in cpal::available_hosts() {
            let Ok(host) = cpal::host_from_id(id) else {
                continue;
            };
            match self {
                Self::Input => out.extend(host.input_devices().into_iter().flatten().map(|d| (id, d))),
                Self::Output => out.extend(host.output_devices().into_iter().flatten().map(|d| (id, d))),
            }
        }
        out
    }

    /// The device called `name`, or the system's default one.
    fn find_device(self, name: Option<&str>) -> Result<(cpal::Device, String), String> {
        let direction = match self {
            Self::Input => "input",
            Self::Output => "output",
        };
        let Some(wanted) = name else {
            let device = self
                .default_device()
                .ok_or_else(|| format!("no default audio {direction} device available"))?;
            let name = device_display_name(&device);
            return Ok((device, name));
        };
        self.devices()
            .into_iter()
            .map(|(_, device)| {
                let name = device_display_name(&device);
                (device, name)
            })
            .find(|(_, name)| name == wanted)
            .ok_or_else(|| format!("audio {direction} device '{wanted}' not found"))
    }

    fn list_devices(self) -> Vec<AudioDeviceInfo> {
        let default_host = cpal::default_host().id();
        let default_name = self.default_device().map(|d| device_display_name(&d));
        self.devices()
            .into_iter()
            .map(|(host, device)| {
                let name = device_display_name(&device);
                let config = match self {
                    Self::Input => device.default_input_config(),
                    Self::Output => device.default_output_config(),
                }
                .ok();
                let ranges: Vec<(u32, u32)> = match self {
                    Self::Input => device
                        .supported_input_configs()
                        .into_iter()
                        .flatten()
                        .map(|c| (c.min_sample_rate(), c.max_sample_rate()))
                        .collect(),
                    Self::Output => device
                        .supported_output_configs()
                        .into_iter()
                        .flatten()
                        .map(|c| (c.min_sample_rate(), c.max_sample_rate()))
                        .collect(),
                };
                let default_sample_rate = config
                    .as_ref()
                    .map_or(DEFAULT_SAMPLE_RATE, |c| c.sample_rate());
                AudioDeviceInfo {
                    is_default: host == default_host && default_name.as_ref() == Some(&name),
                    name,
                    host_name: host.name().to_string(),
                    default_sample_rate,
                    supported_sample_rates: supported_rates(&ranges, default_sample_rate),
                    channels: config.map_or(2, |c| c.channels().max(1)),
                }
            })
            .collect()
    }
}

fn build_input_stream_for_format(
    device: &cpal::Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    tx: rtrb::Producer<f32>,
) -> Result<Stream, String> {
    match sample_format {
        SampleFormat::I16 => build_input_stream::<i16>(device, config, tx),
        SampleFormat::U16 => build_input_stream::<u16>(device, config, tx),
        SampleFormat::I32 => build_input_stream::<i32>(device, config, tx),
        SampleFormat::F64 => build_input_stream::<f64>(device, config, tx),
        _ => build_input_stream::<f32>(device, config, tx),
    }
}

fn build_input_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut tx: rtrb::Producer<f32>,
) -> Result<Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| push_input_samples(&mut tx, data),
            |err| eprintln!("[daw-engine] audio input stream error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())
}

/// Bulk-convert and copy audio input samples into `rtrb` with a single atomic commit.
#[inline]
fn push_input_samples<T>(tx: &mut rtrb::Producer<f32>, data: &[T])
where
    T: Copy,
    f32: FromSample<T>,
{
    let n = data.len().min(tx.slots());
    if n == 0 {
        return;
    }
    if let Ok(mut chunk) = tx.write_chunk_uninit(n) {
        let (first, second) = chunk.as_mut_slices();
        let n1 = first.len();
        for (dst, &src) in first.iter_mut().zip(&data[..n1]) {
            dst.write(f32::from_sample_(src));
        }
        for (dst, &src) in second.iter_mut().zip(&data[n1..n]) {
            dst.write(f32::from_sample_(src));
        }
        // SAFETY: the loops above initialized all `n` slots.
        unsafe { chunk.commit_all() };
    }
}

fn device_display_name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| device.to_string())
}

/// [`STANDARD_SAMPLE_RATES`] within any of `ranges`, and always `default_rate`.
fn supported_rates(ranges: &[(u32, u32)], default_rate: u32) -> Vec<u32> {
    let mut rates: Vec<u32> = STANDARD_SAMPLE_RATES
        .iter()
        .copied()
        .filter(|sr| ranges.iter().any(|(lo, hi)| (lo..=hi).contains(&sr)))
        .collect();
    if !rates.contains(&default_rate) {
        rates.push(default_rate);
        rates.sort_unstable();
    }
    rates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_rates_are_the_standard_ones_in_range_and_the_default() {
        assert_eq!(supported_rates(&[(44_100, 48_000)], 48_000), [44_100, 48_000]);
        assert_eq!(supported_rates(&[(44_100, 44_100)], 50_000), [44_100, 50_000]);
        assert_eq!(supported_rates(&[], 48_000), [48_000]);
    }
}
