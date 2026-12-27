//! The WAV files the DAW writes itself: stereo, 32-bit float.
//!
//! Beyond 4 GB, which the sizes in a WAV file cannot express, they are RF64 files (EBU Tech 3306).

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek as _, SeekFrom, Write};
use std::path::Path;

use daw_core::AudioBuffer;

const HEADER_BYTES: usize = 80;
const FRAME_BYTES: u64 = 8;
const FLOAT: u16 = 3;
/// Frames converted at a time.
const BLOCK: usize = 4096;

/// A header for `frames`. All have the same size, so that a longer one can replace it. `wav_limit`
/// is the largest size to write into a WAV file: [`u32::MAX`], but for tests.
fn header(sample_rate: u32, frames: u64, wav_limit: u32) -> [u8; HEADER_BYTES] {
    let data = frames * FRAME_BYTES;
    let riff = data + HEADER_BYTES as u64 - 8;
    let is_wav = riff <= u64::from(wav_limit);
    let size = |bytes: u64| if is_wav { bytes as u32 } else { u32::MAX }.to_le_bytes();

    let mut out = [0; HEADER_BYTES];
    let mut at = 0;
    let mut put = |bytes: &[u8]| {
        out[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    };
    put(if is_wav { b"RIFF" } else { b"RF64" });
    put(&size(riff));
    put(b"WAVE");
    // Sizes of an RF64 file, or as much space for them.
    put(if is_wav { b"JUNK" } else { b"ds64" });
    put(&28u32.to_le_bytes());
    let sizes = if is_wav { [0; 3] } else { [riff, data, frames] };
    put(&sizes.map(u64::to_le_bytes).concat());
    put(&[0; 4]);
    put(b"fmt ");
    put(&16u32.to_le_bytes());
    put(&FLOAT.to_le_bytes());
    put(&2u16.to_le_bytes());
    put(&sample_rate.to_le_bytes());
    put(&sample_rate.saturating_mul(FRAME_BYTES as u32).to_le_bytes());
    put(&(FRAME_BYTES as u16).to_le_bytes());
    put(&32u16.to_le_bytes());
    put(b"data");
    put(&size(data));
    out
}

fn write_frames(out: &mut impl Write, left: &[f32], right: &[f32]) -> io::Result<()> {
    let mut bytes = [0; BLOCK * FRAME_BYTES as usize];
    for (left, right) in left.chunks(BLOCK).zip(right.chunks(BLOCK)) {
        let frames = bytes.chunks_exact_mut(FRAME_BYTES as usize);
        for ((frame, l), r) in frames.zip(left).zip(right) {
            frame[..4].copy_from_slice(&l.to_le_bytes());
            frame[4..].copy_from_slice(&r.to_le_bytes());
        }
        out.write_all(&bytes[..left.len().min(right.len()) * FRAME_BYTES as usize])?;
    }
    Ok(())
}

/// Write a stereo 32-bit float WAV file.
///
/// Creates missing parent directories. The file only appears under `path` once it is complete.
pub fn write_wav_f32(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
) -> Result<(), String> {
    let frames = left.len().min(right.len());
    daw_core::write_atomic(path, |file| {
        file.write_all(&header(sample_rate.max(1), frames as u64, u32::MAX))?;
        write_frames(file, &left[..frames], &right[..frames])
    })
    .map_err(|e| format!("failed to write '{}': {e}", path.display()))
}

/// A WAV file that grows while it is recorded, and can be played at any time.
pub(crate) struct WavWriter {
    file: BufWriter<File>,
    sample_rate: u32,
    frames: u64,
}

impl WavWriter {
    /// Creates missing parent directories. Fails if there is a file already.
    pub(crate) fn create(path: &Path, sample_rate: u32) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::options().write(true).create_new(true).open(path)?;
        let mut writer = Self {
            file: BufWriter::with_capacity(1 << 18, file),
            sample_rate: sample_rate.max(1),
            frames: 0,
        };
        writer.file.write_all(&header(writer.sample_rate, 0, u32::MAX))?;
        Ok(writer)
    }

    pub(crate) fn write(&mut self, left: &[f32], right: &[f32]) -> io::Result<()> {
        write_frames(&mut self.file, left, right)?;
        self.frames += left.len().min(right.len()) as u64;
        Ok(())
    }

    /// Hand everything written so far to the system, so that it outlives this app.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header(self.sample_rate, self.frames, u32::MAX))?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }

    /// Wait until the file is on disk. Call [`Self::flush`] first.
    pub(crate) fn sync(&self) -> io::Result<()> {
        self.file.get_ref().sync_all()
    }
}

