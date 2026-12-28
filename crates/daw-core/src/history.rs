//! Global snapshot-based Undo/Redo history with focus targets so the UI can
//! automatically switch views and scroll to the affected track, clip, note, or device.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::device_history::ParamChange;
use crate::model::{ClipId, DeviceId, MidiNote, NoteKey, Project, TrackId};

/// Maximum number of undo steps retained in memory.
pub const DEFAULT_MAX_HISTORY: usize = 128;

/// Describes what part of the project an edit touched so Undo/Redo can switch
/// to and scroll the relevant view into sight.
#[derive(Debug, Clone, PartialEq)]
pub enum FocusTarget {
    /// Project-wide change (e.g., BPM).
    Global,
    /// A track was added, deleted, reordered, or its mixer controls changed.
    Track { track_id: TrackId },
    /// A clip was added, deleted, moved, or resized.
    Clip {
        track_id: TrackId,
        clip_id: ClipId,
        start_beat: f64,
    },
    /// MIDI notes, possibly of several clips, were added, deleted, moved, or resized. The clip,
    /// pitch and start are those of the note to show.
    MidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        pitch: u8,
        start_beat: f64,
        notes: Vec<NoteKey>,
    },
    /// A device/plugin on a track was inserted, removed, or bypassed.
    Device {
        track_id: TrackId,
        device_id: DeviceId,
    },
}

impl FocusTarget {
    /// Show the note `shown` of `project`, and select `notes`.
    pub fn midi_notes(project: &Project, shown: NoteKey, notes: Vec<NoteKey>) -> Self {
        let NoteKey { track_id, clip_id, .. } = shown;
        match project.midi_note(shown) {
            Some(&MidiNote { pitch, start_beat, .. }) => {
                Self::MidiNote { track_id, clip_id, pitch, start_beat, notes }
            }
            None => Self::Clip { track_id, clip_id, start_beat: 0.0 },
        }
    }
}

/// Serialized plugin settings by device.
pub type DeviceStates = HashMap<DeviceId, Vec<u8>>;

/// A change of the project that becomes one undo step.
#[derive(Debug, Clone)]
pub struct Edit {
    pub label: String,
    /// The project without the change.
    pub before: Project,
    pub focus_before: FocusTarget,
    pub focus_after: FocusTarget,
    /// Settings of the devices that the edit removes, to bring them back with undo.
    pub device_states_before: DeviceStates,
    /// Settings of the devices that the edit adds.
    pub device_states_after: DeviceStates,
}

impl Edit {
    pub fn new(label: impl Into<String>, before: Project, focus: FocusTarget) -> Self {
        Self {
            label: label.into(),
            before,
            focus_before: focus.clone(),
            focus_after: focus,
            device_states_before: DeviceStates::new(),
            device_states_after: DeviceStates::new(),
        }
    }

    /// Show `focus` after the edit or redo, instead of what undo shows.
    pub fn then_focus(mut self, focus: FocusTarget) -> Self {
        self.focus_after = focus;
        self
    }

    pub fn device_states(mut self, before: DeviceStates, after: DeviceStates) -> Self {
        self.device_states_before = before;
        self.device_states_after = after;
        self
    }
}

/// A plugin parameter changed as part of a project edit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceParamChange {
    pub device_id: DeviceId,
    pub change: ParamChange,
}

/// A single reversible edit captured as before/after `Arc<Project>` snapshots.
///
/// Adjacent history entries share unchanged `Arc<Project>` and plugin state blobs,
/// avoiding duplicated RAM across the undo stack.
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub label: String,
    pub before: Arc<Project>,
    pub after: Arc<Project>,
    pub focus_before: FocusTarget,
    pub focus_after: FocusTarget,
    /// Optional serialized plugin state blobs keyed by `DeviceId` captured
    /// before/after an edit so undoing a device removal can restore its patch.
    pub device_states_before: Arc<HashMap<DeviceId, Vec<u8>>>,
    pub device_states_after: Arc<HashMap<DeviceId, Vec<u8>>>,
    /// Live plugin parameters set by this edit.
    pub param_changes: Vec<DeviceParamChange>,
    /// Monotonic revision ID of the `before` state.
    pub rev_before: u64,
    /// Monotonic revision ID of the `after` state.
    pub rev_after: u64,
}

/// Result returned when applying an undo or redo step.
#[derive(Debug, Clone)]
pub struct HistoryRestore {
    pub label: String,
    pub project: Project,
    pub focus: FocusTarget,
    pub device_states: HashMap<DeviceId, Vec<u8>>,
    /// Parameters to move from `before` to `after`. Any parameter no longer at `before` was
    /// changed since and must be left alone.
    pub param_changes: Vec<DeviceParamChange>,
}

