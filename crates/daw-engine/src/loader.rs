//! Audio (Symphonia) and Standard MIDI File (SMF) decoding.

use std::fs::File;
use std::path::Path;

use daw_core::{AudioBuffer, MidiClip, MidiNote};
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

/// Supported audio file extensions (lowercase).
pub const AUDIO_EXTENSIONS: &[&str] = &["wav", "aiff", "aif", "flac", "mp3", "ogg", "m4a", "aac"];

/// Supported MIDI file extensions (lowercase).
pub const MIDI_EXTENSIONS: &[&str] = &["mid", "midi"];

/// Returns `true` if `path` has a supported audio extension.
pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|&a| ext.eq_ignore_ascii_case(a)))
}

/// Returns `true` if `path` has a supported MIDI extension.
pub fn is_midi_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| MIDI_EXTENSIONS.iter().any(|&m| ext.eq_ignore_ascii_case(m)))
}

/// Decoded Standard MIDI File payload: notes relative to beat 0 plus suggested clip length in beats.
#[derive(Debug, Clone)]
pub struct LoadedMidi {
    pub clip: MidiClip,
    pub length_beats: f64,
}

/// Parse a Standard MIDI File (`.mid` / `.midi`, Format 0 or 1) into a [`LoadedMidi`].
pub fn load_midi_file(path: &Path) -> Result<LoadedMidi, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    parse_midi_bytes(&bytes).map_err(|e| format!("invalid MIDI '{}': {e}", path.display()))
}

/// Parse raw Standard MIDI File bytes into [`LoadedMidi`].
pub fn parse_midi_bytes(bytes: &[u8]) -> Result<LoadedMidi, String> {
    if bytes.len() < 14 || &bytes[0..4] != b"MThd" {
        return Err("missing MThd header".into());
    }
    let header_len = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if header_len < 6 || 8 + header_len > bytes.len() {
        return Err("truncated MThd header".into());
    }
    let track_count = u16::from_be_bytes([bytes[10], bytes[11]]) as usize;
    let division_raw = u16::from_be_bytes([bytes[12], bytes[13]]);
    if (division_raw & 0x8000) != 0 {
        return Err("SMPTE timecode MIDI division is not supported".into());
    }
    let tpq = (division_raw & 0x7FFF).max(1) as f64;

    let mut pos = 8 + header_len;
    let mut notes = Vec::new();
    let mut max_end_tick: u64 = 0;

    for _ in 0..track_count {
        if pos + 8 > bytes.len() {
            break;
        }
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_be_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        let chunk_end = (pos + chunk_len).min(bytes.len());
        let track_bytes = &bytes[pos..chunk_end];
        pos = chunk_end;

        if chunk_id != b"MTrk" {
            continue;
        }

        // Active note stacks indexed by (channel * 128 + pitch) -> Vec<(start_tick, velocity)>
        let mut active: Vec<Vec<(u64, u8)>> = vec![Vec::new(); 16 * 128];
        let mut cur = 0usize;
        let mut tick: u64 = 0;
        let mut running_status: u8 = 0;

        while cur < track_bytes.len() {
            let Some(delta) = read_vlq(track_bytes, &mut cur) else {
                break;
            };
            tick = tick.saturating_add(delta);
            if cur >= track_bytes.len() {
                break;
            }

            let status = if (track_bytes[cur] & 0x80) != 0 {
                let s = track_bytes[cur];
                cur += 1;
                if s < 0xF0 {
                    running_status = s;
                }
                s
            } else {
                if running_status == 0 {
                    break;
                }
                running_status
            };

            match status {
                0x80..=0xEF => {
                    let msg = status & 0xF0;
                    let ch = (status & 0x0F) as usize;
                    let data_len = match msg {
                        0xC0 | 0xD0 => 1,
                        _ => 2,
                    };
                    if cur + data_len > track_bytes.len() {
                        break;
                    }
                    let d1 = track_bytes[cur] & 0x7F;
                    let d2 = if data_len == 2 {
                        track_bytes[cur + 1] & 0x7F
                    } else {
                        0
                    };
                    cur += data_len;

                    let key = ch * 128 + d1 as usize;
                    if msg == 0x90 && d2 > 0 {
                        active[key].push((tick, d2));
                    } else if msg == 0x80 || (msg == 0x90 && d2 == 0) {
                        if let Some((start_tick, vel)) = active[key].pop() {
                            let dur_ticks = tick.saturating_sub(start_tick).max(1);
                            notes.push(MidiNote {
                                pitch: d1,
                                velocity: vel,
                                start_beat: start_tick as f64 / tpq,
                                duration_beats: (dur_ticks as f64 / tpq).max(0.0625),
                                probability: 1.0,
                            });
                            max_end_tick = max_end_tick.max(tick);
                        }
                    }
                }
                0xFF => {
                    // Meta event: 0xFF <type> <vlq len> <data>
                    if cur >= track_bytes.len() {
                        break;
                    }
                    let _meta_type = track_bytes[cur];
                    cur += 1;
                    let Some(len) = read_vlq(track_bytes, &mut cur) else {
                        break;
                    };
                    cur = (cur + len as usize).min(track_bytes.len());
                }
                0xF0 | 0xF7 => {
                    // SysEx event: <vlq len> <data>
                    let Some(len) = read_vlq(track_bytes, &mut cur) else {
                        break;
                    };
                    cur = (cur + len as usize).min(track_bytes.len());
                }
                _ => break,
            }
        }

        // Flush any unclosed notes at the final track tick.
        for (key, stack) in active.into_iter().enumerate() {
            let pitch = (key % 128) as u8;
            for (start_tick, vel) in stack {
                let end_tick = tick.max(start_tick + (tpq as u64 / 4).max(1));
                notes.push(MidiNote {
                    pitch,
                    velocity: vel,
                    start_beat: start_tick as f64 / tpq,
                    duration_beats: ((end_tick - start_tick) as f64 / tpq).max(0.0625),
                    probability: 1.0,
                });
                max_end_tick = max_end_tick.max(end_tick);
            }
        }
        max_end_tick = max_end_tick.max(tick);
    }

    notes.sort_by(|a, b| {
        a.start_beat
            .total_cmp(&b.start_beat)
            .then_with(|| a.pitch.cmp(&b.pitch))
    });

    let raw_beats = max_end_tick as f64 / tpq;
    // Round clip length up to whole beats (or 4.0 beats minimum if empty).
    let length_beats = if raw_beats <= 0.0 {
        4.0
    } else {
        raw_beats.ceil().max(1.0)
    };

    Ok(LoadedMidi {
        clip: MidiClip::new(notes),
        length_beats,
    })
}

