//! Audio clip warping, pitch/transpose, clip gain, and background render orchestration.

use std::sync::Arc;
use std::time::Duration;

use daw_core::{
    ClipId, ClipKind, DawHost, Edit, FocusTarget, MAX_SEG_BPM, MIN_SEG_BPM, Project, TrackId,
    WarpMode, clip_gain_to_db, db_to_clip_gain, sanitize_clip_gain, sanitize_transpose_semitones,
};
use daw_engine::AudioRenderRequest;
use daw_ui::snap_to_grid;
use gpui_kit::*;

use super::{DawApp, DragState};

/// Debounce interval while dragging continuous warp/pitch parameters or warp markers.
pub const WARP_DRAG_DEBOUNCE: Duration = Duration::from_millis(150);

/// Which scalar parameter in Audio Clip Detail is being vertically dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipParamDragKind {
    SegBpm,
    Transpose,
    GainDb,
    BeatsEnvelope,
    TonesGrainMs,
    TextureGrain,
    TextureFlux,
    ComplexProFormants,
    ComplexProEnvelope,
}

impl ClipParamDragKind {
    pub const fn undo_label(self) -> &'static str {
        match self {
            Self::SegBpm => "Change Segment BPM",
            Self::Transpose => "Change Clip Pitch",
            Self::GainDb => "Change Clip Gain",
            Self::BeatsEnvelope => "Change Beats Envelope",
            Self::TonesGrainMs => "Change Tones Grain Size",
            Self::TextureGrain => "Change Texture Grain Size",
            Self::TextureFlux => "Change Texture Flux",
            Self::ComplexProFormants => "Change Complex Pro Formants",
            Self::ComplexProEnvelope => "Change Complex Pro Envelope",
        }
    }

    pub const fn requires_render(self) -> bool {
        !matches!(self, Self::GainDb)
    }
}

impl<H: DawHost> DawApp<H> {
    #[inline]
    pub fn engine_sample_rate(&self) -> u32 {
        self.engine
            .as_ref()
            .map(|e| e.sample_rate())
            .unwrap_or(self.project.sample_rate.max(44_100))
    }

    #[inline]
    pub fn is_audio_clip_rendering(&self, track_id: TrackId, clip_id: ClipId) -> bool {
        self.audio_render.is_rendering(track_id, clip_id)
    }

    /// Schedule (or bypass / cache-hit) an offline render for one Audio Clip.
    pub fn schedule_audio_clip_render(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        debounce: Duration,
    ) {
        let engine_sr = self.engine_sample_rate();
        let project_bpm = self.project.bpm;

        let req = {
            let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
                return;
            };
            let ClipKind::Audio(audio) = &mut clip.kind else {
                return;
            };

            if !audio.needs_render(engine_sr) {
                self.audio_render.cancel_clip(track_id, clip_id);
                if !Arc::ptr_eq(&audio.buffer, &audio.source) {
                    audio.buffer = Arc::clone(&audio.source);
                    self.sync_track_clips_only(track_id);
                }
                return;
            }

            let key = audio.cache_key(engine_sr, project_bpm);
            let gen_entry = self
                .audio_render_gen
                .entry((track_id, clip_id))
                .or_insert(0);
            *gen_entry += 1;
            let generation = *gen_entry;

            AudioRenderRequest {
                track_id,
                clip_id,
                generation,
                key,
                source: Arc::clone(&audio.source),
                warp: audio.warp.clone(),
                project_bpm,
                transpose_semitones: audio.transpose_semitones,
                engine_sr,
                debounce,
            }
        };

