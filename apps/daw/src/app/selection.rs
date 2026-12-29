//! What is selected in the timelines: clips, tracks and time.

use std::collections::BTreeSet;
use std::time::Instant;

use daw_core::{AutomationTarget, ClipId, DawHost, DeviceId, NoteKey, Project, Track, TrackId};
use gpui_kit::*;

use crate::ui::arrangement::{track_main_height, track_total_height};
use super::clipboard::NoteSelection;
use super::{ActivePanel, DawApp, DragState, TrackPanel};

/// Snapped vertical highlight line (`anchor_beat == head_beat`) or dragged time-range
/// selection (`start() < end()`) spanning one or more tracks in Arrangement beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeSelection {
    pub track_id: TrackId,
    /// Last track included in a multi-track selection (`== track_id` for single-track).
    pub end_track_id: TrackId,
    pub anchor_beat: f64,
    pub head_beat: f64,
    /// Automation lane the selection was started in (`None` = the track's clip row).
    pub lane: Option<AutomationTarget>,
    /// Lane the selection was dragged to; every lane of the track between `lane` and
    /// `head_lane` is selected.
    pub head_lane: Option<AutomationTarget>,
}

impl TimeSelection {
    #[inline]
    pub fn point(track_id: TrackId, beat: f64) -> Self {
        let b = beat.max(0.0);
        Self {
            track_id,
            end_track_id: track_id,
            anchor_beat: b,
            head_beat: b,
            lane: None,
            head_lane: None,
        }
    }

    #[inline]
    pub fn range(
        track_id: TrackId,
        end_track_id: TrackId,
        anchor_beat: f64,
        head_beat: f64,
    ) -> Self {
        Self {
            track_id,
            end_track_id,
            anchor_beat: anchor_beat.max(0.0),
            head_beat: head_beat.max(0.0),
            lane: None,
            head_lane: None,
        }
    }

    #[inline]
    pub fn start(&self) -> f64 {
        self.anchor_beat.min(self.head_beat)
    }

    #[inline]
    pub fn end(&self) -> f64 {
        self.anchor_beat.max(self.head_beat)
    }

    #[inline]
    pub fn is_range(&self) -> bool {
        self.end() - self.start() > 1e-4
    }
}

/// What the user has selected. The selected track and clips are part of the project.
#[derive(Default)]
pub struct Selection {
    /// Notes of the clips that the Piano Roll edits.
    pub notes: BTreeSet<NoteKey>,
    pub time: Option<TimeSelection>,
    /// Clips whose bars above the Piano Roll are selected. There are none beside selected notes or
    /// a range of time.
    pub clip_bars: BTreeSet<(TrackId, ClipId)>,
    /// The selected track itself, and not what is on it, was selected last: delete removes it.
    pub track_active: bool,
    /// The Devices Panel was clicked last: delete removes the selected device, or nothing without
    /// one, and never the clips or the track that are selected elsewhere.
    pub devices_active: bool,
    /// See [`DawApp::selected_device`].
    device: Option<DeviceId>,
    /// The loop brace, for editing it with the keyboard.
    pub loop_region: bool,
    pub warp_marker: Option<(TrackId, ClipId, usize)>,
    /// Latest piano roll timespan `(track_id, clip_id, start_beat, end_beat)` in arrangement beats,
    /// so that `Enter` can toggle between timespan with notes and notes only.
    pub last_midi_timespan: Option<(TrackId, ClipId, f64, f64)>,
}

/// See [`DawApp::time_selection_track_ids`].
fn selected_track_ids(project: &Project, sel: &TimeSelection) -> Vec<TrackId> {
    let row = |id: TrackId| project.tracks.iter().position(|t| t.id == id);
    match (row(sel.track_id), row(sel.end_track_id)) {
        (Some(a), Some(b)) if sel.lane.is_none() => {
            project.tracks[a.min(b)..=a.max(b)].iter().map(|t| t.id).collect()
        }
        _ => vec![sel.track_id],
    }
}

