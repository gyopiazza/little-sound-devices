//! Playback, the playhead, the loop region and tempo.

use std::time::{Duration, Instant};

use daw_core::{
    DawHost, Edit, EngineCommand, FocusTarget, MIN_LENGTH_BEATS, MeterSnapshot, Project,
    beats_to_samples, format_bars_beats, format_mm_ss_mmm, nudge_beat_snapped, parse_bars_beats,
    parse_mm_ss_mmm, samples_to_beats,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::{ActivePanel, DawApp, DragState};
use daw_ui::{RegionDrag, RegionHandle, is_pan_mod};
use gpui_kit::MouseDownEvent;

/// Which transport bar readout is currently being edited inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportEditField {
    Bpm,
    TimePosition,
    BarsPosition,
}

/// Active inline editor state for a transport bar readout (BPM, MM:SS.mmm, or Bar.Beat.16th).
pub struct TransportEditState {
    pub field: TransportEditField,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

impl<H: DawHost> DawApp<H> {
    /// Smooth, sub-pixel playhead position in musical beats.
    #[inline]
    pub fn current_playhead_beat(&self) -> f64 {
        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);
        (self.playhead_samples / sr) * (bpm / 60.0)
    }

    /// Canonical Arrangement Insert Marker beat where normal playback starts.
    #[inline]
    pub fn effective_insert_marker_beat(&self) -> f64 {
        self.selection.time
            .map(|sel| sel.start())
            .unwrap_or(self.insert_marker_beat)
            .max(0.0)
    }

    /// Move the Arrangement Insert Marker to `beat` without moving the Playhead
    /// (the Playhead moves when playback starts from the Insert Marker).
    pub fn set_insert_marker_beat(&mut self, beat: f64, _cx: &mut Context<Self>) {
        self.insert_marker_beat = beat.max(0.0);
    }

