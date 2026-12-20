//! Cross-platform audio I/O backend implemented on top of `cpal` (CoreAudio, WASAPI/ASIO, ALSA/JACK).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, HostId, Sample, SampleFormat, Stream, StreamConfig};
use daw_core::{AudioBackend, AudioConfig, AudioDeviceInfo, STANDARD_SAMPLE_RATES};

/// Default pre-allocated scratch block size used when the host uses a dynamic buffer size.
pub const DEFAULT_MAX_BLOCK_SIZE: usize = 4096;

/// CPAL-based implementation of [`AudioBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct CpalBackend;

impl CpalBackend {
    pub fn new() -> Self {
        Self
    }

    /// Return `(device_name, default_sample_rate)` for the default output device, if any.
    pub fn probe_default_output(&self) -> Option<(String, u32)> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let config = device.default_output_config().ok()?;
        let name = device_display_name(&device);
        Some((name, config.sample_rate()))
    }

    /// Inspect an audio input device's display name, channel count, and default sample rate
    /// without opening an active CoreAudio capture stream.
    pub fn probe_input_device(&self, preferred: Option<&str>) -> Option<(String, u16, u32)> {
        let (device, name) = self.find_input_device(preferred).ok()?;
        let cfg = device.default_input_config().ok()?;
        Some((name, cfg.channels().max(1), cfg.sample_rate()))
    }

    /// Start an output stream honoring optional device name, sample rate, and fixed buffer size.
    /// Returns `(stream, actual_sample_rate, max_block_size, resolved_device_name, applied_buffer_size)`.
    pub fn start_output_stream_with_config<F>(
        &self,
        audio_cfg: &AudioConfig,
        mut render_callback: F,
    ) -> Result<(Stream, u32, usize, String, Option<u32>), String>
    where
        F: FnMut(&mut [f32], usize) + Send + 'static,
    {
        let (device, resolved_name) =
            self.find_output_device(audio_cfg.output_device_name.as_deref())?;
        let default_cfg = device
            .default_output_config()
            .map_err(|e| format!("failed to query output config for '{resolved_name}': {e}"))?;

        let sample_rate = audio_cfg.sample_rate.unwrap_or_else(|| default_cfg.sample_rate());
        let channels = default_cfg.channels().max(1);
        let requested_buf = audio_cfg.buffer_size.map(BufferSize::Fixed).unwrap_or(BufferSize::Default);

        let ch_usize = channels as usize;
        let silent_output = std::env::var("DAW_SILENT_OUTPUT").is_ok_and(|v| v == "1");
        let config = StreamConfig {
            channels,
            sample_rate,
            buffer_size: requested_buf,
        };
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    render_callback(data, ch_usize);
                    if silent_output {
                        data.fill(0.0);
                    }
                },
                |err| {
                    eprintln!("[daw-engine] audio stream error: {err}");
                },
                None,
            )
            .map_err(|e| format!("failed to build output stream on '{resolved_name}': {e}"))?;

        stream
            .play()
            .map_err(|e| format!("failed to start output stream on '{resolved_name}': {e}"))?;

        let max_block = audio_cfg
            .buffer_size
            .map(|b| (b as usize).max(DEFAULT_MAX_BLOCK_SIZE))
            .unwrap_or(DEFAULT_MAX_BLOCK_SIZE);

        Ok((stream, sample_rate, max_block, resolved_name, audio_cfg.buffer_size))
    }

    /// List available audio input devices across all enabled CPAL hosts.
    pub fn list_input_devices(&self) -> Vec<AudioDeviceInfo> {
        let default_host_id = cpal::default_host().id();
        let default_dev_name = cpal::default_host()
            .default_input_device()
            .map(|d| device_display_name(&d));

        let mut out = Vec::new();
        for host_id in cpal::available_hosts() {
            let Ok(host) = cpal::host_from_id(host_id) else {
                continue;
            };
            let host_name = host_display_name(host_id);
            let Ok(devices) = host.input_devices() else {
                continue;
            };

            for dev in devices {
                let name = device_display_name(&dev);
                let cfg = dev.default_input_config().ok();
                let default_sample_rate = cfg.as_ref().map(|c| c.sample_rate()).unwrap_or(48_000);
                let channels = cfg.as_ref().map(|c| c.channels().max(1)).unwrap_or(2);
                let supported_sample_rates = supported_input_rates_for_device(&dev, default_sample_rate);
                let is_default =
                    host_id == default_host_id && default_dev_name.as_deref() == Some(name.as_str());

                out.push(AudioDeviceInfo {
                    name,
                    host_name: host_name.clone(),
                    default_sample_rate,
                    supported_sample_rates,
                    channels,
                    is_default,
                });
            }
        }
        out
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
            self.find_input_device(audio_cfg.input_device_name.as_deref())?;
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

    fn find_input_device(&self, device_name: Option<&str>) -> Result<(cpal::Device, String), String> {
        if let Some(target_name) = device_name {
            for host_id in cpal::available_hosts() {
                let Ok(host) = cpal::host_from_id(host_id) else {
                    continue;
                };
                let Ok(devices) = host.input_devices() else {
                    continue;
                };
                for dev in devices {
                    let name = device_display_name(&dev);
                    if name == target_name {
                        return Ok((dev, name));
                    }
                }
            }
            return Err(format!("audio input device '{target_name}' not found"));
        }

        let host = cpal::default_host();
        let dev = host
            .default_input_device()
            .ok_or_else(|| "no default audio input device available".to_string())?;
        let name = device_display_name(&dev);
        Ok((dev, name))
    }

    fn find_output_device(&self, device_name: Option<&str>) -> Result<(cpal::Device, String), String> {
        if let Some(target_name) = device_name {
            for host_id in cpal::available_hosts() {
                let Ok(host) = cpal::host_from_id(host_id) else {
                    continue;
                };
                let Ok(devices) = host.output_devices() else {
                    continue;
                };
                for dev in devices {
                    let name = device_display_name(&dev);
                    if name == target_name {
                        return Ok((dev, name));
                    }
                }
            }
            return Err(format!("audio output device '{target_name}' not found"));
        }

        let host = cpal::default_host();
        let dev = host
            .default_output_device()
            .ok_or_else(|| "no default audio output device available".to_string())?;
        let name = device_display_name(&dev);
        Ok((dev, name))
    }
}

