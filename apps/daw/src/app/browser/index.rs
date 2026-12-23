//! Index of the audio and MIDI files in one browser folder, built off the UI thread.

use std::path::{Path, PathBuf};

use daw_engine::{is_audio_file, is_midi_file};
use gpui_kit::SharedString;

/// Files indexed per folder, so that adding a whole disk cannot exhaust memory.
pub const MAX_FILES: usize = 100_000;
const MAX_DEPTH: u16 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    Audio,
    Midi,
}

#[derive(Debug, Clone)]
pub struct FolderEntry {
    pub name: SharedString,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub depth: u16,
    /// Index after the last entry inside this folder (after itself for files).
    end: usize,
    /// Lowercase name.
    search: Box<str>,
}

/// Every file with the folders leading to it, parents first, folders before files.
#[derive(Debug, Default)]
pub struct FolderIndex {
    pub entries: Vec<FolderEntry>,
    pub truncated: bool,
}

impl FolderIndex {
    pub fn scan(root: &Path) -> std::io::Result<Self> {
        std::fs::read_dir(root)?;
        let mut index = Self::default();
        let mut files_left = MAX_FILES;
        index.scan_dir(root, 0, &mut files_left);
        Ok(index)
    }

    fn scan_dir(&mut self, dir: &Path, depth: u16, files_left: &mut usize) {
        // Folders that cannot be read are left out, like empty ones.
        let Ok(children) = std::fs::read_dir(dir) else {
            return;
        };
        let mut found: Vec<FolderEntry> = children
            .flatten()
            .filter_map(|child| {
                let path = child.path();
                let name = child.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    return None;
                }
                let file_type = child.file_type().ok()?;
                // Linked folders are not followed: they may lead back here.
                let kind = if file_type.is_dir() {
                    EntryKind::Folder
                } else if !path.is_file() {
                    return None;
                } else if is_audio_file(&path) {
                    EntryKind::Audio
                } else if is_midi_file(&path) {
                    EntryKind::Midi
                } else {
                    return None;
                };
                Some(FolderEntry {
                    search: name.to_lowercase().into(),
                    name: name.into(),
                    path,
                    kind,
                    depth,
                    end: 0,
                })
            })
            .collect();
        found.sort_unstable_by(|a, b| {
            let is_file = |e: &FolderEntry| e.kind != EntryKind::Folder;
            (is_file(a), &a.search).cmp(&(is_file(b), &b.search))
        });

        for entry in found {
            let ix = self.entries.len();
            if entry.kind == EntryKind::Folder {
                if depth >= MAX_DEPTH {
                    continue;
                }
                let path = entry.path.clone();
                self.entries.push(entry);
                self.scan_dir(&path, depth + 1, files_left);
                if self.entries.len() == ix + 1 {
                    self.entries.pop();
                    continue;
                }
            } else {
                if *files_left == 0 {
                    self.truncated = true;
                    return;
                }
                *files_left -= 1;
                self.entries.push(entry);
            }
            self.entries[ix].end = self.entries.len();
        }
    }

    /// Entries visible in the folder tree while only folders passing `is_open` show their content.
    pub fn tree(&self, is_open: impl Fn(&Path) -> bool) -> impl Iterator<Item = usize> {
        let mut next = 0;
        std::iter::from_fn(move || {
            let ix = next;
            let entry = self.entries.get(ix)?;
            next = if entry.kind == EntryKind::Folder && !is_open(&entry.path) {
                entry.end
            } else {
                ix + 1
            };
            Some(ix)
        })
    }

    /// Files of `kind`, or of any kind without it, whose names match `query`.
    pub fn files<'a>(
        &'a self,
        kind: Option<EntryKind>,
        query: &'a SearchQuery,
    ) -> impl Iterator<Item = usize> + 'a {
        let is_listed =
            move |e: &FolderEntry| kind.map_or(e.kind != EntryKind::Folder, |kind| e.kind == kind);
        self.entries
            .iter()
            .enumerate()
            .filter(move |(_, e)| is_listed(e) && query.matches(&e.search))
            .map(|(ix, _)| ix)
    }
}

/// Search text split into terms that must all be found, in any order.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery(Vec<String>);

impl SearchQuery {
    pub fn new(text: &str) -> Self {
        Self(
            text.to_lowercase()
                .split_whitespace()
                .map(Into::into)
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `text` must be lowercase.
    pub fn matches(&self, text: &str) -> bool {
        self.0.iter().all(|term| text.contains(term.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_only_folders_that_lead_to_supported_files() {
        let root = std::env::temp_dir().join(format!("daw-browser-index-{}", std::process::id()));
        for (dir, files) in [
            (
                "Drums/Kicks",
                &["b Kick.wav", "A kick.AIFF", ".hidden.wav"][..],
            ),
            ("Drums/Docs", &["readme.txt"]),
            ("", &["groove.mid", "cover.png"]),
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            for file in files {
                std::fs::write(root.join(dir).join(file), "").unwrap();
            }
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, root.join("Drums/loop")).unwrap();

        let index = FolderIndex::scan(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let index = index.unwrap();
        let names = |ixs: Vec<usize>| -> Vec<String> {
            let name = |ix: usize| index.entries[ix].name.to_string();
            ixs.into_iter().map(name).collect()
        };

        assert!(!index.truncated);
        assert_eq!(
            names(index.tree(|_| false).collect()),
            ["Drums", "groove.mid"]
        );
        assert_eq!(
            names(index.tree(|_| true).collect()),
            ["Drums", "Kicks", "A kick.AIFF", "b Kick.wav", "groove.mid"]
        );
        let search = |text: &str| {
            let query = SearchQuery::new(text);
            names(index.files(None, &query).collect())
        };
        assert_eq!(search("WAV kick"), ["b Kick.wav"]);
        assert_eq!(search("").len(), 3);
        assert!(search("drums").is_empty());
        let midi = index.files(Some(EntryKind::Midi), &SearchQuery::default()).collect();
        assert_eq!(names(midi), ["groove.mid"]);
        assert!(FolderIndex::scan(&root).is_err());
    }
}