/// Read a file as this module writes it. `None` for any other file.
pub(crate) fn read_wav_f32(path: &Path) -> io::Result<Option<AudioBuffer>> {
    let mut file = File::open(path)?;
    let in_file = file.metadata()?.len();
    let mut start = [0; HEADER_BYTES];
    if in_file < HEADER_BYTES as u64 {
        return Ok(None);
    }
    file.read_exact(&mut start)?;
    let number = |at: usize| u32::from_le_bytes(start[at..at + 4].try_into().unwrap());
    let long = |at: usize| u64::from_le_bytes(start[at..at + 8].try_into().unwrap());
    let (sample_rate, is_wav) = (number(60), start.starts_with(b"RIFF"));
    let data = if is_wav { u64::from(number(76)) } else { long(28) };

    // The same but for the sizes?
    let mut expected = header(sample_rate, data / FRAME_BYTES, if is_wav { u32::MAX } else { 0 });
    expected[4..8].copy_from_slice(&start[4..8]);
    if sample_rate == 0 || start != expected {
        return Ok(None);
    }

    let frames = (data.min(in_file - HEADER_BYTES as u64) / FRAME_BYTES) as usize;
    let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    let mut bytes = vec![0; 32 * BLOCK * FRAME_BYTES as usize];
    while left.len() < frames {
        let block = bytes.len().min((frames - left.len()) * FRAME_BYTES as usize);
        file.read_exact(&mut bytes[..block])?;
        let sample = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());
        for frame in bytes[..block].chunks_exact(FRAME_BYTES as usize) {
            left.push(sample(&frame[..4]));
            right.push(sample(&frame[4..]));
        }
    }
    Ok(Some(AudioBuffer::from_stereo(sample_rate, left, right)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::AudioLoader;

    fn sound(frames: usize) -> (Vec<f32>, Vec<f32>) {
        let left: Vec<f32> = (0..frames).map(|i| (i as f32 * 0.37).sin() * 1.5).collect();
        let right = left.iter().map(|s| -s * 0.3).collect();
        (left, right)
    }

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("daw-wav-{name}-{}.wav", std::process::id()))
    }

    #[test]
    fn both_readers_get_back_what_was_written() {
        let path = temp("both");
        let (left, right) = sound(3 * BLOCK + 17);
        write_wav_f32(&path, 44_100, &left, &right).unwrap();
        let fast = read_wav_f32(&path).unwrap().unwrap();
        let decoded = AudioLoader::decode(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        for audio in [fast, decoded] {
            assert_eq!(audio.sample_rate, 44_100);
            assert!(audio.left[..] == left[..] && audio.right[..] == right[..]);
        }
    }

    #[test]
    fn a_growing_file_can_be_played_after_each_flush() {
        let path = temp("growing");
        let _ = std::fs::remove_file(&path);
        let (left, right) = sound(10_000);
        let mut writer = WavWriter::create(&path, 48_000).unwrap();
        assert!(WavWriter::create(&path, 48_000).is_err(), "never overwrite a take");
        for (from, to) in [(0, 256), (256, 7_000), (7_000, 10_000)] {
            writer.write(&left[from..to], &right[from..to]).unwrap();
            writer.flush().unwrap();
            let audio = read_wav_f32(&path).unwrap().unwrap();
            assert!(audio.left[..] == left[..to] && audio.right[..] == right[..to]);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn files_beyond_the_wav_limit_are_rf64() {
        let path = temp("rf64");
        let (left, right) = sound(1_000);
        let mut file = File::create(&path).unwrap();
        file.write_all(&header(48_000, 1_000, 4_000)).unwrap();
        write_frames(&mut file, &left, &right).unwrap();
        let audio = read_wav_f32(&path).unwrap().unwrap();
        assert!(audio.left[..] == left[..] && audio.right[..] == right[..]);
        std::fs::remove_file(&path).unwrap();

        // Six hours at 96 kHz.
        let frames = 6 * 3600 * 96_000;
        let long = header(96_000, frames, u32::MAX);
        assert_eq!((&long[..4], &long[12..16]), (&b"RF64"[..], &b"ds64"[..]));
        assert_eq!(long[28..36], (frames * 8).to_le_bytes());
    }

    #[test]
    fn other_files_are_left_to_the_decoder() {
        let path = temp("other");
        for bytes in [&b"RIFF"[..], &[0; 200], &[b'R'; 200]] {
            std::fs::write(&path, bytes).unwrap();
            assert!(read_wav_f32(&path).unwrap().is_none());
        }
        std::fs::remove_file(&path).unwrap();
    }
}