impl<H: DawHost> DawApp<H> {
    /// Begin a marquee selection drag in the Arrangement tracks panel. If `additive`, it extends
    /// what is selected.
    pub fn start_marquee_select_clips(
        &mut self,
        anchor_track_id: Option<TrackId>,
        pos: Point<Pixels>,
        additive: bool,
        cx: &mut Context<Self>,
    ) {
        self.activate_panel(ActivePanel::Arrangement, cx);
        self.selection.loop_region = false;
        self.drag.marquee_base = if additive { self.selected_range() } else { None };
        let tracks_b = self.arrangement.bounds.get();
        let start_content_x =
            (self.arrangement.view.local_x(pos.x) + self.arrangement.view.scroll_x).max(0.0);
        let start_content_y =
            (f32::from(pos.y - tracks_b.origin.y) + self.arrangement_scroll_y()).max(0.0);
        self.drag.last_scroll = Instant::now();
        self.drag.state = Some(DragState::MarqueeSelectClips {
            start_content_x,
            start_content_y,
            start_window_x: pos.x,
            start_window_y: pos.y,
            current_window_x: pos.x,
            current_window_y: pos.y,
            anchor_track_id,
            additive,
            has_dragged: false,
        });
        self.notify_arrangement(cx);
    }

    /// Ordered list of user tracks spanned by `sel` (single track for point/lane selections,
    /// or every track between `sel.track_id` and `sel.end_track_id` inclusive for marquee ranges).
    pub fn time_selection_track_ids(&self, sel: &TimeSelection) -> Vec<TrackId> {
        selected_track_ids(&self.project, sel)
    }

    /// Keep the time selection on the tracks it was on in `before`, or drop it if others are
    /// between them now.
    pub(super) fn keep_time_selection(&mut self, before: &Project) {
        self.selection.time = self.selection.time.and_then(|sel| {
            let selected = selected_track_ids(before, &sel);
            if selected.len() == 1 {
                return self.project.track(sel.track_id).map(|_| sel);
            }
            let ids = self.project.tracks.iter().map(|t| t.id);
            let still: Vec<_> = ids.filter(|id| selected.contains(id)).collect();
            let (mut track_id, mut end_track_id) = (*still.first()?, *still.last()?);
            if sel.track_id != selected[0] {
                std::mem::swap(&mut track_id, &mut end_track_id);
            }
            let sel = TimeSelection { track_id, end_track_id, ..sel };
            (selected_track_ids(&self.project, &sel) == still).then_some(sel)
        });
    }

    /// True if `track_id`'s clip row is covered by `sel`.
    pub fn time_selection_includes_track(&self, sel: &TimeSelection, track_id: TrackId) -> bool {
        if sel.lane.is_some() {
            return false;
        }
        if sel.track_id == sel.end_track_id {
            return sel.track_id == track_id;
        }
        let i0 = self
            .project
            .tracks
            .iter()
            .position(|t| t.id == sel.track_id);
        let i1 = self
            .project
            .tracks
            .iter()
            .position(|t| t.id == sel.end_track_id);
        let it = self.project.tracks.iter().position(|t| t.id == track_id);
        match (i0, i1, it) {
            (Some(a), Some(b), Some(t)) => {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                t >= lo && t <= hi
            }
            _ => sel.track_id == track_id,
        }
    }