    pub(super) fn play_from_samples(
        &mut self,
        start_samples: u64,
        stop_at_sample: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        self.play_selection_stop_sample = stop_at_sample;
        self.transport.sample_position = start_samples;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetStopAtSample(stop_at_sample));
            eng.send(EngineCommand::SeekSamples(start_samples));
        }
        self.start_engine_playback();
        self.playhead_clock.snap_to(start_samples, now);
        self.playhead_samples = start_samples as f64;
        self.wake_overlay_at_sample(start_samples, stop_at_sample);
        self.notify_transport(cx);
        if !self.overlay_active() {
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
            self.notify_mixer(cx);
        }
    }

    /// Start (or restart if already playing) playback from the Arrangement Insert Marker.
    pub fn play_from_insert_marker(&mut self, cx: &mut Context<Self>) {
        let start_beat = self.effective_insert_marker_beat();
        let samples = beats_to_samples(
            start_beat,
            self.transport.sample_rate.max(1) as f64,
            self.project.bpm,
        );
        self.play_from_samples(samples, None, cx);
    }

    /// Stop active playback, keeping the Playhead right where it stopped and remembering
    /// that position for `Shift+Space` Continue Play. Pressing `Space` / Play again will
    /// jump back to the Insert Marker (matching Ableton Live 6.3).
    pub fn stop_playback(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        let mut stop_sample = self.playhead_samples.round().max(0.0) as u64;
        self.transport.is_playing = false;
        self.transport.is_recording = false;
        self.play_selection_stop_sample = None;
        if let Some(ref mut eng) = self.engine {
            let snap = eng.transport();
            stop_sample = snap.sample_position;
            eng.send(EngineCommand::Stop);
            eng.send(EngineCommand::SeekSamples(stop_sample));
            self.transport = snap;
            self.transport.is_playing = false;
            self.transport.counting_in = false;
            self.transport.is_recording = false;
            eng.drain_retired();
        }
        self.last_stop_sample = Some(stop_sample);
        self.transport.sample_position = stop_sample;
        self.playhead_clock.snap_to(stop_sample, now);
        self.playhead_samples = stop_sample as f64;
        self.meters = MeterSnapshot::default();
        self.wake_overlay_for_stop(stop_sample);
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
    }

    pub(super) fn handle_engine_auto_stop(&mut self, stop_sample: u64, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        self.transport.is_playing = false;
        self.transport.is_recording = false;
        self.play_selection_stop_sample = None;
        self.last_stop_sample = Some(stop_sample);
        self.transport.sample_position = stop_sample;
        if let Some(ref mut eng) = self.engine {
            eng.drain_retired();
        }
        self.playhead_clock.snap_to(stop_sample, now);
        self.playhead_samples = stop_sample as f64;
        self.meters = MeterSnapshot::default();
        self.wake_overlay_for_stop(stop_sample);
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
    }

    /// Separate Transport Stop button behavior: stops playback if playing; if already stopped,
    /// rewinds the Insert Marker and Playhead to `1.1.1` (matching Ableton Live 6.3).
    pub fn stop_transport(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_playing {
            self.stop_playback(cx);
        } else {
            self.stop_and_rewind(cx);
        }
    }

    /// `Space`: Start playback from the Insert Marker, or stop if currently playing.
    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_playing {
            self.stop_playback(cx);
        } else {
            self.play_from_insert_marker(cx);
        }
    }

    /// `Shift+Space`: Continue playback from where it last stopped (or stop if currently playing).
    pub fn continue_play(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_playing {
            self.stop_playback(cx);
        } else {
            let start_samples = self.last_stop_sample.unwrap_or_else(|| {
                beats_to_samples(
                    self.effective_insert_marker_beat(),
                    self.transport.sample_rate.max(1) as f64,
                    self.project.bpm,
                )
            });
            self.play_from_samples(start_samples, None, cx);
        }
    }

    /// `Option+Space` (macOS) / `Ctrl+Space` (Windows/Linux): Play the active time selection
    /// (or selected clips span) and automatically stop at its end.
    pub fn play_selection(&mut self, cx: &mut Context<Self>) {
        let range = self
            .selection.time
            .filter(|s| s.is_range())
            .map(|s| (s.start(), s.end()))
            .or_else(|| {
                let mut min_start = f64::INFINITY;
                let mut max_end = 0.0f64;
                for &(tid, cid) in &self.selection.clips {
                    if let Some(clip) = self.project.clip(tid, cid) {
                        min_start = min_start.min(clip.start_beat);
                        max_end = max_end.max(clip.start_beat + clip.length_beats);
                    }
                }
                (min_start.is_finite() && max_end > min_start + 1e-6).then_some((min_start, max_end))
            });

        if let Some((start_beat, end_beat)) = range {
            let sr = self.transport.sample_rate.max(1) as f64;
            let bpm = self.project.bpm;
            self.insert_marker_beat = start_beat.max(0.0);
            let start_samples = beats_to_samples(start_beat.max(0.0), sr, bpm);
            let stop_samples = beats_to_samples(end_beat.max(0.0), sr, bpm).max(start_samples + 1);
            self.play_from_samples(start_samples, Some(stop_samples), cx);
        } else {
            self.play_from_insert_marker(cx);
        }
    }

    pub fn sync_loop_to_engine(&mut self) {
        if let Some(ref mut eng) = self.engine {
            eng.set_loop(
                self.project.loop_enabled,
                self.project.loop_start_beat,
                self.project.loop_end_beat(),
            );
        }
    }

    pub fn toggle_loop(&mut self, cx: &mut Context<Self>) {
        let before = self.project.clone();
        let mut region_changed = false;
        if !self.project.loop_enabled {
            if let Some(sel) = self.selection.time {
                let s0 = sel.anchor_beat.min(sel.head_beat);
                let s1 = sel.anchor_beat.max(sel.head_beat);
                if s1 > s0 + 1e-6 {
                    region_changed = self.project.set_loop_bounds(s0, s1);
                }
            }
            self.project.loop_enabled = true;
        } else {
            self.project.loop_enabled = false;
        }
        if region_changed {
            self.record_undo(Edit::new("Set Loop Region", before, FocusTarget::Global));
        }
        self.sync_loop_to_engine();
        self.notify_transport(cx);
        self.notify_arrangement(cx);
    }

    /// Begin dragging the Arrangement loop region (`mode`: 0 = start edge, 1 = end edge, 2 = slide).
    pub fn start_drag_loop_region(
        &mut self,
        handle: RegionHandle,
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::Arrangement;
        self.selection.loop_region = true;
        self.begin_drag_undo("Edit Loop Region", FocusTarget::Global);
        let (start, end) = (self.project.loop_start_beat, self.project.loop_end_beat());
        self.drag.state = Some(DragState::LoopRegion(RegionDrag::new(handle, start, end, start_x)));
        self.notify_arrangement(cx);
    }

    /// Nudge the Arrangement loop region left (`direction < 0`) or right (`direction > 0`)
    /// by one Arrangement grid step while preserving its length.
    pub fn nudge_loop_region(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let grid = self.arrangement_grid_step();
        let target_start = nudge_beat_snapped(self.project.loop_start_beat, grid, direction);
        let len = self.project.loop_length_beats.max(MIN_LENGTH_BEATS);
        let before = self.project.clone();
        if self.project.set_loop_region(target_start, len) {
            self.record_undo(Edit::new("Move Loop Region", before, FocusTarget::Global));
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    /// Shift the Arrangement loop region left (`direction < 0`) or right (`direction > 0`)
    /// in steps equal to the loop region's own length.
    pub fn shift_loop_region_by_length(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let len = self.project.loop_length_beats.max(MIN_LENGTH_BEATS);
        let target_start = (self.project.loop_start_beat + (direction as f64) * len).max(0.0);
        let before = self.project.clone();
        if self.project.set_loop_region(target_start, len) {
            self.record_undo(Edit::new("Move Loop Region", before, FocusTarget::Global));
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    /// Shorten (`direction < 0`) or lengthen (`direction > 0`) the Arrangement loop region
    /// by one Arrangement grid step.
    pub fn resize_loop_region_by_grid(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let grid = self.arrangement_grid_step();
        let cur_end = self.project.loop_end_beat();
        let target_end = nudge_beat_snapped(cur_end, grid, direction);
        let min_len = grid.max(MIN_LENGTH_BEATS);
        let next_len = (target_end - self.project.loop_start_beat).max(min_len);
        let before = self.project.clone();
        if self.project.set_loop_region(self.project.loop_start_beat, next_len) {
            self.record_undo(Edit::new("Resize Loop Region", before, FocusTarget::Global));
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    /// Double (`double == true`) or halve (`double == false`) the Arrangement loop region length.
    pub fn scale_loop_region_length(&mut self, double: bool, cx: &mut Context<Self>) {
        let cur_len = self.project.loop_length_beats.max(MIN_LENGTH_BEATS);
        let next_len = if double {
            (cur_len * 2.0).min(16_384.0)
        } else {
            (cur_len * 0.5).max(MIN_LENGTH_BEATS)
        };
        let before = self.project.clone();
        if self.project.set_loop_region(self.project.loop_start_beat, next_len) {
            self.record_undo(Edit::new("Resize Loop Region", before, FocusTarget::Global));
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    pub fn stop_and_rewind(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        self.transport.is_playing = false;
        self.transport.is_recording = false;
        self.transport.sample_position = 0;
        self.insert_marker_beat = 0.0;
        self.last_stop_sample = None;
        self.play_selection_stop_sample = None;
        self.selection.time = None;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::Stop);
            eng.send(EngineCommand::SeekSamples(0));
            eng.drain_retired();
        }
        self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
        self.meters = MeterSnapshot::default();
        self.wake_overlay();
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
    }

    pub fn seek_to_beat(&mut self, beat: f64, cx: &mut Context<Self>) {
        let clamped = beat.max(0.0);
        self.insert_marker_beat = clamped;
        self.last_stop_sample = None;
        let samples = beats_to_samples(
            clamped,
            self.transport.sample_rate.max(1) as f64,
            self.project.bpm,
        );
        self.seek_to_samples_internal(samples, true, cx);
    }

    pub fn seek_to_seconds(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let sr = self.transport.sample_rate.max(1) as f64;
        let samples = (seconds.max(0.0) * sr).round() as u64;
        self.insert_marker_beat = samples_to_beats(samples, sr, self.project.bpm);
        self.last_stop_sample = None;
        self.seek_to_samples_internal(samples, true, cx);
    }

    pub(super) fn seek_to_samples_internal(
        &mut self,
        samples: u64,
        clear_stop_target: bool,
        cx: &mut Context<Self>,
    ) {
        let was_recording = self.recording.is_some();
        if was_recording {
            self.stop_recording(cx);
        }
        if clear_stop_target {
            self.play_selection_stop_sample = None;
        }
        self.transport.sample_position = samples;
        self.playhead_clock.snap_to(samples, Instant::now());
        self.playhead_samples = samples as f64;
        if let Some(ref mut eng) = self.engine {
            if clear_stop_target {
                eng.send(EngineCommand::SetStopAtSample(None));
            }
            eng.send(EngineCommand::SeekSamples(samples));
            self.transport.counting_in = eng.transport().counting_in;
        }
        if was_recording && self.transport.is_playing {
            self.toggle_record(cx);
            return;
        }
        if self.transport.is_playing {
            self.wake_overlay_at_sample(samples, self.play_selection_stop_sample);
        } else {
            self.wake_overlay();
        }
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Begin inline editing of a transport bar readout (BPM, MM:SS.mmm, or Bar.Beat.16th).
    pub fn begin_edit_transport(
        &mut self,
        field: TransportEditField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = &self.editing_transport {
            if existing.field == field {
                existing.input.update(cx, |state, cx| {
                    state.focus(window, cx);
                });
                return;
            }
        }
        if self.editing_transport.is_some() {
            self.commit_edit_transport(window, cx);
        }
        if self.renaming_track.is_some() {
            self.commit_rename_track(window, cx);
        }
        self.menus.routing = None;

        let sr = self.transport.sample_rate.max(1) as f64;
        let initial_value = match field {
            TransportEditField::Bpm => format!("{:.1}", self.project.bpm),
            TransportEditField::TimePosition => format_mm_ss_mmm(self.playhead_samples / sr),
            TransportEditField::BarsPosition => {
                format_bars_beats(self.current_playhead_beat(), self.project.beats_per_bar)
            }
        };

        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_value(initial_value, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
        });

        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.commit_edit_transport(window, cx);
                }
                InputEvent::Change | InputEvent::Focus => {}
            },
        );

        self.editing_transport = Some(TransportEditState {
            field,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn commit_edit_transport_without_window(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.editing_transport.take() else {
            return;
        };
        let raw = state.input.read(cx).value().to_string();
        let trimmed = raw.trim();
        match state.field {
            TransportEditField::Bpm => {
                let numeric = trimmed
                    .strip_suffix("BPM")
                    .or_else(|| trimmed.strip_suffix("bpm"))
                    .unwrap_or(trimmed)
                    .trim();
                if let Ok(val) = numeric.parse::<f64>() {
                    if val.is_finite() {
                        self.set_bpm(val, cx);
                    }
                }
            }
            TransportEditField::TimePosition => {
                if let Some(secs) = parse_mm_ss_mmm(trimmed) {
                    self.resume_follow();
                    self.seek_to_seconds(secs, cx);
                }
            }
            TransportEditField::BarsPosition => {
                if let Some(beats) = parse_bars_beats(trimmed, self.project.beats_per_bar) {
                    self.resume_follow();
                    self.seek_to_beat(beats, cx);
                }
            }
        }
    }

    /// Commit the active inline transport edit (if any) and restore focus to the DAW workspace.
    pub fn commit_edit_transport(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_transport.is_none() {
            return;
        }
        self.commit_edit_transport_without_window(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Cancel the active inline transport edit without changing BPM or playhead position.
    pub fn cancel_edit_transport(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_transport.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// A press on the ruler of `panel`, whose beats count from `start_beat`: moves the playhead, or
    /// the view with the pan modifier, up and down too if `pans_vertically`.
    pub fn press_time_ruler(
        &mut self,
        panel: ActivePanel,
        start_beat: f64,
        pans_vertically: bool,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.active_panel = panel;
        if is_pan_mod(&ev.modifiers) {
            self.start_pan(panel, ev.position, pans_vertically, cx);
        } else {
            self.clear_time_selection(cx);
            self.start_scrub(panel, start_beat, ev.position.x, &ev.modifiers, cx);
        }
    }

    /// Begin a press-and-drag playhead scrub gesture on the Arrangement or Clip Detail Time Ruler
    /// (snaps to the active Grid, with `Cmd`/`Ctrl` inverting snap on the fly).
    pub fn start_scrub(
        &mut self,
        panel: ActivePanel,
        clip_start_beat: f64,
        window_x: Pixels,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = panel;
        self.update_snap_bypass(modifiers);
        self.resume_follow();
        self.drag.state = Some(DragState::ScrubPlayhead {
            panel,
            clip_start_beat,
            last_window_x: window_x,
            snap: true,
            launch_playback: false,
        });
        self.scrub_to_window_x(panel, clip_start_beat, window_x, true, false, cx);
    }

    /// Click or press-and-drag in the Arrangement Scrub Area: silences playback while the
    /// mouse button is held so dragging never glitches audio, snaps to the Arrangement Grid
    /// (unless the snap-bypass modifier is held) without overwriting the Insert Marker, and
    /// launches playback cleanly on mouse release.
    pub fn start_scrub_area(
        &mut self,
        window_x: Pixels,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::Arrangement;
        self.update_snap_bypass(modifiers);
        if self.transport.is_playing {
            self.stop_playback(cx);
        }
        self.drag.state = Some(DragState::ScrubPlayhead {
            panel: ActivePanel::Arrangement,
            clip_start_beat: 0.0,
            last_window_x: window_x,
            snap: true,
            launch_playback: true,
        });
        self.scrub_to_window_x(ActivePanel::Arrangement, 0.0, window_x, true, true, cx);
    }

    /// Click or press-and-drag in the Clip Detail Scrub Area: silences playback while held,
    /// snaps to the Clip Detail grid, updates the Insert Marker to match the playhead, and
    /// launches playback cleanly on mouse release.
    pub fn start_clip_detail_scrub_area(
        &mut self,
        clip_start_beat: f64,
        window_x: Pixels,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::ClipDetail;
        self.update_snap_bypass(modifiers);
        self.selection.time = None;
        if self.transport.is_playing {
            self.stop_playback(cx);
        }
        self.drag.state = Some(DragState::ScrubPlayhead {
            panel: ActivePanel::ClipDetail,
            clip_start_beat,
            last_window_x: window_x,
            snap: true,
            launch_playback: true,
        });
        self.scrub_to_window_x(
            ActivePanel::ClipDetail,
            clip_start_beat,
            window_x,
            true,
            true,
            cx,
        );
    }

    pub(super) fn scrub_to_window_x(
        &mut self,
        panel: ActivePanel,
        clip_start_beat: f64,
        window_x: Pixels,
        snap: bool,
        launch_playback: bool,
        cx: &mut Context<Self>,
    ) {
        let raw_beat = match panel {
            ActivePanel::Arrangement => {
                let lx = self.arrangement.view.local_x(window_x);
                if lx < 0.0 && self.arrangement.view.scroll_x > 0.0 {
                    let step = (-lx).clamp(6.0, 96.0);
                    self.arrangement.view.scroll_x =
                        (self.arrangement.view.scroll_x - step).max(0.0);
                } else {
                    let vw = self.arrangement.view.width();
                    if lx > vw {
                        let step = (lx - vw).clamp(6.0, 96.0);
                        self.arrangement.view.scroll_x += step;
                    }
                }
                self.arrangement.view.beat_at_local_x(lx)
            }
            ActivePanel::ClipDetail => {
                let lx = self.detail.view.local_x(window_x);
                if lx < 0.0 && self.detail.view.scroll_x > 0.0 {
                    let step = (-lx).clamp(6.0, 96.0);
                    self.detail.view.scroll_x = (self.detail.view.scroll_x - step).max(0.0);
                } else {
                    let vw = self.detail.view.width();
                    if lx > vw {
                        let step = (lx - vw).clamp(6.0, 96.0);
                        self.detail.view.scroll_x += step;
                    }
                }
                clip_start_beat + self.detail.view.beat_at_local_x(lx)
            }
        };
        let beat = if snap {
            let grid = match panel {
                ActivePanel::Arrangement => self.arrangement_snap_beats(),
                ActivePanel::ClipDetail => self.detail_snap_beats(),
            };
            Self::snap_beat(raw_beat, grid)
        } else {
            raw_beat.max(0.0)
        };
        if launch_playback {
            if panel == ActivePanel::ClipDetail {
                self.selection.time = None;
                self.insert_marker_beat = beat.max(0.0);
            }
            // Scrub Area: move playhead silently while dragging; playback launches cleanly on
            // mouse release (`handle_mouse_up`).
            let samples = beats_to_samples(
                beat.max(0.0),
                self.transport.sample_rate.max(1) as f64,
                self.project.bpm,
            );
            self.seek_to_samples_internal(samples, true, cx);
            if panel == ActivePanel::ClipDetail {
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
        } else {
            if panel == ActivePanel::ClipDetail {
                self.selection.time = None;
            }
            self.seek_to_beat(beat, cx);
        }
    }

    /// Keep auto-scrolling the viewport while the user holds the playhead scrub cursor
    /// outside the left or right edge of the timeline/window so scrubbing always reaches beat 0.
    pub(super) fn schedule_scrub_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.scrub_scroll_scheduled {
            return;
        }
        let Some(DragState::ScrubPlayhead {
            panel,
            last_window_x,
            ..
        }) = self.drag.state
        else {
            return;
        };
        let (lx, scroll_x, vw) = match panel {
            ActivePanel::Arrangement => (
                self.arrangement.view.local_x(last_window_x),
                self.arrangement.view.scroll_x,
                self.arrangement.view.width(),
            ),
            ActivePanel::ClipDetail => (
                self.detail.view.local_x(last_window_x),
                self.detail.view.scroll_x,
                self.detail.view.width(),
            ),
        };
        let needs_scroll = (lx < 0.0 && scroll_x > 0.0) || lx > vw;
        if !needs_scroll {
            return;
        }
        self.drag.scrub_scroll_scheduled = true;
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |_window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.drag.scrub_scroll_scheduled = false;
                if let Some(DragState::ScrubPlayhead {
                    panel: p,
                    clip_start_beat: csb,
                    last_window_x: lwx,
                    snap,
                    launch_playback,
                }) = this.drag.state
                {
                    this.scrub_to_window_x(p, csb, lwx, snap, launch_playback, cx);
                }
            });
        });
    }

    pub fn set_bpm(&mut self, bpm: f64, cx: &mut Context<Self>) {
        let clamped = bpm.clamp(Project::MIN_BPM, Project::MAX_BPM);
        if (self.project.bpm - clamped).abs() < 1e-6 {
            return;
        }
        let record = self.drag.undo.is_none();
        let before = if record {
            Some(self.project.clone())
        } else {
            None
        };
        self.project.bpm = clamped;
        self.transport.bpm = clamped;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetBpm(clamped));
        }
        let debounce = if self.drag.undo.is_some() {
            Duration::from_millis(150)
        } else {
            Duration::ZERO
        };
        self.schedule_all_audio_clip_renders_with_debounce(true, debounce);
        if let Some(before) = before {
            self.record_undo(Edit::new("Change BPM", before, FocusTarget::Global));
        }
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Schedule the next vsync-locked playback frame, capped to ~60 FPS on
    /// 120 Hz ProMotion displays (every vsync on 60 Hz displays).
    pub(super) fn schedule_next_playback_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay_active() || self.next_frame_scheduled || !self.transport.is_playing {
            return;
        }
        self.next_frame_scheduled = true;
        self.profile_mark_frame_demand();
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.next_frame_scheduled = false;
                if !this.transport.is_playing || this.overlay_active() {
                    return;
                }
                if this.last_playback_frame.elapsed() >= Duration::from_millis(14) {
                    this.last_playback_frame = Instant::now();
                    this.notify_transport(cx);
                    this.notify_arrangement(cx);
                    this.notify_clip_detail(cx);
                    this.notify_mixer(cx);
                } else {
                    this.schedule_next_playback_frame(window, cx);
                }
            });
        });
    }
}
