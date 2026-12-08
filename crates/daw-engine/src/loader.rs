//! Audio file decoding via Symphonia into planar stereo `AudioBuffer`.

use std::fs::File;
use std::path::Path;

use daw_core::AudioBuffer;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Stateless audio file loader supporting WAV, MP3, FLAC, OGG, AIFF, AAC, and ALAC.
pub struct AudioLoader;

impl AudioLoader {
    /// Decode an audio file into a planar stereo `f32` [`AudioBuffer`].
    ///
    /// - Mono sources are duplicated to both left and right channels.
    /// - Stereo sources map channel 0 -> left, channel 1 -> right.
    /// - Multi-channel sources (>2 channels) take the first two channels.
    pub fn load_audio_file(path: &Path) -> Result<AudioBuffer, String> {
        let file = File::open(path)
            .map_err(|e| format!("failed to open '{}': {e}", path.display()))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("failed to probe '{}': {e}", path.display()))?;

        let mut format = probed.format;

        let track = format
            .default_track()
            .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            })
            .ok_or_else(|| format!("no supported audio track in '{}'", path.display()))?;

        let track_id = track.id;
        let codec_params = track.codec_params.clone();
        let mut sample_rate = codec_params.sample_rate.unwrap_or(0);

        let estimated_frames = codec_params.n_frames.unwrap_or(0) as usize;
        let mut left = Vec::with_capacity(estimated_frames);
        let mut right = Vec::with_capacity(estimated_frames);

        let mut decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| format!("unsupported codec in '{}': {e}", path.display()))?;

        let mut sample_buf: Option<SampleBuffer<f32>> = None;

        loop {
            let packet = match format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => {
                    decoder.reset();
                    continue;
                }
                Err(e) => {
                    return Err(format!("read error in '{}': {e}", path.display()));
                }
            };

            if packet.track_id() != track_id {
                continue;
            }

            let decoded = match decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(e) => {
                    return Err(format!("decode error in '{}': {e}", path.display()));
                }
            };

            let spec = *decoded.spec();
            if sample_rate == 0 {
                sample_rate = spec.rate;
            }
            let channels = spec.channels.count();
            if channels == 0 {
                continue;
            }

            let capacity = decoded.capacity() as u64;
            let buf = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(capacity, spec));
            if (buf.capacity() as u64) < capacity * channels as u64 {
                *buf = SampleBuffer::<f32>::new(capacity, spec);
            }

            buf.copy_interleaved_ref(decoded);
            let samples = buf.samples();

            match channels {
                1 => {
                    left.extend_from_slice(samples);
                    right.extend_from_slice(samples);
                }
                2 => {
                    for frame in samples.chunks_exact(2) {
                        left.push(frame[0]);
                        right.push(frame[1]);
                    }
                }
                n => {
                    for frame in samples.chunks_exact(n) {
                        left.push(frame[0]);
                        right.push(frame[1]);
                    }
                }
            }
        }

        if sample_rate == 0 {
            return Err(format!("could not determine sample rate for '{}'", path.display()));
        }

        Ok(AudioBuffer::from_stereo(sample_rate, left, right))
    }
}

/// Convenience wrapper for [`AudioLoader::load_audio_file`].
pub fn load_audio_file(path: &Path) -> Result<AudioBuffer, String> {
    AudioLoader::load_audio_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_test_wav(path: &Path, sample_rate: u32, channels: u16, samples_i16: &[i16]) {
        let mut f = File::create(path).expect("create wav");
        let data_bytes = (samples_i16.len() * 2) as u32;
        let riff_size = 36 + data_bytes;
        let byte_rate = sample_rate * channels as u32 * 2;
        let block_align = channels * 2;

        f.write_all(b"RIFF").unwrap();
        f.write_all(&riff_size.to_le_bytes()).unwrap();
        f.write_all(b"WAVE").unwrap();
        f.write_all(b"fmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
        f.write_all(&channels.to_le_bytes()).unwrap();
        f.write_all(&sample_rate.to_le_bytes()).unwrap();
        f.write_all(&byte_rate.to_le_bytes()).unwrap();
        f.write_all(&block_align.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_bytes.to_le_bytes()).unwrap();
        for &s in samples_i16 {
            f.write_all(&s.to_le_bytes()).unwrap();
        }
    }

    #[test]
    fn loads_mono_and_stereo_wav() {
        let dir = std::env::temp_dir();

        let mono_path = dir.join("daw_engine_test_mono.wav");
        write_test_wav(&mono_path, 44_100, 1, &[0, 16384, -16384, 32767]);
        let mono = AudioLoader::load_audio_file(&mono_path).expect("load mono wav");
        let _ = std::fs::remove_file(&mono_path);
        assert_eq!(mono.sample_rate, 44_100);
        assert_eq!(mono.frame_count(), 4);
        assert_eq!(mono.left.as_ref(), mono.right.as_ref());
        assert!((mono.left[1] - 0.5).abs() < 1e-3);

        let stereo_path = dir.join("daw_engine_test_stereo.wav");
        write_test_wav(&stereo_path, 48_000, 2, &[16384, -16384, 0, 16384]);
        let stereo = AudioLoader::load_audio_file(&stereo_path).expect("load stereo wav");
        let _ = std::fs::remove_file(&stereo_path);
        assert_eq!(stereo.sample_rate, 48_000);
        assert_eq!(stereo.frame_count(), 2);
        assert!((stereo.left[0] - 0.5).abs() < 1e-3);
        assert!((stereo.right[0] + 0.5).abs() < 1e-3);
        assert!(stereo.left[1].abs() < 1e-4);
        assert!((stereo.right[1] - 0.5).abs() < 1e-3);
    }
}
