//! Whether a drag changed the project.

use daw_core::{ClipKind, DawHost, FocusTarget, MidiNote, NoteKey, Project};

use super::DragState;
use super::super::DawApp;

impl<H: DawHost> DawApp<H> {
    pub(super) fn evaluate_drag_change(&self, drag: DragState, before: &Project) -> (bool, FocusTarget) {
        if let Some(focus) = self.copies_focus(drag) {
            return (true, focus);
        }
        match drag {
            DragState::Volume { track_id, .. } => {
                let old_v = before.track(track_id).map(|t| t.volume).unwrap_or(0.0);
                let new_v = self
                    .project
                    .track(track_id)
                    .map(|t| t.volume)
                    .unwrap_or(0.0);
                (
                    (old_v - new_v).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Pan { track_id, .. } => {
                let old_p = before.track(track_id).map(|t| t.pan).unwrap_or(0.0);
                let new_p = self.project.track(track_id).map(|t| t.pan).unwrap_or(0.0);
                (
                    (old_p - new_p).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Send {
                track_id,
                return_id,
                ..
            } => {
                let get_send = |p: &Project| {
                    p.track(track_id)
                        .and_then(|t| t.sends.iter().find(|s| s.return_id == return_id))
                        .map(|s| s.amount)
                        .unwrap_or(0.0)
                };
                (
                    (get_send(before) - get_send(&self.project)).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Bpm { .. } => (
                (before.bpm - self.project.bpm).abs() > 1e-4,
                FocusTarget::Global,
            ),
            DragState::LoopRegion(_) => (
                (before.loop_start_beat - self.project.loop_start_beat).abs() > 1e-6
                    || (before.loop_length_beats - self.project.loop_length_beats).abs() > 1e-6,
                FocusTarget::Global,
            ),
            DragState::MoveClip {
                track_id, clip_id, ..
            }
            | DragState::ResizeClipLeft {
                track_id, clip_id, ..
            }
            | DragState::ResizeClipRight {
                track_id, clip_id, ..
            }
            | DragState::ClipRegion {
                track_id, clip_id, ..
            } => {
                let old_c = before.clip(track_id, clip_id);
                let new_c = self.project.clip(track_id, clip_id);
                match (old_c, new_c) {
                    (Some(a), Some(b)) => {
                        let offset_changed = match (&a.kind, &b.kind) {
                            (ClipKind::Audio(aa), ClipKind::Audio(bb)) => {
                                (aa.offset_secs - bb.offset_secs).abs() > 1e-5
                                    || (aa.offset_beats - bb.offset_beats).abs() > 1e-5
                            }
                            (ClipKind::Midi(aa), ClipKind::Midi(bb)) => {
                                (aa.offset_beats - bb.offset_beats).abs() > 1e-5
                            }
                            _ => false,
                        };
                        let changed = (a.start_beat - b.start_beat).abs() > 1e-4
                            || (a.length_beats - b.length_beats).abs() > 1e-4
                            || (a.loop_length_beats - b.loop_length_beats).abs() > 1e-4
                            || offset_changed;
                        (
                            changed,
                            FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat: b.start_beat,
                            },
                        )
                    }
                    _ => (false, FocusTarget::Track { track_id }),
                }
            }
            DragState::DragWarpMarker {
                track_id, clip_id, ..
            }
            | DragState::DragClipParam {
                track_id, clip_id, ..
            } => {
                let old_c = before.clip(track_id, clip_id);
                let new_c = self.project.clip(track_id, clip_id);
                match (old_c, new_c) {
                    (Some(a), Some(b)) => {
                        let changed = match (&a.kind, &b.kind) {
                            (ClipKind::Audio(aa), ClipKind::Audio(bb)) => {
                                aa.warp != bb.warp
                                    || (aa.gain - bb.gain).abs() > 1e-5
                                    || (aa.transpose_semitones - bb.transpose_semitones).abs() > 1e-4
                            }
                            _ => false,
                        };
                        (
                            changed,
                            FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat: b.start_beat,
                            },
                        )
                    }
                    _ => (false, FocusTarget::Track { track_id }),
                }
            }
            DragState::MoveMidiNote { key, has_dragged, .. }
            | DragState::ResizeMidiNote { key, has_dragged, .. } => {
                if !has_dragged {
                    return (false, FocusTarget::Global);
                }
                self.dragged_notes_change(key, before, |a, b| {
                    a.pitch != b.pitch
                        || (a.start_beat - b.start_beat).abs() > 1e-4
                        || (a.duration_beats - b.duration_beats).abs() > 1e-4
                })
            }
            DragState::DrawMidiNote { key, .. } => {
                let drawn = self.drag.notes.iter().map(|&(key, _)| key).collect();
                (true, FocusTarget::midi_notes(&self.project, key, drawn))
            }
            DragState::AutomationPoint {
                track_id, target, ..
            }
            | DragState::AutomationCurve {
                track_id, target, ..
            } => (
                self.automation_drag_changed(track_id, target, before),
                FocusTarget::Track { track_id },
            ),
            DragState::EditMidiLaneMarker {
                track_id,
                clip_id,
                note_idx,
                ..
            } => {
                let key = NoteKey { track_id, clip_id, index: note_idx };
                self.dragged_notes_change(key, before, |a, b| {
                    a.velocity != b.velocity
                        || a.release_velocity != b.release_velocity
                        || (a.probability - b.probability).abs() > 1e-4
                })
            }
            DragState::Envelope { .. } | DragState::DrawEnvelopes { .. } => {
                self.expression_change(before)
            }
            DragState::DrawMidiLane {
                track_id, clip_id, ..
            } => {
                let changed = match (
                    before.clip(track_id, clip_id),
                    self.project.clip(track_id, clip_id),
                ) {
                    (Some(a), Some(b)) => match (&a.kind, &b.kind) {
                        (ClipKind::Midi(ma), ClipKind::Midi(mb)) => ma.notes != mb.notes,
                        _ => false,
                    },
                    _ => false,
                };
                (
                    changed,
                    FocusTarget::Clip {
                        track_id,
                        clip_id,
                        start_beat: 0.0,
                    },
                )
            }
            // These change the project, or a plugin, when they are done.
            DragState::MoveTrack { .. }
            | DragState::DeviceControl { .. }
            | DragState::ResizeDevices { .. }
            | DragState::PanViewport { .. }
            | DragState::MetronomeVolume { .. }
            | DragState::PreviewVolume { .. }
            | DragState::ScrubPlayhead { .. }
            | DragState::SelectTimeRange { .. }
            | DragState::MarqueeSelectNotes { .. }
            | DragState::MarqueeSelectClips { .. }
            | DragState::AuditionPianoKey { .. }
            | DragState::ResizeTrackHeight { .. }
            | DragState::ResizeClipBars { .. }
            | DragState::Scroll { .. }
            | DragState::AdjustMidiLaneRandomAmount { .. } => (false, FocusTarget::Global),
        }
    }

    /// Whether any dragged note, `grabbed` among them, `differs` from before, and how to show it.
    fn dragged_notes_change(
        &self,
        grabbed: NoteKey,
        before: &Project,
        differs: impl Fn(&MidiNote, &MidiNote) -> bool,
    ) -> (bool, FocusTarget) {
        let notes: Vec<NoteKey> = self.drag.notes.iter().map(|&(key, _)| key).collect();
        let changed = notes.iter().any(|&key| {
            let (old, new) = (before.midi_note(key), self.project.midi_note(key));
            matches!((old, new), (Some(old), Some(new)) if differs(&old, &new))
        });
        (changed, FocusTarget::midi_notes(&self.project, grabbed, notes))
    }
}
