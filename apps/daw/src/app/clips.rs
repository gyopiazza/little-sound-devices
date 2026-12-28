//! Adding, importing, moving, splitting and joining clips.

use std::sync::Arc;
use std::path::PathBuf;
use std::time::Duration;

use daw_core::{
    AudioClip, ClipId, ClipKind, DawHost, Edit, FocusTarget, MIDI_CLIP_NAME, MIN_LENGTH_BEATS,
    MidiClip, TrackId, TrackKind, nudge_beat_snapped,
};
use daw_engine::{
    AUDIO_EXTENSIONS, MIDI_EXTENSIONS, is_audio_file, is_midi_file, load_audio_file, load_midi_file,
};
use daw_ui::{RegionDrag, RegionHandle, snap_to_grid};
use gpui_kit::*;

use super::{ActivePanel, DawApp, DragState};

/// A join waiting for rendered audio.
pub(super) struct PendingJoin {
    ranges: Vec<(TrackId, f64, f64)>,
    /// Of the project it was asked for.
    revision: u64,
}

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
        let dx = f32::from(current_x - start_x) + (self.arrangement.view.scroll_x - start_scroll_x);
        let snap = self.arrangement_snap_beats();
        let delta_beats = (dx / self.arrangement.view.px_per_beat.max(1.0)) as f64;
        let snapped_anchor = snap_to_grid(start_beat + delta_beats, snap).max(0.0);
        let beat_shift = snapped_anchor - start_beat;

        let mut updated = false;
        if !self.drag.clips.is_empty() {
            // Clamp shift so the earliest selected clip never moves below beat 0.
            let min_orig = self
                .drag.clips
                .iter()
                .map(|&(_, _, s)| s)
                .fold(f64::INFINITY, f64::min);
            let clamped_shift = if min_orig + beat_shift < 0.0 {
                -min_orig
            } else {
                beat_shift
            };
            for &(tid, cid, orig_s) in &self.drag.clips {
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
            self.carry_dragged_automation();
        }
        updated
    }

    /// What content beats of a clip have to be moved by to be on the grid of the Clip Detail.
    pub(super) fn region_grid_shift(&self, track_id: TrackId, clip_id: ClipId) -> f64 {
        self.detail_grid_shift().map_or(0.0, |shift| shift + self.detail_offset(track_id, clip_id))
    }

    /// Begin dragging an audio or MIDI clip's active Clip Region start marker, end marker, or brace,
    /// together with those of the other selected clip bars.
    pub fn start_drag_clip_region(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        handle: RegionHandle,
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.activate_panel(ActivePanel::ClipDetail, cx);
        self.selection.track_active = false;
        let bpm = self.project.bpm.max(1.0);
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let length = clip.loop_length_beats.max(MIN_LENGTH_BEATS);
        let (start, end) = match &clip.kind {
            ClipKind::Audio(audio) => {
                let secs_to_beats = bpm / 60.0;
                let start = audio.region_start_secs(bpm).max(0.0) * secs_to_beats;
                (start, start + length)
            }
            ClipKind::Midi(midi) => {
                let start = midi.offset_beats.max(0.0);
                (start, start + length)
            }
        };
        let start_beat = clip.start_beat;
        let shift = self.region_grid_shift(track_id, clip_id);
        self.snapshot_clip_regions_for_drag((track_id, clip_id));

        let label = match handle {
            RegionHandle::Start => "Edit Clip Region Start",
            RegionHandle::End => "Edit Clip Region End",
            RegionHandle::Whole => "Move Clip Region",
        };
        self.begin_drag_undo(
            label,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        );
        self.drag.state = Some(DragState::ClipRegion {
            track_id,
            clip_id,
            region: RegionDrag::new(handle, start + shift, end + shift, start_x),
            click: None,
        });
        self.notify_clip_detail(cx);
    }

    /// The region of `clip` is dragged, with those of the other selected clip bars if its own is
    /// one of them.
    pub(super) fn snapshot_clip_regions_for_drag(&mut self, clip: (TrackId, ClipId)) {
        let mut dragged = self.selected_clip_bars();
        if !dragged.contains(&clip) {
            dragged = [clip].into();
        }
        let start_of = |(track, id)| Some((track, id, self.project.clip(track, id)?.start_beat));
        self.drag.clips = dragged.into_iter().filter_map(start_of).collect();
    }

    pub fn snapshot_selected_clips_for_drag(&mut self) {
        self.drag.clips.clear();
        for &(tid, cid) in &self.project.selected_clips {
            if let Some(clip) = self.project.clip(tid, cid) {
                self.drag.clips.push((tid, cid, clip.start_beat));
            }
        }
    }

    /// Split clip(s) at the active thin highlight line (or at both endpoints of an active range
    /// selection) across every track spanned by `time_selection`.
    pub fn split_at_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        let Some(sel) = self.selection.time else {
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
            self.project.selected_clips.clear();
            let mut primary: Option<(TrackId, ClipId, f64)> = None;
            if sel.is_range() {
                let s0 = sel.start();
                let s1 = sel.end();
                let mut touched = Vec::new();
                for track in track_ids.iter().filter_map(|&tid| self.project.track(tid)) {
                    for clip in &track.clips {
                        let c0 = clip.start_beat;
                        let c1 = clip.start_beat + clip.length_beats;
                        if c1 > s0 + 1e-4 && c0 < s1 - 1e-4 {
                            touched.push((track.id, clip.id, c0));
                        }
                    }
                }
                primary = touched.first().copied();
                self.project.selected_clips =
                    touched.iter().map(|&(tid, cid, _)| (tid, cid)).collect();
            } else {
                for &(tid, cid, beat) in &right_clips {
                    self.project.selected_clips.insert((tid, cid));
                    if primary.is_none() {
                        primary = Some((tid, cid, beat));
                    }
                }
            }

            if let Some((pt, pc, pb)) = primary {
                self.project.selected_clip = Some((pt, pc));
                self.project.selected_track = pt;
                self.record_undo(Edit::new(
                    if self.project.selected_clips.len() > 1 {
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
            self.selection.notes.clear();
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
            self.project.selected_clips = [(track_id, r)].into();
            self.selection.notes.clear();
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

    /// Join clips covered by the active range selection or multi-clip selection (`Cmd/Ctrl+J`).
    ///
    /// Joined audio is made from the rendered (warped, transposed) audio of the clips. While some
    /// of it is still being rendered, the join waits.
    pub fn join_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        self.pending_join = Some(PendingJoin {
            ranges: self.join_ranges(),
            revision: self.history.revision(),
        });
        self.join_when_rendered(cx);
    }

    /// The beats to join, by track.
    fn join_ranges(&self) -> Vec<(TrackId, f64, f64)> {
        let range = self.selection.time.filter(|s| s.is_range() && !self.is_about_clip_bars());
        if let Some(sel) = range {
            return vec![(sel.track_id, sel.start(), sel.end())];
        }
        let selected = self.clip_selection();
        if selected.len() < 2 {
            // A single clip becomes one without repeats.
            return match (selected.first(), self.selected_span()) {
                (Some(&(track_id, _)), Some((start, end))) => vec![(track_id, start, end)],
                _ => Vec::new(),
            };
        }
        // Each track with at least two selected clips.
        let tracks = self.project.tracks.iter();
        tracks
            .filter_map(|track| {
                let clips = || track.clips.iter().filter(|c| selected.contains(&(track.id, c.id)));
                let start = clips().map(|c| c.start_beat).min_by(f64::total_cmp)?;
                let end = clips().map(|c| c.end_beat()).max_by(f64::total_cmp)?;
                (clips().count() >= 2).then_some((track.id, start, end))
            })
            .collect()
    }

    /// Go on with [`Self::join_selection`] if all audio it needs is there.
    pub(super) fn join_when_rendered(&mut self, cx: &mut Context<Self>) {
        let Some(join) = self.pending_join.take() else {
            return;
        };
        if join.revision != self.history.revision() {
            self.status_message = Some("Clips not joined: the project changed meanwhile".into());
            cx.notify();
            return;
        }
        if !self.audio_is_rendered(&join.ranges) {
            self.status_message = Some("Joining once the audio is processed…".into());
            self.pending_join = Some(join);
            cx.notify();
            return;
        }

        let before = self.project.clone();
        let mut joined = None;
        for (track_id, start, end) in join.ranges {
            if let Some(clip_id) = self.project.join_clips_in_range(track_id, start, end) {
                joined = Some((track_id, clip_id, start));
            }
        }
        let Some((track_id, new_cid, start_beat)) = joined else {
            return;
        };
        self.selection.time = None;
        self.selection.notes.clear();
        self.status_message = None;
        self.record_undo(
            Edit::new("Join Clips", before, FocusTarget::Track { track_id }).then_focus(
                FocusTarget::Clip {
                    track_id,
                    clip_id: new_cid,
                    start_beat,
                },
            ),
        );
        self.sync_engine();
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Nudge selected clip(s) horizontally by one arrangement snap-grid step in `direction`
    /// (`> 0` right, `< 0` left), snapping off-grid selections to the nearest grid line in
    /// that direction first while preserving relative offsets.
    pub fn nudge_selected_clips(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let targets: Vec<(TrackId, ClipId)> = if !self.project.selected_clips.is_empty() {
            self.project.selected_clips.iter().copied().collect()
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
            // Whole clips move, as when dragging them.
            self.selection.time = self.selection.time.filter(|s| !s.is_range());
            self.carry_clip_automation(&before, &keys);
            self.project.clear_under_clips(&keys);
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

    /// Delete all currently selected clips and the automation under them in a single undoable
    /// action.
    pub fn delete_selected_clips(&mut self, cx: &mut Context<Self>) {
        let targets = self.clips_to_edit();
        let Some(&(first_track, _)) = targets.first() else {
            return;
        };
        let before = self.project.clone();
        let mut removed = 0usize;
        for (tid, cid) in targets {
            let Some(clip) = self.project.clip(tid, cid) else {
                continue;
            };
            let (start, end) = (clip.start_beat, clip.start_beat + clip.length_beats);
            if self.project.remove_clip(tid, cid) {
                self.project.clear_track_automation(tid, start, end);
                removed += 1;
            }
        }
        if removed > 0 {
            self.selection.notes.clear();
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

    /// Choose files that fit the track and place them at `start_beat`.
    pub fn import_files_dialog(
        &mut self,
        track_id: TrackId,
        start_beat: f64,
        cx: &mut Context<Self>,
    ) {
        let (name, extensions) = match self.project.track(track_id).map(|t| t.kind) {
            Some(TrackKind::Audio) => ("Audio", AUDIO_EXTENSIONS),
            Some(TrackKind::Midi) => ("MIDI", MIDI_EXTENSIONS),
            _ => return,
        };
        self.choose_files(
            move |dialog| dialog.add_filter(name, extensions).pick_files(),
            move |app, paths, cx| app.import_files(Some(track_id), paths, start_beat, cx),
            cx,
        );
    }

    /// Add an empty MIDI clip of four bars, replacing what is there, and select it.
    pub fn add_midi_clip(&mut self, track_id: TrackId, start_beat: f64, cx: &mut Context<Self>) {
        const BARS: u32 = 4;
        let before = self.project.clone();
        let length = (BARS * self.project.beats_per_bar.max(1)) as f64;
        let clip = ClipKind::Midi(MidiClip::new(Vec::new()));
        if let Some(cid) = self
            .project
            .add_clip(track_id, MIDI_CLIP_NAME, start_beat, length, clip)
        {
            self.project.clear_under_clips(&[(track_id, cid)]);
            self.selection.notes.clear();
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
            self.selection.notes.clear();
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
                        app.focus_new_track(id, cx);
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
                            let file = app.project.audio_files.add(path, &buffer);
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
                                ClipKind::Audio(AudioClip::new(buffer, name, Some(file))),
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
                    app.selection.notes.clear();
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
