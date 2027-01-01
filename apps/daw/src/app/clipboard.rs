//! Copy, paste, duplicate and delete of whatever is selected.

use std::collections::BTreeSet;

use daw_core::{
    AudioFiles, AutomationLane, Clip, ClipId, ClipKind, ClipTimeline, DawHost, DeviceId, DeviceSlot,
    DeviceStates, Edit, FocusTarget,
    MIN_LENGTH_BEATS, MidiNote, NoteKey, TrackId, TrackKind,
};
use gpui_kit::*;

use super::{ActivePanel, DawApp, EditedClip, TimeSelection};

/// Envelope sections copied with clips: relative `offset`, `length`, and per-lane points.
#[derive(Debug, Clone)]
pub struct AutomationSection {
    pub offset: f64,
    pub length: f64,
    pub lanes: Vec<AutomationLane>,
}

/// One track's clips and automation inside a copied Arrangement time frame or clip selection.
#[derive(Debug, Clone)]
pub struct CopiedTrackSlice {
    /// Relative track index offset from the topmost selected track (`0` for single-track copies).
    pub track_offset: usize,
    pub kind: TrackKind,
    /// Clips with `start_beat` relative to the copied frame's start.
    pub clips: Vec<Clip>,
    /// Envelope sections with `offset` relative to the copied frame's start.
    pub automation: Vec<AutomationSection>,
}

/// Notes that copying and duplicating in the Piano Roll are about, and the time they take.
pub(super) struct NoteSelection {
    /// Of the Clip Detail.
    pub timeline: ClipTimeline,
    /// Each with the beat of the Clip Detail at which it starts.
    notes: Vec<(NoteKey, MidiNote, f64)>,
    /// In beats of the Clip Detail.
    pub start: f64,
    pub length: f64,
    /// The time selection, if there is one.
    range: Option<TimeSelection>,
}

/// From the start of the first note to the end of the last.
fn notes_span(notes: &[(NoteKey, MidiNote, f64)]) -> Option<(f64, f64)> {
    let start = notes.iter().map(|&(_, _, start)| start).min_by(f64::total_cmp)?;
    let ends = notes.iter().map(|(_, note, start)| start + note.duration_beats);
    Some((start, ends.max_by(f64::total_cmp)?))
}

/// A device and the settings of its plugin.
pub(super) type CopiedDevice = (DeviceSlot, Option<Vec<u8>>);

fn with_settings(slots: Vec<DeviceSlot>, mut states: DeviceStates) -> Vec<CopiedDevice> {
    let copied = |slot: DeviceSlot| {
        let state = states.remove(&slot.id);
        (slot, state)
    };
    slots.into_iter().map(copied).collect()
}

/// Internal DAW clipboard for Copy / Paste of clip selections, full clips, MIDI notes, or devices.
#[derive(Debug, Clone)]
pub enum DawClipboard {
    Clips {
        length_beats: f64,
        tracks: Vec<CopiedTrackSlice>,
        /// Where the audio is, as another project may be open when pasting.
        audio_files: AudioFiles,
    },
    /// Envelopes of one or more automation lanes over a time range (points relative to
    /// its start), in lane order.
    Automation {
        length_beats: f64,
        lanes: Vec<AutomationLane>,
    },
    MidiNotes {
        /// Where each was copied from, and what. It starts relative to what was copied, before it
        /// if it began before the time selection.
        notes: Vec<(NoteKey, MidiNote)>,
        /// The active clip they were copied beside. Notes of several clips only go back to them as
        /// long as it stays active. `None` in other projects, which use the same clip ids for other
        /// clips.
        active_clip: Option<(TrackId, ClipId)>,
        /// When copied from a Piano Roll timespan selection, preserves the frame duration
        /// (including leading/trailing silence) so Paste stays grid-aligned.
        frame_length_beats: Option<f64>,
    },
    /// Devices in the order of their chain, each with the settings of its plugin.
    Devices(Vec<CopiedDevice>),
}

