//! Rendered clips kept on disk, so that a project opened again need not render them again.
//!
//! They are only a cache: anything here can be deleted at any time.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use daw_core::{AudioBuffer, RenderCacheKey, app_cache_dir};

use crate::wav::{read_wav_f32, write_wav_f32};

/// Enough for about three hours of audio.
const LIMIT_BYTES: u64 = 4 << 30;

/// How long a clip has to stay the same until its render is worth a file.
const SAVE_AFTER: Duration = Duration::from_secs(5);

/// What renders faster than this is not worth a file.
const MIN_RENDER_TIME: Duration = Duration::from_millis(20);

pub struct RenderFiles {
    dir: PathBuf,
    pub(crate) limit_bytes: u64,
    pub(crate) save_after: Duration,
    pub(crate) min_render_time: Duration,
}

impl RenderFiles {
    /// In the cache folder of the system, which may empty it when space runs out.
    pub fn in_system_cache() -> Option<Self> {
        Some(Self::new(app_cache_dir()?.join("Renders")))
    }

    /// Nothing else may be in `dir`.
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            limit_bytes: LIMIT_BYTES,
            save_after: SAVE_AFTER,
            min_render_time: MIN_RENDER_TIME,
        }
    }

    pub(crate) fn read(&self, key: &RenderCacheKey) -> Option<AudioBuffer> {
        let path = self.dir.join(key.file_name());
        let audio = read_wav_f32(&path).ok()??;
        if audio.sample_rate != key.engine_sr || audio.frame_count() == 0 {
            return None;
        }
        // The files not used for the longest time go first.
        if let Ok(file) = File::options().append(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(audio)
    }

    /// Failing is fine, as with a full disk: it is rendered again the next time.
    pub(crate) fn write(&self, key: &RenderCacheKey, audio: &AudioBuffer) {
        let path = self.dir.join(key.file_name());
        if !path.exists()
            && write_wav_f32(&path, audio.sample_rate, &audio.left, &audio.right).is_ok()
        {
            remove_oldest(&self.dir, self.limit_bytes);
        }
    }
}

/// Remove the files of `dir` that were not used for the longest time, until `limit` is kept.
fn remove_oldest(dir: &Path, limit: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let data = entry.metadata().ok().filter(|data| data.is_file())?;
            Some((data.modified().ok()?, data.len(), entry.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|(_, bytes, _)| bytes).sum();
    for (_, bytes, path) in files {
        if total <= limit {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total -= bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use daw_core::{AudioFileId, WarpSettings};

    use super::*;

    #[test]
    fn the_least_recently_used_files_go_first() {
        let dir = std::env::temp_dir().join(format!("daw-render-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut files = RenderFiles::new(dir.clone());
        let audio = AudioBuffer::from_stereo(48_000, vec![0.5; 1_000], vec![0.25; 1_000]);
        let keys: Vec<RenderCacheKey> = (0..4)
            .map(|_| {
                let warp = WarpSettings::default();
                RenderCacheKey::build(AudioFileId::random(), 0, 48_000, &warp, 120.0, 1.0)
            })
            .collect();
        let hour = Duration::from_secs(3600);
        for (i, key) in keys[..3].iter().enumerate() {
            files.write(key, &audio);
            let file = File::options().append(true).open(dir.join(key.file_name())).unwrap();
            file.set_modified(SystemTime::now() - hour * (3 - i as u32)).unwrap();
        }
        // The oldest file, but in use again.
        let read = files.read(&keys[0]).unwrap();
        assert!(read.left == audio.left && read.right == audio.right);

        files.limit_bytes = 3 * 8_100;
        files.write(&keys[3], &audio);
        let kept: Vec<bool> = keys.iter().map(|key| files.read(key).is_some()).collect();
        assert_eq!(kept, [true, false, true, true]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