fn build_input_stream_for_format(
    device: &cpal::Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    mut tx: rtrb::Producer<f32>,
) -> Result<Stream, String> {
    let err_fn = |err| {
        eprintln!("[daw-engine] audio input stream error: {err}");
    };
    match sample_format {
        SampleFormat::F32 => device
            .build_input_stream(
                config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    push_input_samples_f32(&mut tx, data);
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
        SampleFormat::I16 => device
            .build_input_stream(
                config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    push_input_samples_map(&mut tx, data, |s| s.to_sample::<f32>());
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
        SampleFormat::U16 => device
            .build_input_stream(
                config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    push_input_samples_map(&mut tx, data, |s| s.to_sample::<f32>());
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
        SampleFormat::I32 => device
            .build_input_stream(
                config,
                move |data: &[i32], _: &cpal::InputCallbackInfo| {
                    push_input_samples_map(&mut tx, data, |s| s.to_sample::<f32>());
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
        SampleFormat::F64 => device
            .build_input_stream(
                config,
                move |data: &[f64], _: &cpal::InputCallbackInfo| {
                    push_input_samples_map(&mut tx, data, |s| s as f32);
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
        _ => device
            .build_input_stream(
                config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    push_input_samples_f32(&mut tx, data);
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
    }
}

/// Bulk-copy `f32` audio input samples into `rtrb` with a single atomic commit.
#[inline]
fn push_input_samples_f32(tx: &mut rtrb::Producer<f32>, data: &[f32]) {
    let n = data.len().min(tx.slots());
    if n == 0 {
        return;
    }
    if let Ok(mut chunk) = tx.write_chunk_uninit(n) {
        let (first, second) = chunk.as_mut_slices();
        let n1 = first.len();
        for (dst, &src) in first.iter_mut().zip(&data[..n1]) {
            dst.write(src);
        }
        for (dst, &src) in second.iter_mut().zip(&data[n1..n]) {
            dst.write(src);
        }
        unsafe { chunk.commit_all() };
    }
}

/// Bulk-convert and copy audio input samples into `rtrb` with a single atomic commit.
#[inline]
fn push_input_samples_map<T: Copy>(
    tx: &mut rtrb::Producer<f32>,
    data: &[T],
    convert: impl Fn(T) -> f32,
) {
    let n = data.len().min(tx.slots());
    if n == 0 {
        return;
    }
    if let Ok(mut chunk) = tx.write_chunk_uninit(n) {
        let (first, second) = chunk.as_mut_slices();
        let n1 = first.len();
        for (dst, &src) in first.iter_mut().zip(&data[..n1]) {
            dst.write(convert(src));
        }
        for (dst, &src) in second.iter_mut().zip(&data[n1..n]) {
            dst.write(convert(src));
        }
        unsafe { chunk.commit_all() };
    }
}

fn device_display_name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| device.to_string())
}

fn host_display_name(id: HostId) -> String {
    id.name().to_string()
}

fn supported_rates_for_device(device: &cpal::Device, default_sr: u32) -> Vec<u32> {
    let mut rates = Vec::new();
    if let Ok(configs) = device.supported_output_configs() {
        let ranges: Vec<(u32, u32)> = configs
            .map(|c| (c.min_sample_rate(), c.max_sample_rate()))
            .collect();
        for &sr in STANDARD_SAMPLE_RATES {
            if ranges.iter().any(|&(lo, hi)| sr >= lo && sr <= hi) {
                rates.push(sr);
            }
        }
    }
    if rates.is_empty() {
        rates.push(default_sr);
    } else if !rates.contains(&default_sr) {
        rates.push(default_sr);
        rates.sort_unstable();
    }
    rates
}

fn supported_input_rates_for_device(device: &cpal::Device, default_sr: u32) -> Vec<u32> {
    let mut rates = Vec::new();
    if let Ok(configs) = device.supported_input_configs() {
        let ranges: Vec<(u32, u32)> = configs
            .map(|c| (c.min_sample_rate(), c.max_sample_rate()))
            .collect();
        for &sr in STANDARD_SAMPLE_RATES {
            if ranges.iter().any(|&(lo, hi)| sr >= lo && sr <= hi) {
                rates.push(sr);
            }
        }
    }
    if rates.is_empty() {
        rates.push(default_sr);
    } else if !rates.contains(&default_sr) {
        rates.push(default_sr);
        rates.sort_unstable();
    }
    rates
}

impl AudioBackend for CpalBackend {
    type Stream = Stream;
    type Error = String;

    fn list_output_devices(&self) -> Vec<AudioDeviceInfo> {
        let default_host_id = cpal::default_host().id();
        let default_dev_name = cpal::default_host()
            .default_output_device()
            .map(|d| device_display_name(&d));

        let mut out = Vec::new();
        for host_id in cpal::available_hosts() {
            let Ok(host) = cpal::host_from_id(host_id) else {
                continue;
            };
            let host_name = host_display_name(host_id);
            let Ok(devices) = host.output_devices() else {
                continue;
            };

            for dev in devices {
                let name = device_display_name(&dev);
                let cfg = dev.default_output_config().ok();
                let default_sample_rate = cfg.as_ref().map(|c| c.sample_rate()).unwrap_or(48_000);
                let channels = cfg.as_ref().map(|c| c.channels().max(1)).unwrap_or(2);
                let supported_sample_rates = supported_rates_for_device(&dev, default_sample_rate);
                let is_default =
                    host_id == default_host_id && default_dev_name.as_deref() == Some(name.as_str());

                out.push(AudioDeviceInfo {
                    name,
                    host_name: host_name.clone(),
                    default_sample_rate,
                    supported_sample_rates,
                    channels,
                    is_default,
                });
            }
        }
        out
    }

    fn start_output_stream<F>(
        &self,
        device_name: Option<&str>,
        mut render_callback: F,
    ) -> Result<(Self::Stream, u32, usize), Self::Error>
    where
        F: FnMut(&mut [f32], usize) + Send + 'static,
    {
        let (device, resolved_name) = self.find_output_device(device_name)?;
        let default_cfg = device
            .default_output_config()
            .map_err(|e| format!("failed to query output config for '{resolved_name}': {e}"))?;

        let sample_rate = default_cfg.sample_rate();
        let channels = default_cfg.channels().max(1);
        let config = StreamConfig {
            channels,
            sample_rate,
            buffer_size: BufferSize::Default,
        };

        let ch_usize = channels as usize;
        let silent_output = std::env::var("DAW_SILENT_OUTPUT").is_ok_and(|v| v == "1");
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    render_callback(data, ch_usize);
                    if silent_output {
                        data.fill(0.0);
                    }
                },
                |err| {
                    eprintln!("[daw-engine] audio stream error: {err}");
                },
                None,
            )
            .map_err(|e| format!("failed to build output stream on '{resolved_name}': {e}"))?;

        stream
            .play()
            .map_err(|e| format!("failed to start output stream on '{resolved_name}': {e}"))?;

        Ok((stream, sample_rate, DEFAULT_MAX_BLOCK_SIZE))
    }
}