impl<H: DawHost> DawApp<H> {
    /// Copy the selected devices, active time-range selection, selected clips, or selected MIDI
    /// notes.
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        if self.selection.devices_active {
            self.copy_devices(&self.selected_devices(), cx);
            return;
        }
        // 1. Piano roll MIDI notes / timespan when ClipDetail is active
        if self.active_panel == ActivePanel::ClipDetail
            && let Some(selection) = self.note_selection()
        {
            let relative = |(key, note, start): (NoteKey, MidiNote, f64)| {
                (key, MidiNote { start_beat: start - selection.start, ..note })
            };
            let notes: Vec<_> = selection.notes.into_iter().map(relative).collect();
            let count = notes.len();
            let frame_length_beats = selection.range.map(|_| selection.length);
            self.status_message = Some(match frame_length_beats {
                Some(length) => format!("Copied {count} note(s) ({length:.2} beat frame)"),
                None => format!("Copied {count} note(s)"),
            });
            self.clipboard = Some(DawClipboard::MidiNotes {
                notes,
                active_clip: self.project.selected_clip,
                frame_length_beats,
            });
            cx.notify();
            return;
        }

        // 2. Active time-range selection on one or more tracks (or inside one automation lane)
        let range = self.selection.time.filter(|s| s.is_range() && !self.is_about_clip_bars());
        if let Some(sel) = range {
            if sel.lane.is_some() {
                self.copy_lane_selection(sel, cx);
                return;
            }
            let track_ids = self.time_selection_track_ids(&sel);
            let base_idx = track_ids
                .first()
                .and_then(|&tid| self.project.tracks.iter().position(|t| t.id == tid));
            if let Some(base_idx) = base_idx {
                let len = sel.end() - sel.start();
                let mut tracks = Vec::with_capacity(track_ids.len());
                let mut any_content = false;
                for tid in track_ids {
                    let Some(idx) = self.project.tracks.iter().position(|t| t.id == tid) else {
                        continue;
                    };
                    let kind = self.project.tracks[idx].kind;
                    let clips = self.project.extract_track_range(tid, sel.start(), sel.end());
                    let automation =
                        self.clip_automation_sections(&[(tid, sel.start(), len)], sel.start());
                    if !clips.is_empty() || !automation.is_empty() {
                        any_content = true;
                    }
                    tracks.push(CopiedTrackSlice {
                        track_offset: idx.saturating_sub(base_idx),
                        kind,
                        clips,
                        automation,
                    });
                }
                if any_content && !tracks.is_empty() {
                    self.clipboard = Some(DawClipboard::Clips {
                        length_beats: len,
                        tracks,
                        audio_files: self.project.audio_files.clone(),
                    });
                    self.status_message = Some(format!("Copied {:.2} beat selection", len));
                    cx.notify();
                    return;
                }
            }
        }