/// Global DAW undo/redo manager with clean/dirty revision tracking.
#[derive(Debug, Clone)]
pub struct UndoHistory {
    undo_stack: VecDeque<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    max_entries: usize,
    next_rev: u64,
    current_rev: u64,
    saved_rev: u64,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoHistory {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_HISTORY)
    }

    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            max_entries: max_entries.max(1),
            next_rev: 1,
            current_rev: 0,
            saved_rev: 0,
        }
    }

    /// Clear all history and mark the current state as clean (e.g., on New or Open).
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.next_rev = 1;
        self.current_rev = 0;
        self.saved_rev = 0;
    }

    /// Mark the current revision as saved (clears the dirty flag).
    pub fn mark_saved(&mut self) {
        self.mark_saved_at(self.current_rev);
    }

    /// Mark what the project was at `revision` as saved.
    pub fn mark_saved_at(&mut self, revision: u64) {
        self.saved_rev = revision;
    }

    /// Changes with every edit, undo and redo.
    #[inline]
    pub fn revision(&self) -> u64 {
        self.current_rev
    }

    /// Whether the project has unsaved modifications relative to the last save/open/new.
    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.current_rev != self.saved_rev
    }

    #[inline]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    #[inline]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo_stack.back().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo_stack.last().map(|e| e.label.as_str())
    }

    /// Record a completed edit that made the project `after`. Clears the redo stack and advances
    /// the revision.
    ///
    /// The kept states share the decoded source audio but not the rendered (warped, transposed)
    /// buffers: almost every step has other ones, and together they would fill the memory.
    pub fn push(&mut self, edit: Edit, mut after: Project) {
        let Edit {
            label,
            mut before,
            focus_before,
            focus_after,
            device_states_before,
            device_states_after,
        } = edit;
        for (_, _, audio) in before.audio_clips_mut().chain(after.audio_clips_mut()) {
            audio.drop_render();
        }
        let rev_before = self.current_rev;
        let rev_after = self.next_rev;
        self.next_rev += 1;
        self.current_rev = rev_after;

        self.redo_stack.clear();
        self.undo_stack.push_back(HistoryEntry {
            label,
            before: Arc::new(before),
            after: Arc::new(after),
            focus_before,
            focus_after,
            device_states_before: Arc::new(device_states_before),
            device_states_after: Arc::new(device_states_after),
            param_changes: Vec::new(),
            rev_before,
            rev_after,
        });

        if self.undo_stack.len() > self.max_entries {
            self.undo_stack.pop_front();
        }
    }

    /// Record a step that only sets live plugin parameters.
    pub fn push_param_changes(
        &mut self,
        label: impl Into<String>,
        project: Project,
        focus: FocusTarget,
        param_changes: Vec<DeviceParamChange>,
    ) {
        self.push(Edit::new(label, project.clone(), focus), project);
        if let Some(entry) = self.undo_stack.back_mut() {
            entry.param_changes = param_changes;
        }
    }

    /// Labels of the most recent undoable steps, newest first.
    pub fn undo_labels(&self) -> impl Iterator<Item = &str> {
        self.undo_stack.iter().rev().map(|e| e.label.as_str())
    }

    /// Store the final state of devices that the last [`Self::undo`] removed, so redo brings
    /// them back as they were rather than as they were first added.
    pub fn keep_states_for_redo(&mut self, states: HashMap<DeviceId, Vec<u8>>) {
        if let Some(entry) = self.redo_stack.last_mut() {
            Arc::make_mut(&mut entry.device_states_after).extend(states);
        }
    }

    /// Counterpart of [`Self::keep_states_for_redo`] for devices the last [`Self::redo`] removed.
    pub fn keep_states_for_undo(&mut self, states: HashMap<DeviceId, Vec<u8>>) {
        if let Some(entry) = self.undo_stack.back_mut() {
            Arc::make_mut(&mut entry.device_states_before).extend(states);
        }
    }

    /// Pop the most recent edit and return the project state + focus target to restore.
    pub fn undo(&mut self) -> Option<HistoryRestore> {
        let entry = self.undo_stack.pop_back()?;
        self.current_rev = entry.rev_before;
        let restore = HistoryRestore {
            label: entry.label.clone(),
            project: (*entry.before).clone(),
            focus: entry.focus_before.clone(),
            device_states: (*entry.device_states_before).clone(),
            param_changes: entry
                .param_changes
                .iter()
                .map(|c| DeviceParamChange {
                    change: ParamChange {
                        id: c.change.id,
                        before: c.change.after,
                        after: c.change.before,
                    },
                    ..*c
                })
                .collect(),
        };
        self.redo_stack.push(entry);
        Some(restore)
    }

    /// Re-apply the most recently undone edit and return the project state + focus target.
    pub fn redo(&mut self) -> Option<HistoryRestore> {
        let entry = self.redo_stack.pop()?;
        self.current_rev = entry.rev_after;
        let restore = HistoryRestore {
            label: entry.label.clone(),
            project: (*entry.after).clone(),
            focus: entry.focus_after.clone(),
            device_states: (*entry.device_states_after).clone(),
            param_changes: entry.param_changes.clone(),
        };
        self.undo_stack.push_back(entry);
        Some(restore)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioBuffer;
    use crate::model::{AudioClip, ClipKind, MidiClip, TrackKind};

    #[test]
    fn undo_redo_tracks_dirty_state_and_focus_targets() {
        let mut history = UndoHistory::new();
        assert!(!history.is_dirty());
        assert!(!history.can_undo());
        assert!(!history.can_redo());

        let p0 = Project::new_default(48_000);
        let mut p1 = p0.clone();
        let tid = p1.tracks[0].id;
        let cid1 = p1
            .add_clip(
                tid,
                "Clip 1",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip::new(Vec::new())),
            )
            .unwrap();
        history.push(Edit::new("Add Clip 1", p0.clone(), FocusTarget::Track { track_id: tid })
        .then_focus(FocusTarget::Clip {
                track_id: tid,
                clip_id: cid1,
                start_beat: 0.0,
            }), p1.clone());
        assert!(history.is_dirty());

        // Second edit on another track/clip
        let mut p2 = p1.clone();
        let tid2 = p2.add_track(TrackKind::Midi, Some("3 MIDI".into()));
        let cid2 = p2
            .add_clip(
                tid2,
                "Clip 2",
                8.0,
                4.0,
                ClipKind::Midi(MidiClip::new(Vec::new())),
            )
            .unwrap();
        history.push(Edit::new(
            "Add Clip 2",
            p1.clone(),
            FocusTarget::Clip {
                track_id: tid,
                clip_id: cid1,
                start_beat: 0.0,
            },
        )
        .then_focus(FocusTarget::Clip {
                track_id: tid2,
                clip_id: cid2,
                start_beat: 8.0,
            }), p2.clone());

        // Undo second edit -> returns focus to Clip 1
        let r1 = history.undo().unwrap();
        assert_eq!(r1.project.tracks.len(), p1.tracks.len());
        assert_eq!(
            r1.focus,
            FocusTarget::Clip {
                track_id: tid,
                clip_id: cid1,
                start_beat: 0.0,
            }
        );
        assert!(history.is_dirty());

        // Undo first edit -> back to saved revision 0, so clean again!
        let r0 = history.undo().unwrap();
        assert_eq!(r0.project.tracks[0].clips.len(), 0);
        assert!(!history.is_dirty());

        // Redo first edit -> dirty again, focuses Clip 1
        let redo1 = history.redo().unwrap();
        assert!(history.is_dirty());
        assert_eq!(
            redo1.focus,
            FocusTarget::Clip {
                track_id: tid,
                clip_id: cid1,
                start_beat: 0.0,
            }
        );

        // Mark saved at revision 1, then redo -> dirty, then undo -> clean
        history.mark_saved();
        assert!(!history.is_dirty());
        let redo2 = history.redo().unwrap();
        assert!(history.is_dirty());
        assert_eq!(
            redo2.focus,
            FocusTarget::Clip {
                track_id: tid2,
                clip_id: cid2,
                start_beat: 8.0,
            }
        );
        let _ = history.undo().unwrap();
        assert!(!history.is_dirty());
    }

    #[test]
    fn kept_steps_do_not_hold_rendered_audio() {
        let silence = || Arc::new(AudioBuffer::from_stereo(48_000, vec![0.0; 64], vec![0.0; 64]));
        let (source, rendered) = (silence(), silence());
        let mut audio = AudioClip::new(Arc::clone(&source), "loop.wav".into(), None);
        audio.buffer = Arc::clone(&rendered);

        let mut project = Project::new_default(48_000);
        let track = project.add_track(TrackKind::Audio, None);
        project.add_clip(track, "Loop", 0.0, 4.0, ClipKind::Audio(audio)).unwrap();

        let mut history = UndoHistory::new();
        let focus = FocusTarget::Global;
        history.push(Edit::new("Edit", project.clone(), focus), project);
        assert_eq!(Arc::strong_count(&rendered), 1);

        let mut restored = history.undo().unwrap().project;
        let (_, _, audio) = restored.audio_clips_mut().next().unwrap();
        assert!(Arc::ptr_eq(&audio.buffer, &source));
    }

    #[test]
    fn param_steps_reverse_on_undo_and_removed_devices_keep_their_latest_state() {
        let mut history = UndoHistory::new();
        let project = Project::new_default(48_000);
        let device_id = DeviceId(9);
        let step = |before, after| DeviceParamChange {
            device_id,
            change: ParamChange { id: 3, before, after },
        };
        history.push_param_changes(
            "Set Parameters",
            project,
            FocusTarget::Global,
            vec![step(0.2, 0.8)],
        );
        assert_eq!(history.undo().unwrap().param_changes, vec![step(0.8, 0.2)]);
        history.keep_states_for_redo(HashMap::from([(device_id, vec![7])]));
        let redo = history.redo().unwrap();
        assert_eq!(redo.param_changes, vec![step(0.2, 0.8)]);
        assert_eq!(redo.device_states[&device_id], vec![7]);
    }
}
