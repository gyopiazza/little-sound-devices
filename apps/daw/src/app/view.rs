//! What part of the timelines and the mixer is visible: scrolling, zoom and grid.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{
    AutomationTarget, ClipId, ClipKind, DawHost, MIN_LENGTH_BEATS, NoteKey, TrackId, samples_to_beats,
};
use daw_ui::{GridSettings, ScrollResult, TimelineViewport, is_primary_mod, theme};
use gpui_kit::*;

use crate::ui::arrangement::{
    ArrHoverZone, arrangement_natural_content_height, arrangement_track_y_range,
};
use crate::ui::clip_detail::{MAX_PITCH, MIN_PITCH, PianoNoteHoverZone};
use super::{DawApp, DragState, EnvelopeTarget, LaneHover, MidiLaneKind};

pub const AUDIO_DETAIL_MAX_PX_PER_BEAT: f32 = 120_000.0;

pub const MIDI_DETAIL_MAX_PX_PER_BEAT: f32 = 480.0;

/// Height of all the keys of the piano roll.
pub(super) fn piano_content_h() -> f32 {
    f32::from(MAX_PITCH - MIN_PITCH + 1) * theme().piano_roll.row_h
}

/// Which timeline view receives `+` / `-` keyboard zoom commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePanel {
    Arrangement,
    ClipDetail,
}

/// Where the pointer is; drives cursors and highlights.
#[derive(Default)]
pub struct Hover {
    pub clip: Option<(TrackId, ClipId, ArrHoverZone)>,
    pub note: Option<(NoteKey, PianoNoteHoverZone)>,
    pub lane_note: Option<(TrackId, ClipId, MidiLaneKind, usize)>,
    pub envelope: Option<EnvelopeTarget>,
    pub automation: Option<(TrackId, AutomationTarget, LaneHover)>,
    pub warp_marker: Option<(TrackId, ClipId, usize)>,
    pub clip_bar: Option<(TrackId, ClipId)>,
}

/// The visible part of a panel along the time axis.
pub struct TimelinePanel {
    pub view: TimelineViewport,
    pub grid: GridSettings,
    /// Where the content was painted last, without rulers and headers.
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    /// May be past the end after the content got shorter, see [`DawApp::arrangement_scroll_y`].
    pub scroll_y: f32,
}

impl TimelinePanel {
    pub(super) fn new(view: TimelineViewport) -> Self {
        Self {
            view,
            grid: GridSettings::default(),
            bounds: Rc::default(),
            scroll_y: 0.0,
        }
    }

    pub(super) fn scroll_to_start(&mut self) {
        self.view.scroll_x = 0.0;
        self.scroll_y = 0.0;
    }
}

pub struct MixerPanel {
    pub show_io: bool,
    pub show_devices: bool,
    /// May be past the end after the content got shorter, see [`DawApp::mixer_scroll_x`].
    pub(super) scroll_x: f32,
    pub viewport_w: Rc<Cell<f32>>,
}

impl Default for MixerPanel {
    fn default() -> Self {
        Self {
            show_io: true,
            show_devices: true,
            scroll_x: 0.0,
            viewport_w: Rc::default(),
        }
    }
}

impl<H: DawHost> DawApp<H> {
    pub fn max_arrangement_scroll_y(&self) -> f32 {
        let view_h = f32::from(self.arrangement.bounds.get().size.height);
        (arrangement_natural_content_height(&self.project) - view_h).max(0.0)
    }

    /// How far the tracks of the Arrangement are scrolled.
    pub fn arrangement_scroll_y(&self) -> f32 {
        self.arrangement.scroll_y.min(self.max_arrangement_scroll_y())
    }

    pub fn set_arrangement_scroll_y(&mut self, y: f32) -> bool {
        let clamped = y.clamp(0.0, self.max_arrangement_scroll_y());
        if (clamped - self.arrangement.scroll_y).abs() > 0.25 {
            self.arrangement.scroll_y = clamped;
            true
        } else {
            false
        }
    }

    /// Maximum number of devices across all tracks, returns, and master.
    pub fn max_track_devices(&self) -> usize {
        self.project
            .tracks
            .iter()
            .chain(self.project.returns.iter())
            .chain(std::iter::once(&self.project.master))
            .map(|t| t.devices.len())
            .max()
            .unwrap_or(0)
    }

    #[inline]
    pub fn mixer_devices_visible(&self) -> bool {
        self.mixer.show_devices && self.max_track_devices() > 0
    }

