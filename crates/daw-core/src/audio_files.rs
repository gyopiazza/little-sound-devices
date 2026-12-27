//! The audio files a project uses. Clips refer to them by ID, so that a file can move without
//! any clip changing.

use std::collections::BTreeMap;
use std::fmt;
use std::hash::{BuildHasher as _, RandomState};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::audio::AudioBuffer;

/// Identifies the audio of a clip in every project, whether it has a file yet or not. Random, so
/// that audio made on different computers never gets the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioFileId(u64);

impl AudioFileId {
    pub fn random() -> Self {
        // Every `RandomState` has other keys, which start out random.
        Self(RandomState::new().hash_one(std::process::id()))
    }
}

impl fmt::Display for AudioFileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// As text, because many JSON readers round numbers this large.
impl Serialize for AudioFileId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for AudioFileId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        u64::from_str_radix(&text, 16)
            .map(Self)
            .map_err(|_| serde::de::Error::custom(format!("invalid audio file ID '{text}'")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFile {
    pub path: PathBuf,
    pub sample_rate: u32,
    /// Length, to recognize the file elsewhere. 0 if not known: projects did not always save it.
    pub frames: u64,
}

impl AudioFile {
    pub fn new(path: PathBuf, audio: &AudioBuffer) -> Self {
        Self {
            path,
            sample_rate: audio.sample_rate,
            frames: audio.frame_count() as u64,
        }
    }

    /// Whether `audio` can be what was in this file, going by its length and sample rate.
    pub fn matches(&self, audio: &AudioBuffer) -> bool {
        self.frames == 0
            || (self.frames, self.sample_rate) == (audio.frame_count() as u64, audio.sample_rate)
    }
}

/// Where the audio of a project is. Audio that is only in memory is not listed.
///
/// Not subject to undo: a step back in time does not move files back. May list files no clip uses
/// any more, which are not saved. Cheap to clone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioFiles(Arc<BTreeMap<AudioFileId, AudioFile>>);

impl AudioFiles {
    pub fn get(&self, id: AudioFileId) -> Option<&AudioFile> {
        self.0.get(&id)
    }

    pub fn insert(&mut self, id: AudioFileId, file: AudioFile) {
        if self.0.get(&id) != Some(&file) {
            Arc::make_mut(&mut self.0).insert(id, file);
        }
    }

    pub fn extend(&mut self, files: impl IntoIterator<Item = (AudioFileId, AudioFile)>) {
        for (id, file) in files {
            self.insert(id, file);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (AudioFileId, &AudioFile)> {
        self.0.iter().map(|(id, file)| (*id, file))
    }

    pub fn id_at(&self, path: &Path) -> Option<AudioFileId> {
        self.iter().find(|(_, file)| file.path == path).map(|(id, _)| id)
    }

    /// ID of the file at `path`, which holds `audio`.
    pub fn add(&mut self, path: PathBuf, audio: &AudioBuffer) -> AudioFileId {
        self.id_at(&path).unwrap_or_else(|| {
            let id = AudioFileId::random();
            self.insert(id, AudioFile::new(path, audio));
            id
        })
    }
}

/// How to get from the folder `from` to `to`, written the same way on every system. `None` if
/// there is no way, as between Windows drives.
pub(crate) fn relative_path(from: &Path, to: &Path) -> Option<String> {
    if !from.is_absolute() || !to.is_absolute() {
        return None;
    }
    let (from, to): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut steps = vec![".."; from.len() - shared];
    if shared == 0 {
        return None;
    }
    for component in &to[shared..] {
        match component {
            Component::Normal(name) => steps.push(name.to_str()?),
            _ => return None,
        }
    }
    Some(steps.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_survive_being_saved() {
        let ids: std::collections::HashSet<_> =
            (0..10_000).map(|_| AudioFileId::random()).collect();
        assert_eq!(ids.len(), 10_000);
        for id in ids.into_iter().take(100) {
            let json = serde_json::to_string(&id).unwrap();
            assert_eq!(serde_json::from_str::<AudioFileId>(&json).unwrap(), id);
        }
        assert!(serde_json::from_str::<AudioFileId>("\"kick.wav\"").is_err());
    }

    #[test]
    fn a_path_has_one_id() {
        let audio = AudioBuffer::from_stereo(48_000, vec![0.0; 8], vec![0.0; 8]);
        let mut files = AudioFiles::default();
        let a = files.add("/a.wav".into(), &audio);
        assert_eq!(files.add("/a.wav".into(), &audio), a);
        assert_ne!(files.add("/b.wav".into(), &audio), a);
    }

    #[cfg(unix)]
    #[test]
    fn relative_paths() {
        let relative = |to: &str| relative_path(Path::new("/music/Song"), Path::new(to));
        assert_eq!(relative("/music/Song/Media/a.wav").unwrap(), "Media/a.wav");
        assert_eq!(relative("/music/loops/a.wav").unwrap(), "../loops/a.wav");
        assert_eq!(relative("/a.wav").unwrap(), "../../a.wav");
        assert_eq!(relative("a.wav"), None);
    }
}
