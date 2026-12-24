//! Adding, importing, moving, splitting and joining clips.

use std::sync::Arc;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use daw_core::{
    AudioClip, ClipId, ClipKind, DawHost, Edit, FocusTarget, MIN_LENGTH_BEATS, MidiClip, TrackId,
    TrackKind, nudge_beat_snapped,
};
use daw_engine::{
    AUDIO_EXTENSIONS, MIDI_EXTENSIONS, is_audio_file, is_midi_file, load_audio_file, load_midi_file,
};
use daw_ui::snap_to_grid;
use gpui_kit::*;

use super::{ActivePanel, DawApp, DragState};

impl<H: DawHost> DawApp<H> {
    /// Apply a horizontal clip drag update using content-space delta (including any auto-scroll).
    pub(super) fn apply_move_clip(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        start_beat: f64,
        start_x: Pixels,
        start_scroll_x: f32,
        current_x: Pixels,
    ) -> bool {
        let dx = f32::from(current_x - start_x) + (self.arrangement_view.scroll_x - start_scroll_x);
        let snap = self.arrangement_snap_beats();
        let delta_beats = (dx / self.arrangement_view.px_per_beat.max(1.0)) as f64;
        let snapped_anchor = snap_to_grid(start_beat + delta_beats, snap).max(0.0);
        let beat_shift = snapped_anchor - start_beat;

        let mut updated = false;
        if self.drag_orig_clips.len() > 1 {
            // Clamp shift so the earliest selected clip never moves below beat 0.
            let min_orig = self
                .drag_orig_clips
                .iter()
                .map(|&(_, _, s)| s)
                .fold(f64::INFINITY, f64::min);
            let clamped_shift = if min_orig + beat_shift < 0.0 {
                -min_orig
            } else {
                beat_shift
            };
            for &(tid, cid, orig_s) in &self.drag_orig_clips {
                if self
                    .project
                    .move_clip(tid, cid, (orig_s + clamped_shift).max(0.0))
                {
                    updated = true;
                }
            }
        } else if self.project.move_clip(track_id, clip_id, snapped_anchor) {
            updated = true;
        }
        if updated {
            let keys: Vec<(TrackId, ClipId)> = if self.drag_orig_clips.is_empty() {
                vec![(track_id, clip_id)]
            } else {
                self.drag_orig_clips
                    .iter()
                    .map(|&(tid, cid, _)| (tid, cid))
                    .collect()
            };
            if let Some(edit) = self.pending_drag_undo.take() {
                self.carry_clip_automation(&edit.before, &keys);
                self.pending_drag_undo = Some(edit);
            }
            self.sync_time_selection_to_selected_clips_silent();
        }
        updated
    }

    /// Begin dragging an audio or MIDI clip's active Clip Region start marker, end marker, or brace.
    pub fn start_drag_clip_region(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        mode: u8, // 0 = start marker, 1 = end marker, 2 = slide whole region
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::ClipDetail;
        let bpm = self.project.bpm.max(1.0);
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let (orig_start, orig_end, region_dur) = match &clip.kind {
            ClipKind::Audio(audio) => {
                let start = audio.region_start_secs(bpm);
                let loop_secs = clip.loop_length_beats.max(MIN_LENGTH_BEATS) * 60.0 / bpm;
                let buf_dur = audio.timeline_duration_secs(bpm).max(start + loop_secs);
                if buf_dur <= 0.0 {
                    return;
                }
                let start = start.clamp(0.0, buf_dur);
                let dur = loop_secs.clamp(0.0, (buf_dur - start).max(0.0));
                let end = (start + dur).clamp(start, buf_dur);
                (start, end, dur)
            }
            ClipKind::Midi(midi) => {
                let start = midi.offset_beats.max(0.0);
                let dur = clip.loop_length_beats.max(MIN_LENGTH_BEATS);
                (start, start + dur, dur)
            }
        };
        let sync_clip_length = (clip.length_beats - clip.loop_length_beats).abs() < 1e-2;
        let start_beat = clip.start_beat;

        let label = match mode {
            0 => "Edit Clip Region Start",
            1 => "Edit Clip Region End",
            _ => "Move Clip Region",
        };
        self.begin_drag_undo(
            label,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        );
        self.drag_state = Some(match mode {
            0 => DragState::DragClipRegionStart {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            },
            1 => DragState::DragClipRegionEnd {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            },
            _ => DragState::DragClipRegionSlide {
                track_id,
                clip_id,
                orig_start,
                region_dur,
                sync_clip_length,
                start_x,
            },
        });
        self.notify_clip_detail(cx);
    }