    /// Select the clips that the marquee touches, in content space, together with the grid-snapped
    /// `[start, end]` time frame across the spanned tracks, and put the Insert Marker at its start.
    /// A marquee that extends a selection covers everything from one to the other.
    pub(super) fn apply_marquee_select_clips(
        &mut self,
        start_content_x: f32,
        start_content_y: f32,
        current_window_x: Pixels,
        current_window_y: Pixels,
    ) {
        let tracks_b = self.arrangement.bounds.get();
        let ppb = self.arrangement.view.px_per_beat.max(1.0);
        let scroll_x = self.arrangement.view.scroll_x;
        let scroll_y = self.arrangement_scroll_y();
        let cur_cx = (self.arrangement.view.local_x(current_window_x) + scroll_x).max(0.0);
        let cur_cy = (f32::from(current_window_y - tracks_b.origin.y) + scroll_y).max(0.0);

        let raw_start = (start_content_x / ppb).max(0.0) as f64;
        let raw_cur = (cur_cx / ppb).max(0.0) as f64;
        let snap = self.arrangement_snap_beats();
        let snapped_start = Self::snap_beat(raw_start, snap);
        let snapped_cur = Self::snap_beat(raw_cur, snap);
        let (mut anchor, mut head) = (snapped_start, snapped_cur);
        // Within one step of the grid, only the clips right under the marquee.
        let mut touched = if (head - anchor).abs() > 1e-4 {
            (anchor.min(head), anchor.max(head))
        } else {
            (raw_start.min(raw_cur), raw_start.max(raw_cur))
        };
        let y_min = start_content_y.min(cur_cy);
        let y_max = start_content_y.max(cur_cy);

        // First and last track.
        let mut rows: Option<(usize, usize)> = None;
        let mut next_top = 0.0f32;
        for (idx, track) in self.project.tracks.iter().enumerate() {
            let row_top = next_top;
            let row_bot = row_top + track_main_height(track);
            next_top += track_total_height(track);
            if row_bot > y_min && row_top < y_max {
                rows = Some((rows.map_or(idx, |(first, _)| first), idx));
            }
        }

        if let Some(base) = self.drag.marquee_base
            && let Some((first, last)) = self.track_rows(&base)
        {
            (rows, anchor, head) = match rows {
                Some((a, b)) => (
                    Some((a.min(first), b.max(last))),
                    anchor.min(head).min(base.start()),
                    anchor.max(head).max(base.end()),
                ),
                None => (Some((first, last)), base.start(), base.end()),
            };
            touched = (anchor, head);
        }

        let tracks = rows.map_or(&[][..], |(first, last)| &self.project.tracks[first..=last]);
        let ends = tracks.first().zip(tracks.last()).map(|(first, last)| (first.id, last.id));
        self.project.selected_clips = tracks
            .iter()
            .flat_map(|track| track.clips.iter().map(|clip| (track.id, clip)))
            .filter(|(_, c)| c.start_beat + c.length_beats > touched.0 && c.start_beat < touched.1)
            .map(|(track_id, clip)| (track_id, clip.id))
            .collect();
        if !self.project.selected_clips.is_empty() {
            self.selection.track_active = false;
        }

        if let Some(cur_sel) = self.project.selected_clip {
            if !self.project.selected_clips.contains(&cur_sel) {
                self.project.selected_clip = self.project.selected_clips.iter().next().copied();
            }
        } else {
            self.project.selected_clip = self.project.selected_clips.iter().next().copied();
        }
        if let Some((tid, _)) = self.project.selected_clip {
            self.project.selected_track = tid;
        } else if let Some((first, _)) = ends {
            self.project.selected_track = first;
        }
        self.selection.time = ends
            .map(|(first, last)| TimeSelection::range(first, last, anchor, head))
            .filter(TimeSelection::is_range);
        if ends.is_some() {
            self.insert_marker_beat = anchor.min(head);
        }
        self.selection.notes.clear();
    }

    /// Index of the first and the last track of `sel`.
    fn track_rows(&self, sel: &TimeSelection) -> Option<(usize, usize)> {
        let row = |id: TrackId| self.project.tracks.iter().position(|t| t.id == id);
        let (a, b) = (row(sel.track_id)?, row(sel.end_track_id)?);
        Some((a.min(b), a.max(b)))
    }

    /// The selected range of time or, without one, the range around the selected clips.
    fn selected_range(&self) -> Option<TimeSelection> {
        if let Some(sel) = self.selection.time.filter(|s| s.is_range()) {
            return sel.lane.is_none().then_some(sel);
        }
        let (start, end) = self.selected_span()?;
        let is_selected =
            |t: &&Track| self.project.selected_clips.iter().any(|&(track_id, _)| track_id == t.id);
        let mut tracks = self.project.tracks.iter().filter(is_selected);
        let first = tracks.next()?;
        let last = tracks.next_back().unwrap_or(first);
        Some(TimeSelection::range(first.id, last.id, start, end))
    }

