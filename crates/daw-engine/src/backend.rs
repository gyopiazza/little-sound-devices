//! Cross-platform audio I/O backend implemented on top of `cpal` (CoreAudio, WASAPI/ASIO, ALSA/JACK).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, HostId, Stream, StreamConfig};
use daw_core::{AudioBackend, AudioDeviceInfo};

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

fn device_display_name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| device.to_string())
}

fn host_display_name(id: HostId) -> String {
    id.name().to_string()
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
                let default_sample_rate = dev
                    .default_output_config()
                    .map(|c| c.sample_rate())
                    .unwrap_or(48_000);
                let is_default =
                    host_id == default_host_id && default_dev_name.as_deref() == Some(name.as_str());

                out.push(AudioDeviceInfo {
                    name,
                    host_name: host_name.clone(),
                    default_sample_rate,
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
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    render_callback(data, ch_usize);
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