        // 3. Selected clip(s) in Arrangement
        let clip_keys = self.clips_to_edit();
        if !clip_keys.is_empty() {
            let mut min_start = f64::INFINITY;
            let mut max_end = 0.0f64;
            let mut per_track: std::collections::BTreeMap<
                usize,
                (TrackKind, Vec<Clip>, Vec<(TrackId, f64, f64)>),
            > = std::collections::BTreeMap::new();
            for (tid, cid) in clip_keys {
                if let (Some(idx), Some(clip)) = (
                    self.project.tracks.iter().position(|t| t.id == tid),
                    self.project.clip(tid, cid),
                ) {
                    let kind = self.project.tracks[idx].kind;
                    min_start = min_start.min(clip.start_beat);
                    max_end = max_end.max(clip.start_beat + clip.length_beats);
                    let entry = per_track
                        .entry(idx)
                        .or_insert_with(|| (kind, Vec::new(), Vec::new()));
                    entry.1.push(clip.clone());
                    entry.2.push((tid, clip.start_beat, clip.length_beats));
                }
            }
            if let Some(&base_idx) = per_track.keys().next() {
                if min_start.is_finite() {
                    let mut total_count = 0usize;
                    let mut tracks = Vec::with_capacity(per_track.len());
                    for (idx, (kind, mut clips, ranges)) in per_track {
                        for c in &mut clips {
                            c.start_beat = (c.start_beat - min_start).max(0.0);
                        }
                        total_count += clips.len();
                        let automation = self.clip_automation_sections(&ranges, min_start);
                        tracks.push(CopiedTrackSlice {
                            track_offset: idx - base_idx,
                            kind,
                            clips,
                            automation,
                        });
                    }
                    if total_count > 0 {
                        self.clipboard = Some(DawClipboard::Clips {
                            length_beats: (max_end - min_start).max(MIN_LENGTH_BEATS),
                            tracks,
                            audio_files: self.project.audio_files.clone(),
                        });
                        self.status_message = Some(format!("Copied {total_count} clip(s)"));
                        cx.notify();
                    }
                }
            }
        }
    }

    /// The notes that copying and duplicating in the Piano Roll are about: the selected ones or,
    /// without any, those within the time selection.
    pub(super) fn note_selection(&self) -> Option<NoteSelection> {
        self.project.edited_clips().next()?;
        let timeline = self.detail_timeline()?;
        let clips = self.editable_clips();
        let selected = clips.iter().flat_map(|clip| {
            clip.selected_notes().map(|(key, note)| (key, note.clone(), clip.offset + note.start_beat))
        });
        let mut notes: Vec<_> = selected.collect();

        let range = self.detail_time_selection().filter(|s| s.is_range() && s.lane.is_none());
        let (start, end) = match range {
            Some(sel) => {
                let start = timeline.to_content(sel.start()).max(0.0);
                let end = timeline.to_content(sel.end());
                if end - start <= 1e-4 {
                    return None;
                }
                if notes.is_empty() {
                    let within = self.editable_notes().filter(|(_, _, (note_start, note_end))| {
                        *note_end > start + 1e-4 && *note_start < end - 1e-4
                    });
                    notes = within.map(|(key, note, (start, _))| (key, note.clone(), start)).collect();
                }
                (start, end)
            }
            None => notes_span(&notes)?,
        };
        Some(NoteSelection {
            timeline,
            notes,
            start,
            length: (end - start).max(MIN_LENGTH_BEATS),
            range,
        })
    }

    /// Copy devices of one track with their settings.
    pub fn copy_devices(&mut self, devices: &[DeviceId], cx: &mut Context<Self>) {
        let slots = self.slots_of(devices);
        let states = self.capture_device_states(devices);
        self.keep_devices("Copied", slots, states, cx);
    }

    /// Copy devices of one track with their settings and remove them.
    pub fn cut_devices(&mut self, devices: &[DeviceId], cx: &mut Context<Self>) {
        let track = devices.first().and_then(|id| self.project.track_of_device(*id));
        if let Some(track_id) = track.map(|t| t.id) {
            let slots = self.slots_of(devices);
            let states = self.remove_devices("Cut", track_id, devices, cx);
            self.keep_devices("Cut", slots, states, cx);
        }
    }

    /// Put devices in the clipboard.
    fn keep_devices(
        &mut self,
        done: &str,
        slots: Vec<DeviceSlot>,
        states: DeviceStates,
        cx: &mut Context<Self>,
    ) {
        self.status_message = Some(match &slots[..] {
            [] => return,
            [slot] => format!("{done} {}", slot.name),
            several => format!("{done} {} devices", several.len()),
        });
        self.add_plugin_issues_to_status();
        self.clipboard = Some(DawClipboard::Devices(with_settings(slots, states)));
        cx.notify();
    }

    fn slots_of(&self, devices: &[DeviceId]) -> Vec<DeviceSlot> {
        devices.iter().filter_map(|id| self.device_slot(*id).cloned()).collect()
    }

    /// Add copies of devices of one track after the last of them.
    pub fn duplicate_devices(&mut self, devices: &[DeviceId], cx: &mut Context<Self>) {
        let track = devices.first().and_then(|id| self.project.track_of_device(*id));
        let Some(track) = track else {
            return;
        };
        let track_id = track.id;
        let last = track.devices.iter().rposition(|slot| devices.contains(&slot.id));
        let index = last.map_or(usize::MAX, |last| last + 1);
        let slots = self.slots_of(devices);
        let states = self.capture_device_states(devices);
        self.insert_device_copies("Duplicate", track_id, index, with_settings(slots, states), cx);
    }

    /// How many devices the clipboard holds that a track can use.
    pub fn devices_to_paste(&self, track_id: TrackId) -> usize {
        let Some(DawClipboard::Devices(devices)) = &self.clipboard else {
            return 0;
        };
        devices.iter().filter(|(slot, _)| self.plugin_fits(&slot.descriptor, track_id)).count()
    }

    /// Paste copied devices on a track: in front of the first one selected in its chain, or else at
    /// the end.
    pub fn paste_devices(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let Some(DawClipboard::Devices(devices)) = self.clipboard.clone() else {
            return;
        };
        let selected = self.selected_devices();
        let chain = self.project.track(track_id).map_or(&[][..], |t| &t.devices);
        let first = chain.iter().position(|slot| selected.contains(&slot.id));
        self.insert_device_copies("Paste", track_id, first.unwrap_or(usize::MAX), devices, cx);
    }

    /// Copy the selected notes or devices and delete them.
    pub fn cut_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        if self.selection.devices_active {
            self.cut_devices(&self.selected_devices(), cx);
            return;
        }
        if self.active_panel != ActivePanel::ClipDetail {
            return;
        }
        if self.note_selection().is_some_and(|selection| !selection.notes.is_empty()) {
            self.copy_selection(cx);
            self.delete_note_selection(cx);
        }
    }

    fn delete_note_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(NoteSelection { notes, .. }) = self.note_selection() {
            self.delete_midi_notes(&notes.into_iter().map(|(key, ..)| key).collect(), cx);
        }
    }

    /// Paste copied clips/range at the Insert Marker, or paste MIDI notes.
    pub fn paste_selection(&mut self, cx: &mut Context<Self>) {
        self.paste_clipboard(true, cx);
    }

    /// Paste copied clips without the automation copied along with them (`Cmd/Ctrl+Shift+V`).
    pub fn paste_selection_without_automation(&mut self, cx: &mut Context<Self>) {
        self.paste_clipboard(false, cx);
    }

    /// `true` when the clipboard holds clips that carry automation (enables
    /// "Paste Without Automation" in context menus).
    pub fn clipboard_has_clip_automation(&self) -> bool {
        matches!(
            &self.clipboard,
            Some(DawClipboard::Clips { tracks, .. })
                if tracks.iter().any(|t| !t.automation.is_empty())
        )
    }

    pub(super) fn paste_clipboard(&mut self, with_automation: bool, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        let Some(clipboard) = self.clipboard.clone() else {
            return;
        };

        match clipboard {
            DawClipboard::Devices(_) => self.paste_devices(self.project.selected_track, cx),
            DawClipboard::MidiNotes {
                notes,
                active_clip,
                frame_length_beats,
            } => {
                let clips = self.editable_clips();
                let (Some(active), Some(timeline)) = (clips.first(), self.detail_timeline()) else {
                    return;
                };
                let place_of = |clip: &EditedClip| (clip.track_id, clip.clip.id, clip.offset);
                let track_id = active.track_id;
                let origin_of = |key: &NoteKey| clips.iter().find(|c| c.clip.id == key.clip_id);
                let is_from_one = notes.iter().all(|(key, _)| key.clip_id == notes[0].0.clip_id);
                // Notes of several clips go back to them, if they are all still open and the user
                // did not choose another one.
                let goes_back = !is_from_one
                    && active_clip == Some(active.id())
                    && notes.iter().all(|(key, _)| origin_of(key).is_some());
                let origins = notes.iter().filter_map(|(key, _)| origin_of(key));
                let first_content = |clip: &EditedClip| clip.offset + clip.timeline.first_content();
                let start = match self.detail_time_selection() {
                    Some(sel) => timeline.to_content(sel.start()).max(0.0),
                    None if goes_back => {
                        origins.map(first_content).min_by(f64::total_cmp).unwrap_or(0.0)
                    }
                    None => first_content(active),
                };
                // Those of one clip go to where a note drawn at `start` would.
                let drawn = self.draw_target(start).filter(|_| is_from_one);
                let target = drawn.map_or(place_of(active), |(track_id, clip_id, content_beat)| {
                    (track_id, clip_id, start - content_beat)
                });
                let placed = notes.iter().map(|(key, note)| {
                    (origin_of(key).filter(|_| goes_back).map_or(target, place_of), note)
                });
                let placed: Vec<_> = placed.collect();
                // Later if a note would start before its clip can, and then all of them.
                let too_early = placed
                    .iter()
                    .map(|((.., offset), note)| start + note.start_beat.max(0.0) - offset)
                    .fold(0.0, f64::min);
                let start = start - too_early;
                let notes = placed
                    .into_iter()
                    .map(|((track_id, clip_id, offset), note)| {
                        let start_beat = start + note.start_beat - offset;
                        // One that began before what was copied may not fit, and loses its start.
                        let duration_beats = note.duration_beats + start_beat.min(0.0);
                        let mut note = MidiNote { start_beat, ..note.clone() };
                        note.set_start(start_beat.max(0.0), duration_beats);
                        (track_id, clip_id, note)
                    })
                    .collect();
                if let Some(length) = frame_length_beats {
                    let next_beat = timeline.to_arrangement(start + length).max(0.0);
                    self.selection.time = Some(TimeSelection::point(track_id, next_beat));
                    self.insert_marker_beat = next_beat;
                }
                self.add_midi_notes("Paste MIDI Notes", notes, cx);
            }
            DawClipboard::Automation { length_beats, lanes } => {
                if with_automation {
                    self.paste_automation(length_beats, lanes, cx);
                }
            }
            DawClipboard::Clips {
                length_beats,
                tracks,
                audio_files,
            } => {
                if tracks.is_empty() {
                    return;
                }
                let (target_track, target_beat) = if let Some(sel) = self.selection.time {
                    (sel.track_id, sel.start())
                } else {
                    (self.project.selected_track, self.effective_insert_marker_beat())
                };

                let Some(base_idx) = self
                    .project
                    .tracks
                    .iter()
                    .position(|t| t.id == target_track)
                else {
                    return;
                };

                if tracks.len() == 1 {
                    let target_kind = self.project.tracks[base_idx].kind;
                    let kind = tracks[0].kind;
                    if target_kind != kind {
                        self.status_message = Some(match kind {
                            TrackKind::Audio => {
                                "Cannot paste Audio clip onto a non-Audio track".into()
                            }
                            TrackKind::Midi => {
                                "Cannot paste MIDI clip onto a non-MIDI track".into()
                            }
                            _ => "Cannot paste onto this track".into(),
                        });
                        cx.notify();
                        return;
                    }
                }

                let before = self.project.clone();
                let mut pasted_ids: Vec<(TrackId, ClipId, f64)> = Vec::new();
                let mut automation_changed = false;
                let mut any_cleared = false;
                let new_files = audio_files
                    .iter()
                    .filter(|(id, _)| self.project.audio_files.get(*id).is_none())
                    .map(|(id, file)| (id, file.clone()))
                    .collect::<Vec<_>>();
                self.project.audio_files.extend(new_files);

                for slice in tracks {
                    let dest_idx = base_idx + slice.track_offset;
                    let Some(dest_track) = self.project.tracks.get(dest_idx) else {
                        continue;
                    };
                    if dest_track.kind != slice.kind {
                        continue;
                    }
                    let dest_tid = dest_track.id;
                    // Clear/trim any existing clips in the pasted region so clips never overlap.
                    any_cleared |= self.project.delete_track_range(
                        dest_tid,
                        target_beat,
                        target_beat + length_beats,
                    );

                    for mut src in slice.clips {
                        if let ClipKind::Audio(audio) = &mut src.kind {
                            self.located_audio.fill(audio);
                        }
                        let start = target_beat + src.start_beat;
                        if let Some(cid) = self.project.add_clip(
                            dest_tid,
                            src.name,
                            start,
                            src.length_beats,
                            src.kind,
                        ) {
                            if let Some(c) = self.project.clip_mut(dest_tid, cid) {
                                c.loop_length_beats = src.loop_length_beats;
                                c.cut_beats = src.cut_beats;
                            }
                            pasted_ids.push((dest_tid, cid, start));
                        }
                    }
                    if with_automation {
                        for section in &slice.automation {
                            automation_changed |= self.project.paste_track_automation(
                                dest_tid,
                                target_beat + section.offset,
                                section.length,
                                &section.lanes,
                            );
                        }
                    }
                }

                if let Some(&(first_tid, first_cid, first_start)) = pasted_ids.first() {
                    self.leave_devices(cx);
                    self.project.selected_clips.clear();
                    for &(tid, cid, _) in &pasted_ids {
                        self.project.selected_clips.insert((tid, cid));
                    }
                    self.project.selected_clip = Some((first_tid, first_cid));
                    let next_beat = target_beat + length_beats;
                    self.selection.time = Some(TimeSelection::point(target_track, next_beat));
                    self.insert_marker_beat = next_beat;
                    self.selection.notes.clear();
                    self.record_undo(Edit::new(
                        "Paste Clip",
                        before,
                        FocusTarget::Track {
                            track_id: target_track,
                        },
                    )
                    .then_focus(FocusTarget::Clip {
                            track_id: first_tid,
                            clip_id: first_cid,
                            start_beat: first_start,
                        }));
                    self.status_message = None;
                    self.sync_engine(cx);
                    cx.notify();
                } else if automation_changed || any_cleared {
                    let focus = FocusTarget::Track {
                        track_id: target_track,
                    };
                    let next_beat = target_beat + length_beats;
                    self.selection.time = Some(TimeSelection::point(target_track, next_beat));
                    self.insert_marker_beat = next_beat;
                    self.record_undo(Edit::new("Paste Automation", before, focus));
                    self.status_message = None;
                    self.sync_engine(cx);
                    cx.notify();
                }
            }
        }
    }

    /// Duplicate the active MIDI timespan/notes (in Clip Detail), active Arrangement time-frame
    /// selection, selected clip(s), devices, or selected tracks (`Cmd/Ctrl+D`, Edit menu, or context menu).
    pub fn duplicate_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        if self.selection.devices_active {
            self.duplicate_devices(&self.selected_devices(), cx);
            return;
        }
        if self.active_panel == ActivePanel::ClipDetail {
            if self.duplicate_midi_selection(cx) {
                return;
            }
        }
        if self.is_about_clip_bars() {
            self.duplicate_clips(&self.clips_to_edit(), cx);
            return;
        }
        if let Some(sel) = self
            .selection.time
            .filter(|s| s.is_range() && s.lane.is_some())
        {
            self.duplicate_lane_selection(sel, cx);
            return;
        }
        if let Some(sel) = self
            .selection.time
            .filter(|s| s.is_range() && s.lane.is_none())
        {
            self.duplicate_time_selection(sel, cx);
            return;
        }
        if self.selection.track_active {
            self.duplicate_track(self.project.selected_track, cx);
            return;
        }
        let targets = self.clips_to_edit();
        if targets.is_empty() {
            self.duplicate_track(self.project.selected_track, cx);
        } else {
            self.duplicate_clips(&targets, cx);
        }
    }

    /// The selected clips that commands are about: those of the selected clip bars in the Clip
    /// Detail with several clips.
    pub(super) fn clip_selection(&self) -> BTreeSet<(TrackId, ClipId)> {
        if self.is_about_clip_bars() {
            self.selected_clip_bars()
        } else {
            self.project.selected_clips.clone()
        }
    }

    /// The clips that commands apply to: the selected ones or, without any, the active one. None
    /// if it is about clip bars and none is selected, or about devices.
    pub fn clips_to_edit(&self) -> Vec<(TrackId, ClipId)> {
        if self.selection.devices_active {
            return Vec::new();
        }
        let clips = self.clip_selection();
        let falls_back = clips.is_empty() && !self.is_about_clip_bars();
        let active = self.project.selected_clip.filter(|_| falls_back);
        clips.into_iter().chain(active).collect()
    }

    /// Duplicate an Arrangement time-range selection `[sel.start(), sel.end()]` across all spanned
    /// tracks immediately after `sel.end()`, preserving leading/trailing empty space in the frame.
    pub fn duplicate_time_selection(&mut self, sel: TimeSelection, cx: &mut Context<Self>) {
        let start = sel.start();
        let end = sel.end();
        let span = end - start;
        if span <= 1e-4 {
            return;
        }
        let dest_start = end;
        let dest_end = end + span;
        let track_ids = self.time_selection_track_ids(&sel);
        if track_ids.is_empty() {
            return;
        }

        let before = self.project.clone();
        let mut created: Vec<(TrackId, ClipId, f64)> = Vec::new();
        let mut any_changed = false;

        for &tid in &track_ids {
            let extracted = before.extract_track_range(tid, start, end);
            let auto_lanes = before.extract_track_automation(tid, start, end);
            any_changed |= self.project.delete_track_range(tid, dest_start, dest_end);

            for src in extracted {
                let new_start = dest_start + src.start_beat;
                if let Some(new_cid) =
                    self.project
                        .add_clip(tid, src.name, new_start, src.length_beats, src.kind)
                {
                    if let Some(c) = self.project.clip_mut(tid, new_cid) {
                        c.loop_length_beats = src.loop_length_beats;
                        c.cut_beats = src.cut_beats;
                    }
                    created.push((tid, new_cid, new_start));
                    any_changed = true;
                }
            }
            if !auto_lanes.is_empty() {
                any_changed |=
                    self.project
                        .paste_track_automation(tid, dest_start, span, &auto_lanes);
            }
        }

        self.selection.track_active = false;
        self.project.selected_clips.clear();
        for &(tid, cid, _) in &created {
            self.project.selected_clips.insert((tid, cid));
        }
        if let Some(&(first_tid, first_cid, _)) = created.first() {
            self.project.selected_clip = Some((first_tid, first_cid));
            self.project.select_track(first_tid);
        }
        self.selection.time = Some(TimeSelection::range(
            sel.track_id,
            sel.end_track_id,
            dest_start,
            dest_end,
        ));
        self.insert_marker_beat = dest_start;
        self.selection.notes.clear();

        if any_changed {
            let focus_after = created
                .first()
                .map(|&(tid, cid, sb)| FocusTarget::Clip {
                    track_id: tid,
                    clip_id: cid,
                    start_beat: sb,
                })
                .unwrap_or(FocusTarget::Track {
                    track_id: sel.track_id,
                });
            self.record_undo(Edit::new(
                "Duplicate Selection",
                before,
                FocusTarget::Track {
                    track_id: sel.track_id,
                },
            )
            .then_focus(focus_after));
            self.sync_engine(cx);
        }
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Duplicate MIDI notes in the active Piano Roll clip, preserving the marquee timespan frame
    /// when a timespan range is active (or tightly following the selected notes otherwise).
    pub(super) fn duplicate_midi_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some((track_id, clip_id)), Some(selection)) =
            (self.project.selected_clip, self.note_selection())
        else {
            return false;
        };
        let span = selection.length;
        let copies = selection.notes.into_iter().map(|(key, note, _)| {
            (key.track_id, key.clip_id, MidiNote { start_beat: note.start_beat + span, ..note })
        });
        let copies = copies.collect();
        if let Some(sel) = selection.range {
            let next_start = sel.end();
            let next_end = sel.end() + span;
            self.selection.time = Some(TimeSelection::range(
                track_id, track_id, next_start, next_end,
            ));
            self.insert_marker_beat = next_start;
            self.selection.last_midi_timespan = Some((track_id, clip_id, next_start, next_end));
        }
        self.add_midi_notes("Duplicate MIDI Notes", copies, cx);
        true
    }

    /// Duplicate a specific list of `(TrackId, ClipId)` clips immediately after their
    /// combined bounding span, trimming any overlapping clips on each target track and
    /// selecting the newly created duplicates. Those of clip bars are shown beside the others.
    pub fn duplicate_clips(&mut self, targets: &[(TrackId, ClipId)], cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let mut sources: Vec<(TrackId, Clip)> = Vec::with_capacity(targets.len());
        for &(tid, cid) in targets {
            if let Some(clip) = self.project.clip(tid, cid) {
                sources.push((tid, clip.clone()));
            }
        }
        if sources.is_empty() {
            return;
        }

        let bars = self.selected_clip_bars();
        let from_bars =
            self.is_about_clip_bars() && targets.iter().all(|clip| bars.contains(clip));

        let min_start = sources
            .iter()
            .map(|(_, c)| c.start_beat)
            .fold(f64::INFINITY, f64::min);
        let max_end = sources
            .iter()
            .map(|(_, c)| c.start_beat + c.length_beats)
            .fold(0.0_f64, f64::max);
        let span = (max_end - min_start).max(MIN_LENGTH_BEATS);

        let before = self.project.clone();
        let focus_before = FocusTarget::Clip {
            track_id: sources[0].0,
            clip_id: sources[0].1.id,
            start_beat: sources[0].1.start_beat,
        };

        // Clear/trim destination ranges first so duplicated clips never overlap existing clips.
        for (tid, src) in &sources {
            let new_start = src.start_beat + span;
            let new_end = new_start + src.length_beats;
            self.project.delete_track_range(*tid, new_start, new_end);
        }

        // Automation under each source clip travels with its duplicate.
        for (tid, src) in &sources {
            let lanes =
                before.extract_track_automation(*tid, src.start_beat, src.start_beat + src.length_beats);
            if !lanes.is_empty() {
                self.project.paste_track_automation(
                    *tid,
                    src.start_beat + span,
                    src.length_beats,
                    &lanes,
                );
            }
        }

        let mut created: Vec<(TrackId, ClipId, f64)> = Vec::with_capacity(sources.len());
        for (tid, src) in sources {
            let new_start = src.start_beat + span;
            if let Some(new_cid) =
                self.project
                    .add_clip(tid, src.name, new_start, src.length_beats, src.kind)
            {
                if let Some(c) = self.project.clip_mut(tid, new_cid) {
                    c.loop_length_beats = src.loop_length_beats;
                    c.cut_beats = src.cut_beats;
                }
                created.push((tid, new_cid, new_start));
            }
        }

        if let Some(&(first_tid, first_cid, first_start)) = created.first() {
            self.selection.track_active = false;
            let copies: BTreeSet<_> = created.iter().map(|&(tid, cid, _)| (tid, cid)).collect();
            self.project.selected_clips = copies.clone();
            if from_bars {
                let beside = before.edited_clips().map(|(tid, clip, _)| (tid, clip.id));
                let is_left = |&(tid, cid): &(TrackId, ClipId)| self.project.clip(tid, cid).is_some();
                let beside: Vec<_> = beside.filter(is_left).collect();
                self.project.selected_clips.extend(beside);
            }
            self.project.selected_clip = Some((first_tid, first_cid));
            self.project.select_track(first_tid);
            self.selection.time = None;
            self.selection.notes.clear();
            if from_bars {
                self.settle_detail_view();
                self.selection.clip_bars = copies;
            }
            let label = if created.len() == 1 {
                "Duplicate Clip"
            } else {
                "Duplicate Clips"
            };
            self.record_undo(Edit::new(label, before, focus_before)
            .then_focus(FocusTarget::Clip {
                    track_id: first_tid,
                    clip_id: first_cid,
                    start_beat: first_start,
                }));
            self.status_message = None;
            self.sync_tracks_clips_only(created.iter().map(|&(tid, _, _)| tid));
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Context-aware Delete (`Backspace` / `Delete` / Edit menu / Context menu):
    /// deletes the selected devices, tracks, MIDI notes, active time-range selection, or selected clip(s).
    pub fn delete_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        if self.selection.devices_active {
            let track_id = self.project.selected_track;
            self.remove_devices("Remove", track_id, &self.selected_devices(), cx);
            return;
        }
        if self.active_panel == ActivePanel::ClipDetail {
            if let Some((tid, cid, midx)) = self.selection.warp_marker {
                self.delete_audio_warp_marker(tid, cid, midx, cx);
                return;
            }
            if !self.selection.notes.is_empty() {
                self.delete_selected_midi_notes(cx);
                return;
            }
            // The time selection is about notes here, not about the clips it is over.
            let is_range = |time: TimeSelection| time.is_range() && time.lane.is_none();
            if self.project.edited_clips().next().is_some()
                && self.selection.time.is_some_and(is_range)
            {
                self.delete_note_selection(cx);
                return;
            }
        }
        if self.is_about_clip_bars() {
            self.delete_selected_clips(cx);
            return;
        }
        if let Some(sel) = self.selection.time.filter(|s| s.is_range()) {
            if sel.lane.is_some() {
                self.delete_lane_selection(sel, cx);
                return;
            }
            let track_ids = self.time_selection_track_ids(&sel);
            let before = self.project.clone();
            let mut clips_changed = false;
            let mut automation_changed = false;
            for &tid in &track_ids {
                clips_changed |= self.project.delete_track_range(tid, sel.start(), sel.end());
                automation_changed |=
                    self.project
                        .clear_track_automation(tid, sel.start(), sel.end());
            }
            if clips_changed || automation_changed {
                self.selection.time = Some(TimeSelection::point(sel.track_id, sel.start()));
                self.selection.notes.clear();
                self.record_undo(Edit::new(
                    "Delete Selection",
                    before,
                    FocusTarget::Track {
                        track_id: sel.track_id,
                    },
                ));
                self.sync_engine(cx);
                cx.notify();
                return;
            }
        }
        if !self.project.selected_clips.is_empty() || self.project.selected_clip.is_some() {
            if self.selection.track_active {
                self.delete_track(self.project.selected_track, cx);
                return;
            }
            self.delete_selected_clips(cx);
        } else if self.selection.track_active {
            self.delete_track(self.project.selected_track, cx);
        } else if !self.selection.notes.is_empty() {
            self.delete_selected_midi_notes(cx);
        }
    }
}