fn read_vlq(bytes: &[u8], cur: &mut usize) -> Option<u64> {
    let mut val: u64 = 0;
    for _ in 0..4 {
        let b = *bytes.get(*cur)?;
        *cur += 1;
        val = (val << 7) | u64::from(b & 0x7F);
        if (b & 0x80) == 0 {
            return Some(val);
        }
    }
    Some(val)
}

/// Write a stereo 32-bit IEEE float WAV file from planar `left` and `right` buffers.
///
/// Creates parent directories automatically if they do not exist.
pub fn write_wav_f32(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
) -> Result<(), String> {
    use std::io::{BufWriter, Write as _};

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory '{}': {e}", parent.display()))?;
    }
    let frames = left.len().min(right.len());
    let channels: u16 = 2;
    let bits_per_sample: u16 = 32;
    let block_align: u16 = channels * (bits_per_sample / 8);
    let sr = sample_rate.max(1);
    let byte_rate: u32 = sr.saturating_mul(block_align as u32);
    let data_bytes: u32 = (frames as u64)
        .saturating_mul(block_align as u64)
        .min(u32::MAX as u64 - 36) as u32;
    let riff_size: u32 = 36u32.saturating_add(data_bytes);

    let file = File::create(path)
        .map_err(|e| format!("failed to create '{}': {e}", path.display()))?;
    let mut w = BufWriter::new(file);

    w.write_all(b"RIFF")
        .and_then(|_| w.write_all(&riff_size.to_le_bytes()))
        .and_then(|_| w.write_all(b"WAVE"))
        .and_then(|_| w.write_all(b"fmt "))
        .and_then(|_| w.write_all(&16u32.to_le_bytes()))
        .and_then(|_| w.write_all(&3u16.to_le_bytes())) // IEEE float
        .and_then(|_| w.write_all(&channels.to_le_bytes()))
        .and_then(|_| w.write_all(&sr.to_le_bytes()))
        .and_then(|_| w.write_all(&byte_rate.to_le_bytes()))
        .and_then(|_| w.write_all(&block_align.to_le_bytes()))
        .and_then(|_| w.write_all(&bits_per_sample.to_le_bytes()))
        .and_then(|_| w.write_all(b"data"))
        .and_then(|_| w.write_all(&data_bytes.to_le_bytes()))
        .map_err(|e| format!("failed to write WAV header to '{}': {e}", path.display()))?;

    let writable_frames = (data_bytes / block_align as u32) as usize;
    for i in 0..writable_frames {
        w.write_all(&left[i].to_le_bytes())
            .and_then(|_| w.write_all(&right[i].to_le_bytes()))
            .map_err(|e| format!("failed to write WAV samples to '{}': {e}", path.display()))?;
    }
    w.flush()
        .map_err(|e| format!("failed to flush '{}': {e}", path.display()))?;
    Ok(())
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

    #[test]
    fn parses_standard_midi_bytes() {
        // Minimal Format 0 SMF: 480 TPQ, C4 (60) at beat 0 for 1 beat, E4 (64) at beat 1 for 2 beats.
        let mut smf: Vec<u8> = Vec::new();
        smf.extend_from_slice(b"MThd");
        smf.extend_from_slice(&6u32.to_be_bytes());
        smf.extend_from_slice(&0u16.to_be_bytes()); // format 0
        smf.extend_from_slice(&1u16.to_be_bytes()); // 1 track
        smf.extend_from_slice(&480u16.to_be_bytes()); // 480 TPQ

        let mut trk: Vec<u8> = Vec::new();
        // Delta 0: NoteOn ch0, pitch 60, vel 100
        trk.extend_from_slice(&[0x00, 0x90, 60, 100]);
        // Delta 480 (VLQ: 0x83, 0x60): NoteOff ch0, pitch 60, vel 0
        trk.extend_from_slice(&[0x83, 0x60, 0x80, 60, 0]);
        // Delta 0: NoteOn ch0, pitch 64, vel 90
        trk.extend_from_slice(&[0x00, 0x90, 64, 90]);
        // Delta 960 (VLQ: 0x87, 0x40): NoteOn vel 0 (= NoteOff)
        trk.extend_from_slice(&[0x87, 0x40, 0x90, 64, 0]);
        // End of track
        trk.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(trk.len() as u32).to_be_bytes());
        smf.extend_from_slice(&trk);

        let loaded = parse_midi_bytes(&smf).expect("parse smf");
        assert_eq!(loaded.clip.notes.len(), 2);
        assert_eq!(loaded.clip.notes[0].pitch, 60);
        assert!((loaded.clip.notes[0].start_beat - 0.0).abs() < 1e-6);
        assert!((loaded.clip.notes[0].duration_beats - 1.0).abs() < 1e-6);
        assert_eq!(loaded.clip.notes[1].pitch, 64);
        assert!((loaded.clip.notes[1].start_beat - 1.0).abs() < 1e-6);
        assert!((loaded.clip.notes[1].duration_beats - 2.0).abs() < 1e-6);
        assert_eq!(loaded.length_beats, 3.0);
    }

    #[test]
    fn write_and_load_wav_f32_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "daw_wav_f32_test_{}",
            std::process::id()
        ));
        let path = dir.join("recorded_take.wav");
        let left = vec![0.0f32, 0.25, -0.5, 0.75, -1.0];
        let right = vec![0.1f32, -0.25, 0.5, -0.75, 0.9];

        write_wav_f32(&path, 48_000, &left, &right).expect("write f32 wav");
        let loaded = load_audio_file(&path).expect("load f32 wav");
        assert_eq!(loaded.sample_rate, 48_000);
        assert_eq!(loaded.frame_count(), left.len());
        for i in 0..left.len() {
            assert!((loaded.left[i] - left[i]).abs() < 1e-5);
            assert!((loaded.right[i] - right[i]).abs() < 1e-5);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