        if let Some(cached) = self.audio_render.request(req) {
            if let Some(clip) = self.project.clip_mut(track_id, clip_id)
                && let ClipKind::Audio(audio) = &mut clip.kind
            {
                audio.buffer = cached;
            }
            self.sync_track_clips_only(track_id);
        }
    }

    /// Whether all clips in `ranges` play the audio their settings ask for. Starts rendering what
    /// is missing and not on its way yet.
    pub(super) fn audio_is_rendered(&mut self, ranges: &[(TrackId, f64, f64)]) -> bool {
        let mut outdated = Vec::new();
        for &(track_id, start, end) in ranges {
            let clips = self.project.track(track_id).map_or(&[][..], |t| &t.clips);
            let inside = clips.iter().filter(|c| c.start_beat < end && c.end_beat() > start);
            outdated.extend(inside.map(|c| (track_id, c.id)));
        }
        outdated.retain(|&(track_id, clip_id)| !self.plays_current_render(track_id, clip_id));
        for &(track_id, clip_id) in &outdated {
            if !self.is_audio_clip_rendering(track_id, clip_id) {
                self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
            }
        }
        outdated.iter().all(|&(track_id, clip_id)| self.plays_current_render(track_id, clip_id))
    }

    fn plays_current_render(&self, track_id: TrackId, clip_id: ClipId) -> bool {
        let Some(ClipKind::Audio(audio)) = self.project.clip(track_id, clip_id).map(|c| &c.kind)
        else {
            return true;
        };
        let engine_sr = self.engine_sample_rate();
        if !audio.needs_render(engine_sr) {
            return Arc::ptr_eq(&audio.buffer, &audio.source);
        }
        let key = audio.cache_key(engine_sr, self.project.bpm);
        let current = self.audio_render.lookup_cached(key);
        current.is_some_and(|current| Arc::ptr_eq(&current, &audio.buffer))
    }

    /// Give the clips of `next`, about to replace the open project, the rendered audio that is
    /// still around: the render they need, or else the one the clip plays now, which it keeps
    /// playing until the new one is ready.
    pub(super) fn reuse_audio_renders(&self, next: &mut Project) {
        let engine_sr = self.engine_sample_rate();
        let project_bpm = next.bpm;
        for (track_id, clip_id, audio) in next.audio_clips_mut() {
            if !audio.needs_render(engine_sr) {
                continue;
            }
            let playing = || match &self.project.clip(track_id, clip_id)?.kind {
                ClipKind::Audio(now) if Arc::ptr_eq(&now.source, &audio.source) => {
                    Some(Arc::clone(&now.buffer))
                }
                _ => None,
            };
            let key = audio.cache_key(engine_sr, project_bpm);
            if let Some(buffer) = self.audio_render.lookup_cached(key).or_else(playing) {
                audio.buffer = buffer;
            }
        }
    }

    /// Schedule renders for all Audio Clips in the project that need SRC / warping / pitch.
    /// When `only_warped == true` (e.g. after a Project BPM change), unwarped clips are skipped.
    pub fn schedule_all_audio_clip_renders(&mut self, only_warped: bool) {
        self.schedule_all_audio_clip_renders_with_debounce(only_warped, Duration::ZERO);
    }

    /// Schedule renders for all Audio Clips in the project with an explicit debounce delay.
    pub fn schedule_all_audio_clip_renders_with_debounce(
        &mut self,
        only_warped: bool,
        debounce: Duration,
    ) {
        let engine_sr = self.engine_sample_rate();
        let targets: Vec<(TrackId, ClipId)> = self
            .project
            .tracks
            .iter()
            .flat_map(|t| {
                t.clips.iter().filter_map(move |c| {
                    if let ClipKind::Audio(a) = &c.kind {
                        if only_warped && !a.warp.enabled {
                            return None;
                        }
                        if a.needs_render(engine_sr) || !Arc::ptr_eq(&a.buffer, &a.source) {
                            return Some((t.id, c.id));
                        }
                    }
                    None
                })
            })
            .collect();

        for (tid, cid) in targets {
            self.schedule_audio_clip_render(tid, cid, debounce);
        }
    }

    /// Drain completed background audio renders and swap them into clips + the RT engine.
    pub fn apply_completed_audio_renders(&mut self, cx: &mut Context<Self>) {
        let completed = self.audio_render.drain_completed();
        if completed.is_empty() {
            return;
        }
        let engine_sr = self.engine_sample_rate();
        let project_bpm = self.project.bpm;
        let mut touched_tracks = Vec::new();

        for item in completed {
            let expected_gen = self
                .audio_render_gen
                .get(&(item.track_id, item.clip_id))
                .copied();
            if expected_gen != Some(item.generation) {
                continue;
            }
            let Some(clip) = self.project.clip_mut(item.track_id, item.clip_id) else {
                continue;
            };
            let ClipKind::Audio(audio) = &mut clip.kind else {
                continue;
            };
            if audio.cache_key(engine_sr, project_bpm) != item.key {
                continue;
            }
            audio.buffer = item.buffer;
            if !touched_tracks.contains(&item.track_id) {
                touched_tracks.push(item.track_id);
            }
        }

        for tid in &touched_tracks {
            self.sync_track_clips_only(*tid);
        }
        if !touched_tracks.is_empty() {
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
        self.join_when_rendered(cx);
    }

    /// Toggle `warp.enabled` on an Audio Clip (non-destructive; zero cost when disabled).
    pub fn toggle_audio_clip_warp(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let bpm = self.project.bpm;
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        let new_enabled = !audio.warp.enabled;
        if !audio.set_warp_enabled(new_enabled, bpm) {
            return;
        }
        self.selection.warp_marker = None;

        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        self.record_undo(Edit::new(
            if new_enabled { "Enable Warp" } else { "Disable Warp" },
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Change an Audio Clip's Warp Mode.
    pub fn set_audio_clip_warp_mode(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        mode: WarpMode,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        if audio.warp.mode == mode {
            return;
        }
        audio.warp.mode = mode;

        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        self.record_undo(Edit::new(
            format!("Set Warp Mode: {}", mode.label()),
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_clip_detail(cx);
        cx.notify();
    }

    /// Halve (`0.5`) or double (`2.0`) an Audio Clip's `seg_bpm` and marker beats.
    pub fn scale_audio_clip_seg_bpm(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        factor: f64,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        if !audio.warp.enabled {
            return;
        }
        audio.warp.scale_tempo(factor);
        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        self.record_undo(Edit::new(
            if factor < 1.0 {
                "Halve Segment BPM"
            } else {
                "Double Segment BPM"
            },
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Cycle `BeatsPreserve` (`Transients` → `1/4` → `1/8` → `1/16` → `1/32`).
    pub fn cycle_audio_clip_beats_preserve(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        let WarpMode::Beats { preserve, .. } = &mut audio.warp.mode else {
            return;
        };
        *preserve = preserve.next();
        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        self.record_undo(Edit::new(
            "Change Beats Preserve",
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_clip_detail(cx);
    }

    /// Cycle `BeatsLoopMode` (`Off` → `Fwd` → `Fwd-Back`).
    pub fn cycle_audio_clip_beats_loop_mode(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        let WarpMode::Beats { loop_mode, .. } = &mut audio.warp.mode else {
            return;
        };
        *loop_mode = loop_mode.next();
        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        self.record_undo(Edit::new(
            "Change Beats Loop Mode",
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_clip_detail(cx);
    }

    /// Insert a Warp Marker at clip-local `target_beat` (mapping `source_sec` through the live `WarpMap`).
    /// `raw_beat` is the unsnapped pointer beat used to validate clicks near clip edges when grid snap
    /// rounds slightly beyond `[start_beat, end_beat]`.
    pub fn insert_audio_warp_marker(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        target_beat: f64,
        raw_beat: f64,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        if !audio.warp.enabled {
            return;
        }
        let dur = audio.source.duration_secs();
        if dur <= 1e-9 {
            return;
        }
        if audio.warp.markers.is_empty() {
            audio.warp.ensure_default_markers(dur);
        }
        let before_map = audio.warp_map();
        let start_b = before_map.start_beat();
        let end_b = before_map.end_beat();
        let min_place = start_b.max(0.0);
        if (target_beat < min_place - 1e-3 && raw_beat < min_place - 1e-3)
            || (target_beat > end_b + 1e-3 && raw_beat > end_b + 1e-3)
        {
            return;
        }
        let clamped_beat = target_beat.clamp(min_place, end_b);
        let (source_sec, snapped_beat) = if (clamped_beat - start_b).abs() <= 1e-6 {
            (0.0, start_b)
        } else if (clamped_beat - end_b).abs() <= 1e-6 {
            (dur, end_b)
        } else {
            (before_map.beat_to_source_sec(clamped_beat), clamped_beat)
        };
        let Some(idx) = audio.warp.insert_marker(source_sec, snapped_beat, dur) else {
            return;
        };
        let after_map = audio.warp_map();
        let map_changed = (after_map.start_beat() - before_map.start_beat()).abs() > 1e-6
            || (after_map.end_beat() - before_map.end_beat()).abs() > 1e-6;
        self.selection.warp_marker = Some((track_id, clip_id, idx));
        if map_changed {
            self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
            self.notify_arrangement(cx);
        }
        self.record_undo(Edit::new(
            "Add Warp Marker",
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_clip_detail(cx);
    }

    /// Delete a Warp Marker by index.
    pub fn delete_audio_warp_marker(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        marker_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        // Ableton Live rule: a warped clip always keeps at least one Warp Marker.
        if !audio.warp.enabled
            || audio.warp.markers.len() <= 1
            || audio.warp.remove_marker(marker_idx).is_none()
        {
            return;
        }
        self.selection.warp_marker = None;
        self.hover.warp_marker = None;
        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        self.record_undo(Edit::new(
            "Delete Warp Marker",
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Begin dragging an existing Warp Marker horizontally.
    pub fn start_drag_warp_marker(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        marker_idx: usize,
        start_x: Pixels,
        shift_slide: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let ClipKind::Audio(audio) = &clip.kind else {
            return;
        };
        let Some(&marker) = audio.warp.markers.get(marker_idx) else {
            return;
        };
        let orig_warp = audio.warp.clone();
        let orig_map = audio.warp_map();
        self.selection.warp_marker = Some((track_id, clip_id, marker_idx));
        self.drag.warp = Some(orig_warp);
        self.drag.warp_map = Some(orig_map);
        self.begin_drag_undo(
            "Move Warp Marker",
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat: clip.start_beat,
            },
        );
        self.drag.state = Some(DragState::DragWarpMarker {
            track_id,
            clip_id,
            marker_idx,
            start_x,
            orig_beat: marker.beat,
            shift_slide,
            has_changed: false,
        });
        self.notify_clip_detail(cx);
    }

    /// Update an active Warp Marker drag from the root mouse-move handler.
    pub(super) fn update_drag_warp_marker(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        marker_idx: usize,
        start_x: Pixels,
        orig_beat: f64,
        shift_slide: bool,
        cur_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let dx_px = f32::from(cur_x - start_x) as f64;
        let px_per_beat = self.detail.view.px_per_beat.max(1.0) as f64;
        let delta_beats = dx_px / px_per_beat;
        // Respect active Grid Snap with Cmd (macOS) / Ctrl (Win/Linux) inversion (XOR).
        let snap = self.detail_snap_beats();

        let Some(orig_warp) = self.drag.warp.as_ref() else {
            return;
        };
        let mut next_warp = orig_warp.clone();

        let changed = if let Some(clip) = self.project.clip_mut(track_id, clip_id)
            && let ClipKind::Audio(audio) = &mut clip.kind
        {
            let dur = audio.source.duration_secs();
            if shift_slide {
                // Shift+Drag slides the waveform 1:1 underneath the fixed marker beat:
                // dragging right pulls earlier audio rightward under the marker.
                let new_src = if let Some(orig_map) = self.drag.warp_map.as_ref() {
                    orig_map.beat_to_source_sec(orig_beat - delta_beats)
                } else {
                    let secs_per_beat = 60.0 / orig_warp.seg_bpm.max(20.0);
                    orig_warp
                        .markers
                        .get(marker_idx)
                        .map_or(0.0, |m| m.source_sec - delta_beats * secs_per_beat)
                };
                next_warp.move_marker_source(marker_idx, new_src, dur);
            } else {
                let raw_beat = orig_beat + delta_beats;
                if let Some((raw_min_b, max_b)) = next_warp.marker_beat_bounds(marker_idx) {
                    // Keep markers at >= 0.0 so they never disappear off the left edge of 1.1.1.
                    let min_b = raw_min_b.max(0.0);
                    let target_beat = if snap > 0.0 {
                        let s = snap_to_grid(raw_beat, snap);
                        if s < min_b {
                            if marker_idx == 0 {
                                0.0
                            } else {
                                let next_grid = (min_b / snap).floor() * snap + snap;
                                if next_grid < max_b { next_grid } else { min_b }
                            }
                        } else if s > max_b {
                            let prev_grid = (max_b / snap).ceil() * snap - snap;
                            if prev_grid > min_b { prev_grid } else { max_b }
                        } else {
                            s
                        }
                    } else {
                        raw_beat.clamp(min_b, max_b)
                    };
                    next_warp.move_marker_beat(marker_idx, target_beat, dur);
                }
            }
            if audio.warp != next_warp {
                audio.warp = next_warp;
                true
            } else {
                false
            }
        } else {
            false
        };

        if changed {
            if let Some(DragState::DragWarpMarker { has_changed, .. }) = &mut self.drag.state {
                *has_changed = true;
            }
            self.schedule_audio_clip_render(track_id, clip_id, WARP_DRAG_DEBOUNCE);
            self.notify_clip_detail(cx);
        }
    }

    /// Begin vertical drag on a Clip Detail numeric control (`Seg. BPM`, `Pitch`, `Gain`, mode params).
    pub fn start_drag_clip_param(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        kind: ClipParamDragKind,
        start_y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let ClipKind::Audio(audio) = &clip.kind else {
            return;
        };
        let sel_marker = self
            .selection.warp_marker
            .filter(|&(tid, cid, _)| tid == track_id && cid == clip_id)
            .map(|(_, _, idx)| idx);
        let orig_value: f64 = match kind {
            ClipParamDragKind::SegBpm => audio.warp.segment_bpm_for_marker(sel_marker),
            ClipParamDragKind::Transpose => audio.transpose_semitones as f64,
            ClipParamDragKind::GainDb => {
                let db = clip_gain_to_db(audio.effective_gain());
                if db.is_finite() { db as f64 } else { -60.0 }
            }
            ClipParamDragKind::BeatsEnvelope => match audio.warp.mode {
                WarpMode::Beats { envelope, .. } => (envelope * 100.0) as f64,
                _ => 100.0,
            },
            ClipParamDragKind::TonesGrainMs => match audio.warp.mode {
                WarpMode::Tones { grain_size_ms } => grain_size_ms as f64,
                _ => 30.0,
            },
            ClipParamDragKind::TextureGrain => match audio.warp.mode {
                WarpMode::Texture { grain_size, .. } => grain_size as f64,
                _ => 65.0,
            },
            ClipParamDragKind::TextureFlux => match audio.warp.mode {
                WarpMode::Texture { flux, .. } => (flux * 100.0) as f64,
                _ => 0.0,
            },
            ClipParamDragKind::ComplexProFormants => match audio.warp.mode {
                WarpMode::ComplexPro { formants, .. } => (formants * 100.0) as f64,
                _ => 100.0,
            },
            ClipParamDragKind::ComplexProEnvelope => match audio.warp.mode {
                WarpMode::ComplexPro { envelope, .. } => envelope as f64,
                _ => 128.0,
            },
        };

        if kind == ClipParamDragKind::SegBpm {
            self.drag.warp = Some(audio.warp.clone());
        }
        self.begin_drag_undo(
            kind.undo_label(),
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat: clip.start_beat,
            },
        );
        self.drag.state = Some(DragState::DragClipParam {
            track_id,
            clip_id,
            kind,
            start_y,
            orig_value,
        });
        self.notify_clip_detail(cx);
    }

    /// Update an active Clip Detail numeric parameter drag.
    pub(super) fn update_drag_clip_param(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        kind: ClipParamDragKind,
        start_y: Pixels,
        orig_value: f64,
        cur_y: Pixels,
        fine: bool,
        cx: &mut Context<Self>,
    ) {
        // Dragging upward increases value.
        let dy = f32::from(start_y - cur_y) as f64;
        let sens = if fine { 0.2 } else { 1.0 };

        let changed = if let Some(clip) = self.project.clip_mut(track_id, clip_id)
            && let ClipKind::Audio(audio) = &mut clip.kind
        {
            match kind {
                ClipParamDragKind::SegBpm => {
                    let target = (orig_value + dy * 0.5 * sens).clamp(MIN_SEG_BPM, MAX_SEG_BPM);
                    let rounded = (target * 10.0).round() / 10.0;
                    let sel_marker = self
                        .selection.warp_marker
                        .filter(|&(tid, cid, _)| tid == track_id && cid == clip_id)
                        .map(|(_, _, idx)| idx);
                    let mut next_warp = self
                        .drag.warp
                        .clone()
                        .unwrap_or_else(|| audio.warp.clone());
                    next_warp.set_segment_bpm_for_marker(sel_marker, rounded);
                    if audio.warp != next_warp {
                        audio.warp = next_warp;
                        true
                    } else {
                        false
                    }
                }
                ClipParamDragKind::Transpose => {
                    let step = if fine { 0.1 } else { 1.0 };
                    let raw = orig_value + dy * (if fine { 0.05 } else { 0.25 });
                    let snapped = (raw / step).round() * step;
                    let target = sanitize_transpose_semitones(snapped as f32);
                    if (audio.transpose_semitones - target).abs() > 1e-4 {
                        audio.transpose_semitones = target;
                        true
                    } else {
                        false
                    }
                }
                ClipParamDragKind::GainDb => {
                    let db = (orig_value + dy * 0.3 * sens).clamp(-60.0, 24.0);
                    let target = sanitize_clip_gain(db_to_clip_gain(db as f32));
                    if (audio.gain - target).abs() > 1e-5 {
                        audio.gain = target;
                        true
                    } else {
                        false
                    }
                }
                ClipParamDragKind::BeatsEnvelope => {
                    if let WarpMode::Beats { envelope, .. } = &mut audio.warp.mode {
                        let target = ((orig_value + dy * 0.5 * sens).clamp(0.0, 100.0) / 100.0) as f32;
                        if (*envelope - target).abs() > 1e-4 {
                            *envelope = target;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ClipParamDragKind::TonesGrainMs => {
                    if let WarpMode::Tones { grain_size_ms } = &mut audio.warp.mode {
                        let target = (orig_value + dy * 0.4 * sens).clamp(12.0, 100.0).round() as f32;
                        if (*grain_size_ms - target).abs() > 1e-4 {
                            *grain_size_ms = target;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ClipParamDragKind::TextureGrain => {
                    if let WarpMode::Texture { grain_size, .. } = &mut audio.warp.mode {
                        let target = (orig_value + dy * 0.8 * sens).clamp(2.0, 263.0).round() as f32;
                        if (*grain_size - target).abs() > 1e-4 {
                            *grain_size = target;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ClipParamDragKind::TextureFlux => {
                    if let WarpMode::Texture { flux, .. } = &mut audio.warp.mode {
                        let target = ((orig_value + dy * 0.5 * sens).clamp(0.0, 100.0) / 100.0) as f32;
                        if (*flux - target).abs() > 1e-4 {
                            *flux = target;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ClipParamDragKind::ComplexProFormants => {
                    if let WarpMode::ComplexPro { formants, .. } = &mut audio.warp.mode {
                        let target = ((orig_value + dy * 0.5 * sens).clamp(0.0, 100.0) / 100.0) as f32;
                        if (*formants - target).abs() > 1e-4 {
                            *formants = target;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ClipParamDragKind::ComplexProEnvelope => {
                    if let WarpMode::ComplexPro { envelope, .. } = &mut audio.warp.mode {
                        let target = (orig_value + dy * 0.8 * sens).clamp(8.0, 256.0).round() as f32;
                        if (*envelope - target).abs() > 1e-4 {
                            *envelope = target;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
            }
        } else {
            false
        };

        if changed {
            if kind.requires_render() {
                self.schedule_audio_clip_render(track_id, clip_id, WARP_DRAG_DEBOUNCE);
            } else {
                // Clip Gain is applied directly on the audio thread — instant sync, zero renders!
                self.sync_track_clips_only(track_id);
                self.notify_arrangement(cx);
            }
            self.notify_clip_detail(cx);
        }
    }

    /// Double-click reset for Clip Detail numeric parameters (`Gain` → `0 dB`, `Pitch` → `0 st`, etc.).
    pub fn reset_clip_param(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        kind: ClipParamDragKind,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let bpm = self.project.bpm;
        let Some(clip) = self.project.clip_mut(track_id, clip_id) else {
            return;
        };
        let start_beat = clip.start_beat;
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return;
        };
        let sel_marker = self
            .selection.warp_marker
            .filter(|&(tid, cid, _)| tid == track_id && cid == clip_id)
            .map(|(_, _, idx)| idx);
        let changed = match kind {
            ClipParamDragKind::SegBpm => audio.warp.set_segment_bpm_for_marker(sel_marker, bpm),
            ClipParamDragKind::Transpose => {
                if audio.transpose_semitones.abs() > 1e-4 {
                    audio.transpose_semitones = 0.0;
                    true
                } else {
                    false
                }
            }
            ClipParamDragKind::GainDb => {
                if (audio.gain - 1.0).abs() > 1e-5 {
                    audio.gain = 1.0;
                    true
                } else {
                    false
                }
            }
            ClipParamDragKind::BeatsEnvelope => match &mut audio.warp.mode {
                WarpMode::Beats { envelope, .. } if (*envelope - 1.0).abs() > 1e-4 => {
                    *envelope = 1.0;
                    true
                }
                _ => false,
            },
            ClipParamDragKind::TonesGrainMs => match &mut audio.warp.mode {
                WarpMode::Tones { grain_size_ms } if (*grain_size_ms - 30.0).abs() > 1e-4 => {
                    *grain_size_ms = 30.0;
                    true
                }
                _ => false,
            },
            ClipParamDragKind::TextureGrain => match &mut audio.warp.mode {
                WarpMode::Texture { grain_size, .. } if (*grain_size - 65.0).abs() > 1e-4 => {
                    *grain_size = 65.0;
                    true
                }
                _ => false,
            },
            ClipParamDragKind::TextureFlux => match &mut audio.warp.mode {
                WarpMode::Texture { flux, .. } if flux.abs() > 1e-4 => {
                    *flux = 0.0;
                    true
                }
                _ => false,
            },
            ClipParamDragKind::ComplexProFormants => match &mut audio.warp.mode {
                WarpMode::ComplexPro { formants, .. } if (*formants - 1.0).abs() > 1e-4 => {
                    *formants = 1.0;
                    true
                }
                _ => false,
            },
            ClipParamDragKind::ComplexProEnvelope => match &mut audio.warp.mode {
                WarpMode::ComplexPro { envelope, .. } if (*envelope - 128.0).abs() > 1e-4 => {
                    *envelope = 128.0;
                    true
                }
                _ => false,
            },
        };
        if !changed {
            return;
        }
        if kind.requires_render() {
            self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        } else {
            self.sync_track_clips_only(track_id);
            self.notify_arrangement(cx);
        }
        self.record_undo(Edit::new(
            kind.undo_label(),
            before,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        ));
        self.notify_clip_detail(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use daw_core::{AudioBuffer, AudioClip, ClipId, ClipKind, Project, TrackId, TrackKind};
    use daw_engine::render_audio_clip;
    use gpui_kit::TestAppContext;

    use crate::app::DawApp;
    use crate::app::test_support::TestPluginHost;
    use crate::app::tests::open_test_daw;

    fn audio(project: &mut Project, id: (TrackId, ClipId)) -> &mut AudioClip {
        match &mut project.clip_mut(id.0, id.1).unwrap().kind {
            ClipKind::Audio(audio) => audio,
            ClipKind::Midi(_) => panic!("not an audio clip"),
        }
    }

    /// A track with two warped clips, selected, whose audio has not been rendered yet.
    fn two_warped_clips(app: &mut DawApp<TestPluginHost>) -> (TrackId, [ClipId; 2]) {
        app.project.bpm = 100.0;
        app.project.sample_rate = 48_000;
        let track = app.project.add_track(TrackKind::Audio, None);
        let clips = [(0.0, 0.02), (2.0, 0.05)].map(|(start, step)| {
            let sound: Vec<f32> = (0..48_000).map(|i| (i as f32 * step).sin() * 0.5).collect();
            let source = Arc::new(AudioBuffer::from_stereo(48_000, sound.clone(), sound));
            let mut clip = AudioClip::new(source, "loop.wav".into(), None);
            clip.warp.seg_bpm = 120.0;
            clip.warp.enabled = true;
            clip.warp.ensure_default_markers(1.0);
            app.project.add_clip(track, "Loop", start, 2.0, ClipKind::Audio(clip)).unwrap()
        });
        app.project.selected_clips = clips.iter().map(|&clip| (track, clip)).collect();
        (track, clips)
    }

    #[gpui_kit::test]
    fn joining_waits_for_the_rendered_audio(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        let (track, expected) = app.update(cx, |app, cx| {
            let (track, clips) = two_warped_clips(app);
            let expected = clips.map(|clip| {
                let audio = audio(&mut app.project, (track, clip));
                let cancel = AtomicBool::new(false);
                render_audio_clip(&audio.source, &audio.warp, 100.0, 0.0, 48_000, &cancel).unwrap()
            });
            app.join_selection(cx);
            assert_eq!(app.project.track(track).unwrap().clips.len(), 2, "joined too early");
            (track, expected.map(|audio| audio.left).concat())
        });

        app.update(cx, |app, cx| {
            let started = std::time::Instant::now();
            while app.pending_join.is_some() {
                assert!(started.elapsed().as_secs() < 20, "never joined");
                std::thread::sleep(std::time::Duration::from_millis(5));
                app.apply_completed_audio_renders(cx);
            }
            let clip = app.project.track(track).unwrap().clips[0].id;
            assert_eq!(app.project.track(track).unwrap().clips.len(), 1);
            assert!(audio(&mut app.project, (track, clip)).source.left[..] == expected[..]);
            app.undo(cx);
            assert_eq!(app.project.track(track).unwrap().clips.len(), 2);
        });
    }

    #[gpui_kit::test]
    fn a_waiting_join_gives_up_when_the_project_changes(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        app.update(cx, |app, cx| {
            let (track, clips) = two_warped_clips(app);
            app.join_selection(cx);
            app.toggle_audio_clip_warp(track, clips[0], cx);
            app.join_when_rendered(cx);
            assert!(app.pending_join.is_none());
            assert_eq!(app.project.track(track).unwrap().clips.len(), 2);
        });
    }

    #[gpui_kit::test]
    fn a_restored_project_keeps_playing_the_rendered_audio(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        app.update(cx, |app, _| {
            let silence =
                || Arc::new(AudioBuffer::from_stereo(48_000, vec![0.0; 4800], vec![0.0; 4800]));
            let (source, rendered) = (silence(), silence());
            let track = app.project.add_track(TrackKind::Audio, None);
            let clip = AudioClip::new(source, "loop.wav".into(), None);
            let kind = ClipKind::Audio(clip);
            let clip = app.project.add_clip(track, "Loop", 0.0, 4.0, kind).unwrap();
            let id = (track, clip);
            audio(&mut app.project, id).warp.enabled = true;
            audio(&mut app.project, id).buffer = Arc::clone(&rendered);

            // As in the undo history: warped, without its render.
            let mut restored = app.project.clone();
            audio(&mut restored, id).drop_render();
            let mut unwarped = restored.clone();
            audio(&mut unwarped, id).warp.enabled = false;

            app.reuse_audio_renders(&mut restored);
            assert!(Arc::ptr_eq(&audio(&mut restored, id).buffer, &rendered));

            app.reuse_audio_renders(&mut unwarped);
            let unwarped = audio(&mut unwarped, id);
            assert_eq!(
                unwarped.needs_render(app.engine_sample_rate()),
                !Arc::ptr_eq(&unwarped.buffer, &unwarped.source)
            );
        });
    }
}