    #[inline]
    pub fn mixer_strip_w(&self, is_master: bool) -> f32 {
        let sizes = &theme().mixer;
        match (self.mixer.show_io || self.mixer_devices_visible(), is_master) {
            (true, true) => sizes.strip_io_w,
            (true, false) => sizes.strip_io_w,
            (false, true) => sizes.strip_w,
            (false, false) => sizes.strip_w,
        }
    }

    #[inline]
    pub fn mixer_strip_step_w(&self) -> f32 {
        self.mixer_strip_w(false) + theme().stroke.thin
    }

    pub fn max_mixer_scroll_x(&self) -> f32 {
        let total_w = (self.project.tracks.len() as f32) * self.mixer_strip_step_w();
        (total_w - self.mixer.viewport_w.get()).max(0.0)
    }

    /// How far the tracks of the Mixer are scrolled.
    pub fn mixer_scroll_x(&self) -> f32 {
        self.mixer.scroll_x.min(self.max_mixer_scroll_x())
    }

    pub fn set_mixer_scroll_x(&mut self, x: f32) -> bool {
        let clamped = x.clamp(0.0, self.max_mixer_scroll_x());
        if (clamped - self.mixer.scroll_x).abs() > 0.25 {
            self.mixer.scroll_x = clamped;
            true
        } else {
            false
        }
    }