    pub fn snapshot_selected_clips_for_drag(&mut self) {
        self.drag_orig_clips.clear();
        for &(tid, cid) in &self.selected_clips {
            if let Some(clip) = self.project.clip(tid, cid) {
                self.drag_orig_clips.push((tid, cid, clip.start_beat));
            }
        }
    }

    /// Split clip(s) at the active thin highlight line (or at both endpoints of an active range
    /// selection) across every track spanned by `time_selection`.
    pub fn split_at_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        let Some(sel) = self.time_selection else {
            return;
        };
        let track_ids = self.time_selection_track_ids(&sel);
        if track_ids.is_empty() {
            return;
        }
        let before = self.project.clone();
        let mut any_split = false;
        let mut split_tracks: Vec<TrackId> = Vec::new();
        let mut right_clips: Vec<(TrackId, ClipId, f64)> = Vec::new();

        if sel.is_range() {
            let s0 = sel.start();
            let s1 = sel.end();
            for &tid in &track_ids {
                let mut track_split = false;
                if !self.project.split_track_at_beat(tid, s0).is_empty() {
                    track_split = true;
                }
                if !self.project.split_track_at_beat(tid, s1).is_empty() {
                    track_split = true;
                }
                if track_split {
                    any_split = true;
                    split_tracks.push(tid);
                }
            }
        } else {
            let beat = sel.start();
            for &tid in &track_ids {
                let splits = self.project.split_track_at_beat(tid, beat);
                if !splits.is_empty() {
                    any_split = true;
                    split_tracks.push(tid);
                    for (_l, r) in splits {
                        right_clips.push((tid, r, beat));
                    }
                }
            }
        }