    /// The beats the selection covers: the time selection or, without a range, the selected clips.
    pub(super) fn selected_span(&self) -> Option<(f64, f64)> {
        if let Some(sel) = self.selection.time.filter(|s| s.is_range()) {
            return Some((sel.start(), sel.end()));
        }
        let clips = self.clip_selection().into_iter();
        clips
            .filter_map(|(tid, cid)| self.project.clip(tid, cid))
            .map(|c| (c.start_beat, c.start_beat + c.length_beats))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
            .filter(|(start, end)| end - start > 1e-4)
    }

    /// Select a clip as a whole. This drops the time selection, so that commands apply to the
    /// clip, and leaves the Insert Marker where it is.
    pub fn select_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        self.select_clip_with_shift(track_id, clip_id, false, cx);
    }

    pub fn select_clip_with_shift(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        self.selection.track_active = false;
        self.selection.loop_region = false;
        self.selection.time = None;
        self.project.selected_track = track_id;
        let key = (track_id, clip_id);
        if shift {
            if self.project.selected_clips.contains(&key) {
                self.project.selected_clips.remove(&key);
                if self.project.selected_clip == Some(key) {
                    self.project.selected_clip = self.project.selected_clips.iter().next_back().copied();
                }
            } else {
                self.project.selected_clips.insert(key);
            }
        } else {
            self.project.selected_clips = [key].into();
        }
        if self.project.selected_clips.contains(&key) {
            self.choose_clip(key);
        }
        self.drop_stale_notes();
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
        self.notify_devices(cx);
    }

    /// Begin clicking or click-dragging a thin highlight line / time-range selection
    /// in either the Arrangement panel or the Clip Detail panel.
    pub fn start_time_range_select(
        &mut self,
        panel: ActivePanel,
        track_id: TrackId,
        clip_start_beat: f64,
        window_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.activate_panel(panel, cx);
        self.selection.track_active = false;
        self.selection.loop_region = false;
        self.project.selected_track = track_id;
        let snapped_beat = match panel {
            ActivePanel::Arrangement => {
                let lx = self.arrangement.view.local_x(window_x);
                let raw = self.arrangement.view.beat_at_local_x(lx);
                Self::snap_beat(raw, self.arrangement_snap_beats())
            }
            ActivePanel::ClipDetail => {
                let lx = self.detail.view.local_x(window_x);
                let rel = self.snap_detail_beat(self.detail.view.beat_at_local_x(lx));
                (clip_start_beat + rel).max(0.0)
            }
        };
        if panel == ActivePanel::Arrangement {
            self.last_rename_location = TrackPanel::Arrangement;
            self.project.selected_clips.clear();
            // Select the clip under the click (if any) in Clip Detail so its waveform/piano roll stays synced.
            if let Some(clip_id) = self.project.track(track_id).and_then(|t| {
                t.clips
                    .iter()
                    .find(|c| {
                        snapped_beat >= c.start_beat - 1e-4
                            && snapped_beat <= c.start_beat + c.length_beats + 1e-4
                    })
                    .map(|c| c.id)
            }) {
                self.choose_clip((track_id, clip_id));
            }
            self.drop_stale_notes();
        }
        self.selection.time = Some(TimeSelection::point(track_id, snapped_beat));
        self.set_insert_marker_beat(snapped_beat, cx);
        self.drag.state = Some(DragState::SelectTimeRange {
            panel,
            track_id,
            clip_start_beat,
            anchor_beat: snapped_beat,
            lane: None,
        });
        match panel {
            ActivePanel::Arrangement => {
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
        }
    }

    /// Live-style `Enter` toggle in the Piano Roll: switches between an active timespan+notes
    /// selection and notes-only selection (or restores the last timespan for the selected notes).
    pub fn toggle_midi_timespan_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.active_panel != ActivePanel::ClipDetail {
            return false;
        }
        let Some((track_id, clip_id)) = self.project.selected_clip else {
            return false;
        };
        if self.project.midi_clip(track_id, clip_id).is_none() {
            return false;
        }
        if let Some(sel) =
            self.detail_time_selection().filter(|s| s.is_range() && s.lane.is_none())
        {
            self.selection.last_midi_timespan = Some((track_id, clip_id, sel.start(), sel.end()));
            self.selection.time = None;
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
            return true;
        }
        if let Some((ltid, lcid, s0, s1)) = self.selection.last_midi_timespan {
            if ltid == track_id && lcid == clip_id && s1 - s0 > 1e-4 {
                self.selection.time = Some(TimeSelection::range(track_id, track_id, s0, s1));
                self.insert_marker_beat = s0;
                self.notify_clip_detail(cx);
                self.notify_arrangement(cx);
                return true;
            }
        }
        if let Some(NoteSelection { timeline, start, length, .. }) = self.note_selection() {
            let s0 = timeline.to_arrangement(start).max(0.0);
            let s1 = timeline.to_arrangement(start + length).max(0.0);
            if s1 > s0 + 1e-4 {
                self.selection.time = Some(TimeSelection::range(track_id, track_id, s0, s1));
                self.insert_marker_beat = s0;
                self.selection.last_midi_timespan = Some((track_id, clip_id, s0, s1));
                self.notify_clip_detail(cx);
                self.notify_arrangement(cx);
                return true;
            }
        }
        false
    }

    /// Make commands about `device` of the selected track, or about none of its devices.
    pub fn select_device(&mut self, device: Option<DeviceId>, cx: &mut Context<Self>) {
        self.activate_panel(ActivePanel::Arrangement, cx);
        self.clear_time_selection(cx);
        self.selection.track_active = false;
        self.selection.devices_active = true;
        self.selection.device = device;
        self.notify_devices(cx);
    }

    /// The device that commands are about, on the selected track.
    pub fn selected_device(&self) -> Option<(TrackId, DeviceId)> {
        let device = self.selection.device.filter(|_| self.selection.devices_active)?;
        let track = self.project.track(self.project.selected_track)?;
        track.devices.iter().any(|slot| slot.id == device).then_some((track.id, device))
    }

    /// Make commands about something other than the devices.
    pub(super) fn leave_devices(&mut self, cx: &mut Context<Self>) {
        self.selection.device = None;
        if std::mem::take(&mut self.selection.devices_active) {
            self.notify_devices(cx);
        }
    }

    pub fn select_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        self.selection.track_active = true;
        let left_clip_detail = self.active_panel != ActivePanel::Arrangement;
        self.activate_panel(ActivePanel::Arrangement, cx);
        let had_notes = !self.selection.notes.is_empty();
        self.selection.notes.clear();

        let prev_clip_count = self.project.selected_clips.len();
        self.project.selected_clips.retain(|(tid, _)| *tid == track_id);
        let cleared_other_clips = self.project.selected_clips.len() != prev_clip_count;

        let cleared_detail_clip = if self
            .project
            .selected_clip
            .is_some_and(|(tid, _)| tid != track_id)
        {
            self.project.selected_clip = None;
            true
        } else {
            false
        };

        let cleared_time_sel = self.selection.time.take().is_some();

        if self.project.selected_track != track_id
            || cleared_other_clips
            || cleared_detail_clip
            || cleared_time_sel
            || left_clip_detail
            || had_notes
        {
            self.project.selected_track = track_id;
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
            self.notify_mixer(cx);
            self.notify_devices(cx);
        }
    }

    pub fn select_track_in(
        &mut self,
        track_id: TrackId,
        location: TrackPanel,
        cx: &mut Context<Self>,
    ) {
        self.last_rename_location = location;
        self.select_track(track_id, cx);
    }

    /// Hide any active thin highlight line / time-range selection.
    /// Drop the time selection, which both timelines show.
    pub fn drop_time_selection(&mut self, cx: &mut Context<Self>) {
        if self.selection.time.take().is_some() {
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    pub fn clear_time_selection(&mut self, cx: &mut Context<Self>) {
        if self.selection.time.is_some() {
            self.selection.time = None;
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }
}