    pub fn handle_mixer_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = ev.delta.pixel_delta(px(20.0));
        let raw_x = f32::from(delta.x);
        let raw_y = f32::from(delta.y);
        let dx = if ev.modifiers.shift {
            -raw_y - raw_x
        } else if raw_x.abs() >= raw_y.abs() && raw_x.abs() > 0.1 {
            -raw_x
        } else if raw_x.abs() < 0.1 && raw_y.abs() > 0.1 {
            -raw_y
        } else {
            0.0
        };
        if dx.abs() > 0.01 && self.set_mixer_scroll_x(self.mixer_scroll_x() + dx) {
            cx.stop_propagation();
            self.notify_mixer(cx);
        }
    }

    pub(super) fn piano_roll_view_h(&self) -> f32 {
        f32::from(self.detail_vscroll_bounds.get().size.height).max(theme().piano_roll.row_h * 6.0)
    }

    pub fn max_piano_roll_scroll_y(&self) -> f32 {
        (piano_content_h() - self.piano_roll_view_h()).max(0.0)
    }

    pub fn set_piano_roll_scroll_y(&mut self, y: f32) -> bool {
        let clamped = y.clamp(0.0, self.max_piano_roll_scroll_y());
        if (clamped - self.detail.scroll_y).abs() > 0.25 {
            self.detail.scroll_y = clamped;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn detail_content_y(&self, window_y: Pixels) -> f32 {
        let b = self.detail.bounds.get();
        (f32::from(window_y - b.origin.y) + self.detail.scroll_y).max(0.0)
    }

    pub(super) fn ensure_arrangement_track_visible(
        &mut self,
        track_id: TrackId,
        include_lanes: bool,
    ) {
        let raw_view_h = f32::from(self.arrangement.bounds.get().size.height);
        let Some((row_top, main_h, total_h)) =
            arrangement_track_y_range(&self.project, track_id, raw_view_h)
        else {
            return;
        };
        let view_h = raw_view_h.max(theme().arrangement.track_h * 2.0);
        let block_h = if include_lanes { total_h } else { main_h };
        let row_bottom = row_top + block_h;
        let current_top = self.arrangement_scroll_y();
        let current_bottom = current_top + view_h;

        if include_lanes {
            if row_top < current_top {
                let _ = self.set_arrangement_scroll_y(row_top);
            } else if row_bottom > current_bottom {
                let target_top = (row_bottom - view_h).min(row_top).max(0.0);
                let _ = self.set_arrangement_scroll_y(target_top);
            }
        } else if row_top < current_top || row_bottom > current_bottom {
            let target_top = (row_top - (view_h - main_h) * 0.5).max(0.0);
            let _ = self.set_arrangement_scroll_y(target_top);
        }
    }

    pub(super) fn scroll_arrangement_to_track(&mut self, track_id: TrackId) {
        self.ensure_arrangement_track_visible(track_id, false);
    }

    pub(super) fn scroll_arrangement_to_beat(&mut self, start_beat: f64, length_beats: f64) {
        let ppb = self.arrangement.view.px_per_beat.max(1.0);
        let view_w = self.arrangement.view.width();
        let clip_left = (start_beat as f32) * ppb;
        let clip_right = ((start_beat + length_beats.max(1.0)) as f32) * ppb;
        let vis_left = self.arrangement.view.scroll_x;
        let vis_right = vis_left + view_w;

        if clip_right < vis_left + 24.0 || clip_left > vis_right - 24.0 {
            let center = (clip_left + clip_right) * 0.5;
            self.arrangement.view.scroll_x = (center - view_w * 0.5).max(0.0);
        }
    }

    /// `beat` is one of the Clip Detail.
    pub(super) fn scroll_detail_to_note_if_needed(&mut self, pitch: u8, beat: f64, force_center: bool) {
        let row = (MAX_PITCH.saturating_sub(pitch.clamp(MIN_PITCH, MAX_PITCH))) as f32;
        let row_top = row * theme().piano_roll.row_h;
        let row_bottom = row_top + theme().piano_roll.row_h;
        let view_h = self.piano_roll_view_h();
        let current_top = self.detail.scroll_y;
        let current_bottom = current_top + view_h;

        if force_center
            || row_top < current_top + theme().piano_roll.row_h
            || row_bottom > current_bottom - theme().piano_roll.row_h
        {
            let target_y = (row_top - (view_h - theme().piano_roll.row_h) * 0.5).max(0.0);
            let _ = self.set_piano_roll_scroll_y(target_y);
        }

        let ppb = self.detail.view.px_per_beat.max(1.0);
        let view_w = self.detail.view.width();
        let note_x = (beat as f32) * ppb;
        let vis_left = self.detail.view.scroll_x;
        let vis_right = vis_left + view_w;
        if force_center || note_x < vis_left + 16.0 || note_x > vis_right - 24.0 {
            self.detail.view.scroll_x = (note_x - view_w * 0.35).max(0.0);
        }
    }

    pub(super) fn scroll_mixer_to_track(&mut self, track_id: TrackId) {
        let Some(idx) = self.project.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        let strip_w = self.mixer_strip_step_w();
        let left = idx as f32 * strip_w - self.mixer_scroll_x();
        if left < 0.0 || left + strip_w > self.mixer.viewport_w.get() {
            let _ = self.set_mixer_scroll_x((idx as f32 - 1.0) * strip_w);
        }
    }

    /// Keep `detail_view.max_px_per_beat` matched to the currently selected clip kind:
    /// Audio clips support deep sample-level zoom; MIDI piano roll stays bounded for grid clarity.
    pub fn sync_detail_zoom_limits(&mut self) {
        let is_audio = self
            .project
            .selected_clip
            .and_then(|(tid, cid)| self.project.clip(tid, cid))
            .is_some_and(|c| matches!(c.kind, ClipKind::Audio(_)));
        let max_ppb = if is_audio {
            AUDIO_DETAIL_MAX_PX_PER_BEAT
        } else {
            MIDI_DETAIL_MAX_PX_PER_BEAT
        };
        self.detail.view.max_px_per_beat = max_ppb;
        if self.detail.view.px_per_beat > max_ppb {
            self.detail.view.px_per_beat = max_ppb;
        }
    }

    /// Scroll the Clip Detail viewport to frame a newly selected clip (for audio clips,
    /// ensure the active cropped region is in view rather than resetting to beat 0).
    pub(super) fn focus_detail_on_selected_clip(&mut self, track_id: TrackId, clip_id: ClipId) {
        self.sync_detail_zoom_limits();
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            self.detail.view.scroll_x = 0.0;
            return;
        };
        match &clip.kind {
            ClipKind::Audio(audio) => {
                let bpm = self.project.bpm.max(1.0);
                let region_start = audio.region_start_beat(bpm);
                let buf_dur_beats = audio
                    .timeline_end_beat(bpm)
                    .max(region_start + clip.loop_length_beats);
                let ppb = self.detail.view.px_per_beat.max(1.0);
                let total_w = (buf_dur_beats as f32) * ppb;
                let view_w = self.detail.view.width();
                if total_w <= view_w {
                    self.detail.view.scroll_x = 0.0;
                } else {
                    let target = ((region_start as f32) * ppb - 32.0).max(0.0);
                    self.detail.view.scroll_x = target.min((total_w - view_w).max(0.0));
                }
            }
            ClipKind::Midi(midi) => {
                let region_start =
                    self.detail_offset(track_id, clip_id) + midi.offset_beats.max(0.0);
                let ppb = self.detail.view.px_per_beat.max(1.0);
                self.detail.view.scroll_x = if region_start > 0.0 {
                    ((region_start as f32) * ppb - 32.0).max(0.0)
                } else {
                    0.0
                };
                self.center_piano_roll_on_clip(track_id, clip_id);
            }
        }
    }

    pub fn zoom_panel_selection(
        &mut self,
        panel: ActivePanel,
        factor: f32,
        cx: &mut Context<Self>,
    ) {
        if panel == ActivePanel::ClipDetail {
            self.sync_detail_zoom_limits();
        }
        let anchor_beat = self.selection_anchor_beat(panel);
        let changed = self
            .viewport_mut(panel)
            .zoom_around_beat(factor, anchor_beat);
        if changed {
            match panel {
                ActivePanel::Arrangement => self.notify_arrangement(cx),
                ActivePanel::ClipDetail => self.notify_clip_detail(cx),
            }
        }
    }

    pub(super) fn selection_anchor_beat(&self, panel: ActivePanel) -> f32 {
        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);
        let playhead_beat = samples_to_beats(self.transport.sample_position, sr, bpm);

        match panel {
            ActivePanel::Arrangement => self
                .project
                .selected_clip
                .and_then(|(tid, cid)| self.project.clip(tid, cid))
                .map(|c| (c.start_beat + c.length_beats * 0.5) as f32)
                .unwrap_or(playhead_beat as f32),
            ActivePanel::ClipDetail => self
                .selection.notes
                .first()
                .and_then(|&key| {
                    let note = self.project.midi_note(key)?;
                    let offset = self.detail_offset(key.track_id, key.clip_id);
                    Some(offset + note.start_beat + note.duration_beats * 0.5)
                })
                .or_else(|| self.detail_timeline()?.playing_at(playhead_beat))
                .map(|beat| beat as f32)
                .unwrap_or_else(|| self.detail.view.center_beat()),
        }
    }

    #[inline]
    pub(super) fn viewport_mut(&mut self, panel: ActivePanel) -> &mut TimelineViewport {
        match panel {
            ActivePanel::Arrangement => &mut self.arrangement.view,
            ActivePanel::ClipDetail => &mut self.detail.view,
        }
    }

    pub fn handle_viewport_scroll(
        &mut self,
        panel: ActivePanel,
        ev: &ScrollEvent,
        cx: &mut Context<Self>,
    ) {
        if panel == ActivePanel::ClipDetail {
            self.sync_detail_zoom_limits();
        }
        match self.viewport_mut(panel).handle_scroll(ev) {
            ScrollResult::Zoomed => {
                cx.stop_propagation();
                // A drag stays about the panel it began in.
                if self.drag.state.is_none() {
                    self.activate_panel(panel, cx);
                }
                match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                }
            }
            ScrollResult::Scrolled => {
                cx.stop_propagation();
                self.pause_follow();
                match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                }
            }
            ScrollResult::Ignored => {
                let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                if dy.abs() > 0.01 {
                    let changed = match panel {
                        ActivePanel::Arrangement => {
                            self.set_arrangement_scroll_y(self.arrangement_scroll_y() - dy)
                        }
                        ActivePanel::ClipDetail => {
                            self.set_piano_roll_scroll_y(self.detail.scroll_y - dy)
                        }
                    };
                    if changed {
                        cx.stop_propagation();
                        match panel {
                            ActivePanel::Arrangement => self.notify_arrangement(cx),
                            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                        }
                    }
                }
            }
        }
    }

    /// Scroll through the lanes below the Piano Roll while there is no room for all of them.
    pub fn scroll_midi_lanes(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = ev.delta.pixel_delta(px(24.0));
        let scroll = &self.midi_lanes.scroll;
        let is_sideways = delta.x.abs() > delta.y.abs() || ev.modifiers.shift;
        if is_sideways || is_primary_mod(&ev.modifiers) || scroll.max_offset().y <= px(0.0) {
            return;
        }
        cx.stop_propagation();
        if self.set_midi_lanes_scroll(-f32::from(scroll.offset().y + delta.y)) {
            self.notify_clip_detail(cx);
        }
    }

    /// Returns whether that moved the lanes.
    pub(super) fn set_midi_lanes_scroll(&mut self, scroll_y: f32) -> bool {
        let scroll = &self.midi_lanes.scroll;
        let next = point(px(0.0), -px(scroll_y).clamp(px(0.0), scroll.max_offset().y));
        let has_moved = scroll.offset() != next;
        scroll.set_offset(next);
        has_moved
    }

    pub fn start_pan(
        &mut self,
        panel: ActivePanel,
        pos: Point<Pixels>,
        vertical: bool,
        cx: &mut Context<Self>,
    ) {
        self.activate_panel(panel, cx);
        let mut pan = match panel {
            ActivePanel::Arrangement => self.arrangement.view.begin_pan(pos, vertical),
            ActivePanel::ClipDetail => self.detail.view.begin_pan(pos, vertical),
        };
        if vertical {
            pan.orig_scroll_y = match panel {
                ActivePanel::Arrangement => self.arrangement_scroll_y(),
                ActivePanel::ClipDetail => self.detail.scroll_y,
            };
        }
        self.drag.state = Some(DragState::PanViewport { panel, pan });
        match panel {
            ActivePanel::Arrangement => self.notify_arrangement(cx),
            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
        }
    }

    /// Effective Arrangement grid division (beats) at the current zoom level.
    pub fn arrangement_grid_step(&self) -> f64 {
        self.arrangement.grid.step_beats(
            self.arrangement.view.px_per_beat,
            self.project.beats_per_bar,
        )
    }

    /// Arrangement snap step in beats (`0.0` when snapping is off or inverted by the modifier).
    pub fn arrangement_snap_beats(&self) -> f64 {
        self.arrangement.grid.snap_beats(
            self.arrangement.view.px_per_beat,
            self.project.beats_per_bar,
            self.snap_bypass,
        )
    }

    /// Effective Clip Detail grid division (beats) at the current zoom level.
    pub fn detail_grid_step(&self) -> f64 {
        self.detail.grid
            .step_beats(self.detail.view.px_per_beat, self.project.beats_per_bar)
    }

    /// Clip Detail snap step in beats (`0.0` when snapping is off or inverted by the modifier).
    pub fn detail_snap_beats(&self) -> f64 {
        self.detail.grid.snap_beats(
            self.detail.view.px_per_beat,
            self.project.beats_per_bar,
            self.snap_bypass,
        )
    }

    pub fn set_arrangement_grid(&mut self, grid: GridSettings, cx: &mut Context<Self>) {
        if self.arrangement.grid != grid {
            self.arrangement.grid = grid;
            self.notify_arrangement(cx);
        }
    }

    pub fn set_detail_grid(&mut self, grid: GridSettings, cx: &mut Context<Self>) {
        if self.detail.grid != grid {
            self.detail.grid = grid;
            self.notify_clip_detail(cx);
        }
    }

    /// Track the snap-inversion modifier (no re-render: it only affects the next edit).
    #[inline]
    pub fn update_snap_bypass(&mut self, modifiers: &Modifiers) {
        self.snap_bypass = is_primary_mod(modifiers);
    }

    pub(super) fn active_grid_mut(&mut self) -> &mut GridSettings {
        match self.active_panel {
            ActivePanel::Arrangement => &mut self.arrangement.grid,
            ActivePanel::ClipDetail => &mut self.detail.grid,
        }
    }

    /// Toggle Snap to Grid in the active panel.
    pub fn toggle_snap_to_grid(&mut self, cx: &mut Context<Self>) {
        let grid = self.active_grid_mut();
        grid.snap = !grid.snap;
        self.notify_active_panel(cx);
    }

    /// Narrow the active panel's grid.
    pub fn narrow_grid(&mut self, cx: &mut Context<Self>) {
        let grid = self.active_grid_mut();
        *grid = grid.narrower();
        self.notify_active_panel(cx);
    }

    /// Widen the active panel's grid.
    pub fn widen_grid(&mut self, cx: &mut Context<Self>) {
        let grid = self.active_grid_mut();
        *grid = grid.wider();
        self.notify_active_panel(cx);
    }

    /// Snap a beat value to the given grid step (`grid <= 0` disables snapping).
    #[inline]
    pub fn snap_beat(beat: f64, grid: f64) -> f64 {
        if grid <= 0.0 {
            return beat.max(0.0);
        }
        let g = grid.max(MIN_LENGTH_BEATS);
        ((beat / g).round() * g).max(0.0)
    }

    pub(super) fn center_piano_roll_on_clip(&mut self, track_id: TrackId, clip_id: ClipId) {
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let ClipKind::Midi(midi) = &clip.kind else {
            return;
        };
        let center_pitch = if midi.notes.is_empty() {
            64u8 // E4
        } else {
            let (lo, hi) = midi.notes.iter().fold((MAX_PITCH, MIN_PITCH), |(a, b), n| {
                (a.min(n.pitch), b.max(n.pitch))
            });
            ((lo as u16 + hi as u16) / 2) as u8
        };
        let row = (MAX_PITCH.saturating_sub(center_pitch)) as f32;
        let target_y = (row * theme().piano_roll.row_h - 65.0).max(0.0);
        let _ = self.set_piano_roll_scroll_y(target_y);
    }

    pub fn toggle_mixer_io(&mut self, cx: &mut Context<Self>) {
        self.mixer.show_io = !self.mixer.show_io;
        self.notify_mixer(cx);
    }

    pub fn toggle_mixer_devices(&mut self, cx: &mut Context<Self>) {
        self.mixer.show_devices = !self.mixer.show_devices;
        self.notify_mixer(cx);
    }
}