        if any_split {
            self.selected_clips.clear();
            let mut primary: Option<(TrackId, ClipId, f64)> = None;
            if sel.is_range() {
                let s0 = sel.start();
                let s1 = sel.end();
                for &tid in &track_ids {
                    if let Some(track) = self.project.track(tid) {
                        for clip in &track.clips {
                            let c0 = clip.start_beat;
                            let c1 = clip.start_beat + clip.length_beats;
                            if c1 > s0 + 1e-4 && c0 < s1 - 1e-4 {
                                self.selected_clips.insert((tid, clip.id));
                                if primary.is_none() {
                                    primary = Some((tid, clip.id, clip.start_beat));
                                }
                            }
                        }
                    }
                }
            } else {
                for &(tid, cid, beat) in &right_clips {
                    self.selected_clips.insert((tid, cid));
                    if primary.is_none() {
                        primary = Some((tid, cid, beat));
                    }
                }
            }

            if let Some((pt, pc, pb)) = primary {
                self.project.selected_clip = Some((pt, pc));
                self.project.selected_track = pt;
                self.record_undo(Edit::new(
                    if self.selected_clips.len() > 1 {
                        "Split Clips"
                    } else {
                        "Split Clip"
                    },
                    before,
                    FocusTarget::Track {
                        track_id: sel.track_id,
                    },
                )
                .then_focus(FocusTarget::Clip {
                        track_id: pt,
                        clip_id: pc,
                        start_beat: pb,
                    }));
            }
            self.selected_note_indices.clear();
            for tid in split_tracks {
                self.sync_track_clips_only(tid);
            }
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Split a specific clip at `split_beat` (e.g. from context menu).
    pub fn split_clip_at_beat(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        split_beat: f64,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if let Some((_l, r)) = self.project.split_clip(track_id, clip_id, split_beat) {
            self.project.selected_clip = Some((track_id, r));
            self.selected_clips.clear();
            self.selected_clips.insert((track_id, r));
            self.selected_note_indices.clear();
            self.record_undo(Edit::new(
                "Split Clip",
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: split_beat,
                },
            )
            .then_focus(FocusTarget::Clip {
                    track_id,
                    clip_id: r,
                    start_beat: split_beat,
                }));
            self.sync_track_clips_only(track_id);
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Join / consolidate clips covered by the active range selection or multi-clip selection (`Cmd/Ctrl+J`).
    pub fn join_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        let before = self.project.clone();
        let joined: Option<(TrackId, ClipId, f64)> =
            if let Some(sel) = self.time_selection.filter(|s| s.is_range()) {
                self.project
                    .join_clips_in_range(sel.track_id, sel.start(), sel.end())
                    .map(|cid| (sel.track_id, cid, sel.start()))
            } else if self.selected_clips.len() >= 2 {
                // Group selected clips by track_id and join each track that has >= 2 selected clips.
                let mut by_track: HashMap<TrackId, Vec<ClipId>> = HashMap::new();
                for &(tid, cid) in &self.selected_clips {
                    by_track.entry(tid).or_default().push(cid);
                }
                let mut last = None;
                for (tid, cids) in by_track {
                    if cids.len() >= 2 {
                        if let Some(cid) = self.project.join_selected_clips(tid, &cids) {
                            let start = self
                                .project
                                .clip(tid, cid)
                                .map(|c| c.start_beat)
                                .unwrap_or(0.0);
                            last = Some((tid, cid, start));
                        }
                    }
                }
                last
            } else {
                None
            };

        if let Some((track_id, new_cid, start_beat)) = joined {
            self.selected_clips.clear();
            self.selected_clips.insert((track_id, new_cid));
            self.project.selected_clip = Some((track_id, new_cid));
            self.time_selection = None;
            self.selected_note_indices.clear();
            self.record_undo(Edit::new("Join Clips", before, FocusTarget::Track { track_id })
            .then_focus(FocusTarget::Clip {
                    track_id,
                    clip_id: new_cid,
                    start_beat,
                }));
            self.sync_engine();
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Nudge selected clip(s) horizontally by one arrangement snap-grid step in `direction`
    /// (`> 0` right, `< 0` left), snapping off-grid selections to the nearest grid line in
    /// that direction first while preserving relative offsets.
    pub fn nudge_selected_clips(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let targets: Vec<(TrackId, ClipId)> = if !self.selected_clips.is_empty() {
            self.selected_clips.iter().copied().collect()
        } else if let Some(sel) = self.project.selected_clip {
            vec![sel]
        } else {
            return;
        };
        let mut origs: Vec<(TrackId, ClipId, f64)> = Vec::with_capacity(targets.len());
        for (tid, cid) in targets {
            if let Some(clip) = self.project.clip(tid, cid) {
                origs.push((tid, cid, clip.start_beat));
            }
        }
        if origs.is_empty() {
            return;
        }

        let min_start = origs
            .iter()
            .map(|&(_, _, s)| s)
            .fold(f64::INFINITY, f64::min);
        let grid = self.arrangement_grid_step();
        let target_start = nudge_beat_snapped(min_start, grid, direction);
        let applied_shift = target_start - min_start;
        if applied_shift.abs() < 1e-9 {
            return;
        }

        let before = self.project.clone();
        let (first_tid, first_cid, first_orig) = origs[0];
        let mut updated = false;
        for &(tid, cid, orig_start) in &origs {
            if self
                .project
                .move_clip(tid, cid, (orig_start + applied_shift).max(0.0))
            {
                updated = true;
            }
        }
        if updated {
            let keys: Vec<(TrackId, ClipId)> =
                origs.iter().map(|&(tid, cid, _)| (tid, cid)).collect();
            self.carry_clip_automation(&before, &keys);
            let label = if origs.len() == 1 {
                "Move Clip"
            } else {
                "Move Clips"
            };
            self.record_undo(Edit::new(
                label,
                before,
                FocusTarget::Clip {
                    track_id: first_tid,
                    clip_id: first_cid,
                    start_beat: first_orig,
                },
            )
            .then_focus(FocusTarget::Clip {
                    track_id: first_tid,
                    clip_id: first_cid,
                    start_beat: (first_orig + applied_shift).max(0.0),
                }));
            self.sync_tracks_clips_only(origs.iter().map(|&(tid, _, _)| tid));
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Delete all currently selected clips in a single undoable action.
    pub fn delete_selected_clips(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(TrackId, ClipId)> = if !self.selected_clips.is_empty() {
            self.selected_clips.iter().copied().collect()
        } else if let Some(sel) = self.project.selected_clip {
            vec![sel]
        } else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let first_track = targets[0].0;
        let before = self.project.clone();
        let mut removed = 0usize;
        for (tid, cid) in targets {
            if self.project.remove_clip(tid, cid) {
                removed += 1;
            }
        }
        if removed > 0 {
            self.selected_clips.clear();
            self.selected_note_indices.clear();
            let label = if removed == 1 {
                "Delete Clip"
            } else {
                "Delete Clips"
            };
            self.record_undo(Edit::new(
                label,
                before,
                FocusTarget::Track {
                    track_id: first_track,
                },
            ));
            self.sync_engine();
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Open native file dialog and decode an audio file on a background thread.
    pub fn add_audio_clip_dialog(
        &mut self,
        track_id: TrackId,
        start_beat: f64,
        cx: &mut Context<Self>,
    ) {
        let bpm = self.project.bpm;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let path = rfd::FileDialog::new()
                        .add_filter("Audio", AUDIO_EXTENSIONS)
                        .pick_file()?;
                    let file_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "Audio Clip".to_string());
                    let loaded = load_audio_file(&path);
                    Some((path, file_name, loaded))
                })
                .await;

            if let Some((path, file_name, load_res)) = result {
                let _ = this.update(cx, |app, cx| match load_res {
                    Ok(buffer) => {
                        let buffer = app
                            .project
                            .find_cached_audio_buffer(&path)
                            .unwrap_or_else(|| Arc::new(buffer));
                        let before = app.project.clone();
                        let length_beats = (buffer.duration_secs() * bpm / 60.0).max(MIN_LENGTH_BEATS);
                        if let Some(cid) = app.project.add_clip(
                            track_id,
                            file_name.clone(),
                            start_beat,
                            length_beats,
                            ClipKind::Audio(AudioClip::new(buffer, file_name, Some(path))),
                        ) {
                            app.schedule_audio_clip_render(track_id, cid, Duration::ZERO);
                            app.sync_detail_zoom_limits();
                            app.record_undo(Edit::new(
                                "Add Audio Clip",
                                before,
                                FocusTarget::Track { track_id },
                            )
                            .then_focus(FocusTarget::Clip {
                                    track_id,
                                    clip_id: cid,
                                    start_beat,
                                }));
                        }
                        app.status_message = None;
                        app.sync_engine();
                        cx.notify();
                    }
                    Err(err) => {
                        app.status_message = Some(format!("Load failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Add an empty MIDI clip of four bars and select it.
    pub fn add_midi_clip(&mut self, track_id: TrackId, start_beat: f64, cx: &mut Context<Self>) {
        const BARS: u32 = 4;
        let before = self.project.clone();
        let length = (BARS * self.project.beats_per_bar.max(1)) as f64;
        let clip = ClipKind::Midi(MidiClip::new(Vec::new()));
        if let Some(cid) = self
            .project
            .add_clip(track_id, "MIDI Clip", start_beat, length, clip)
        {
            self.selected_clips = BTreeSet::from([(track_id, cid)]);
            self.selected_note_indices.clear();
            self.center_piano_roll_on_clip(track_id, cid);
            self.record_undo(Edit::new("Add MIDI Clip", before, FocusTarget::Track { track_id })
            .then_focus(FocusTarget::Clip {
                    track_id,
                    clip_id: cid,
                    start_beat,
                }));
        }
        self.sync_engine();
        self.notify_all(cx);
    }

    pub fn remove_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        let start_beat = self
            .project
            .clip(track_id, clip_id)
            .map(|c| c.start_beat)
            .unwrap_or(0.0);
        let before = self.project.clone();
        if self.project.remove_clip(track_id, clip_id) {
            self.selected_note_indices.clear();
            self.record_undo(Edit::new(
                "Delete Clip",
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat,
                },
            )
            .then_focus(FocusTarget::Track { track_id }));
            self.sync_track_clips_only(track_id);
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Open native file dialog and import a `.mid`/`.midi` file on a background thread.
    pub fn add_midi_clip_dialog(
        &mut self,
        track_id: TrackId,
        start_beat: f64,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let path = rfd::FileDialog::new()
                        .add_filter("MIDI", MIDI_EXTENSIONS)
                        .pick_file()?;
                    let file_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "MIDI Clip".to_string());
                    Some((file_name, load_midi_file(&path)))
                })
                .await;

            if let Some((file_name, load_res)) = result {
                let _ = this.update(cx, |app, cx| match load_res {
                    Ok(loaded) => {
                        let before = app.project.clone();
                        if let Some(cid) = app.project.add_clip(
                            track_id,
                            file_name,
                            start_beat,
                            loaded.length_beats,
                            ClipKind::Midi(loaded.clip),
                        ) {
                            app.center_piano_roll_on_clip(track_id, cid);
                            app.record_undo(Edit::new(
                                "Import MIDI Clip",
                                before,
                                FocusTarget::Track { track_id },
                            )
                            .then_focus(FocusTarget::Clip {
                                    track_id,
                                    clip_id: cid,
                                    start_beat,
                                }));
                        }
                        app.selected_note_indices.clear();
                        app.status_message = None;
                        app.sync_engine();
                        cx.notify();
                    }
                    Err(err) => {
                        app.status_message = Some(format!("MIDI load failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Place audio or MIDI files at `drop_beat`, replacing what is there, on `target` or on a
    /// new track.
    pub fn import_files(
        &mut self,
        target: Option<TrackId>,
        paths: Vec<PathBuf>,
        drop_beat: f64,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let track_kind = match target {
            Some(id) => self.project.track(id).map(|t| t.kind),
            None if paths.iter().any(|p| is_audio_file(p)) => Some(TrackKind::Audio),
            None => Some(TrackKind::Midi),
        };
        let Some(track_kind) = track_kind else {
            return;
        };

        let matching: Vec<PathBuf> = match track_kind {
            TrackKind::Audio => paths.iter().filter(|p| is_audio_file(p)).cloned().collect(),
            TrackKind::Midi => paths.iter().filter(|p| is_midi_file(p)).cloned().collect(),
            TrackKind::Return | TrackKind::Master => Vec::new(),
        };

        if matching.is_empty() {
            let has_audio = paths.iter().any(|p| is_audio_file(p));
            let has_midi = paths.iter().any(|p| is_midi_file(p));
            self.status_message = Some(if !matches!(track_kind, TrackKind::Audio | TrackKind::Midi) {
                "Drop files onto an Audio or MIDI track".to_string()
            } else if has_audio && track_kind == TrackKind::Midi {
                "Drop audio files onto an Audio track".to_string()
            } else if has_midi && track_kind == TrackKind::Audio {
                "Drop MIDI files onto a MIDI track".to_string()
            } else {
                format!(
                    "Unsupported file type. These work: {}, {}",
                    AUDIO_EXTENSIONS.join(", "),
                    MIDI_EXTENSIONS.join(", ")
                )
            });
            cx.notify();
            return;
        }

        let bpm = self.project.bpm.max(1.0);
        cx.spawn(async move |this, cx| {
            enum DecodedDrop {
                Audio {
                    path: PathBuf,
                    name: String,
                    buffer: daw_core::AudioBuffer,
                },
                Midi {
                    name: String,
                    loaded: daw_engine::LoadedMidi,
                },
            }

            let decoded: Vec<Result<DecodedDrop, String>> = cx
                .background_executor()
                .spawn(async move {
                    matching
                        .into_iter()
                        .map(|path| {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| "Imported Clip".to_string());
                            match track_kind {
                                TrackKind::Audio => load_audio_file(&path)
                                    .map(|buffer| DecodedDrop::Audio { path, name, buffer }),
                                TrackKind::Midi => load_midi_file(&path)
                                    .map(|loaded| DecodedDrop::Midi { name, loaded }),
                                _ => Err("cannot drop clips on Return or Master tracks".into()),
                            }
                        })
                        .collect()
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let before = app.project.clone();
                let selected_before = app.project.selected_track;
                let track_id = match target {
                    Some(id) => id,
                    None if decoded.iter().any(Result::is_ok) => {
                        let id = app.project.add_track(track_kind, None);
                        app.focus_new_track(id);
                        id
                    }
                    None => selected_before,
                };
                let mut cursor_beat = drop_beat.max(0.0);
                let mut imported = 0usize;
                let mut last_clip: Option<(ClipId, f64)> = None;
                let mut last_err: Option<String> = None;

                for res in decoded {
                    match res {
                        Ok(DecodedDrop::Audio { path, name, buffer }) => {
                            let len_beats = (buffer.duration_secs() * bpm / 60.0).max(MIN_LENGTH_BEATS);
                            let buffer = app
                                .project
                                .find_cached_audio_buffer(&path)
                                .unwrap_or_else(|| Arc::new(buffer));
                            app.project.delete_track_range(
                                track_id,
                                cursor_beat,
                                cursor_beat + len_beats,
                            );
                            if let Some(cid) = app.project.add_clip(
                                track_id,
                                name.clone(),
                                cursor_beat,
                                len_beats,
                                ClipKind::Audio(AudioClip::new(buffer, name, Some(path))),
                            ) {
                                app.schedule_audio_clip_render(track_id, cid, Duration::ZERO);
                                last_clip = Some((cid, cursor_beat));
                            }
                            cursor_beat += len_beats;
                            imported += 1;
                        }
                        Ok(DecodedDrop::Midi { name, loaded }) => {
                            let len_beats = loaded.length_beats.max(MIN_LENGTH_BEATS);
                            app.project.delete_track_range(
                                track_id,
                                cursor_beat,
                                cursor_beat + len_beats,
                            );
                            if let Some(cid) = app.project.add_clip(
                                track_id,
                                name,
                                cursor_beat,
                                len_beats,
                                ClipKind::Midi(loaded.clip),
                            ) {
                                app.center_piano_roll_on_clip(track_id, cid);
                                last_clip = Some((cid, cursor_beat));
                            }
                            cursor_beat += len_beats;
                            imported += 1;
                        }
                        Err(err) => {
                            last_err = Some(err);
                        }
                    }
                }

                if imported > 0 {
                    app.selected_note_indices.clear();
                    app.status_message = last_err;
                    let focus_after = match last_clip {
                        Some((clip_id, start_beat)) => FocusTarget::Clip {
                            track_id,
                            clip_id,
                            start_beat,
                        },
                        None => FocusTarget::Track { track_id },
                    };
                    app.record_undo(Edit::new(
                        "Import Clip",
                        before,
                        FocusTarget::Track {
                            track_id: target.unwrap_or(selected_before),
                        },
                    )
                    .then_focus(focus_after));
                    app.sync_engine();
                } else if let Some(err) = last_err {
                    app.status_message = Some(format!("Import failed: {err}"));
                }
                cx.notify();
            });
        })
        .detach();
    }
}
