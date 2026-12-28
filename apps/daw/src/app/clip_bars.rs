//! The bars above the Piano Roll, one for each of several edited clips.

use std::collections::BTreeSet;

use daw_core::{ClipId, DawHost, TrackColor, TrackId};
use daw_ui::{RegionHandle, is_primary_mod, theme};
use gpui_kit::*;

use super::{ActivePanel, DawApp, DragState, EditedClip};

impl<H: DawHost> DawApp<H> {
    /// The tracks that have a row of clip bars. None for a clip on its own.
    pub fn clip_bar_rows(&self) -> Vec<TrackId> {
        if self.project.edited_clips().nth(1).is_none() {
            return Vec::new();
        }
        let has_bar =
            |&id: &TrackId| self.project.edited_clips().any(|(track_id, ..)| track_id == id);
        self.project.tracks.iter().map(|track| track.id).filter(has_bar).collect()
    }

    pub fn clip_bar_h(&self) -> f32 {
        self.limited_bar_h(self.clip_bar_h)
    }

    /// Height of a clip bar if the user chose `chosen`. With clips on more tracks, bars that were
    /// not resized get lower. Whatever was chosen, the notes and the edge below the bars stay in
    /// view.
    fn limited_bar_h(&self, chosen: Option<f32>) -> f32 {
        let (sizes, timeline) = (&theme().clip_detail, &theme().timeline);
        let rows = self.clip_bar_rows().len().max(1) as f32;
        let height = chosen
            .unwrap_or((sizes.bars_h / rows).min(sizes.bar_h))
            .clamp(sizes.bar_min_h, sizes.bar_max_h);
        let view_h = self.overlay_layout.borrow().detail_clip.h;
        if view_h <= 0.0 {
            return height;
        }
        let room = (view_h - timeline.ruler_h - timeline.lane_h).max(0.0) * sizes.bars_max;
        height.min(room / rows)
    }

    /// Whether commands are about the selected clip bars, and about nothing without any: what the
    /// Clip Detail with several clips is about besides notes.
    pub(super) fn is_about_clip_bars(&self) -> bool {
        self.active_panel == ActivePanel::ClipDetail && self.project.edited_clips().nth(1).is_some()
    }

    /// The clips of the selected bars, which commands are about. In Focus Mode, that is the active
    /// clip at most.
    pub fn selected_clip_bars(&self) -> BTreeSet<(TrackId, ClipId)> {
        let is_selected = |clip: &(TrackId, ClipId)| self.selection.clip_bars.contains(clip);
        let clips = self.editable_clips();
        clips.iter().map(|clip| clip.id()).filter(is_selected).collect()
    }

    /// The clip whose bar is under the pointer or dragged.
    pub fn pointed_clip_bar(&self) -> Option<(TrackId, ClipId)> {
        match self.drag.state {
            Some(DragState::ClipRegion { track_id, clip_id, .. }) => Some((track_id, clip_id)),
            _ => self.hover.clip_bar,
        }
    }

    /// The colour of a clip's bar. `None` for gray, which in Focus Mode all but the active clip are
    /// until they are pointed at.
    pub fn bar_color(&self, clip: &EditedClip) -> Option<TrackColor> {
        let has_color =
            clip.is_active || !self.focus_mode || self.pointed_clip_bar() == Some(clip.id());
        has_color.then_some(clip.track.color)
    }

    /// The colour of a clip's notes: that of its bar, unless a clip of the same colour is pointed
    /// at, which then has the colour for itself.
    pub fn note_color(&self, clip: &EditedClip) -> Option<TrackColor> {
        let other = self.pointed_clip_bar().filter(|&pointed| pointed != clip.id());
        let taken = other.and_then(|(track_id, _)| Some(self.project.track(track_id)?.color));
        self.bar_color(clip).filter(|&color| taken != Some(color))
    }

    pub fn hover_clip_bar(
        &mut self,
        clip: (TrackId, ClipId),
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let is_hovered = self.hover.clip_bar == Some(clip);
        if hovered != is_hovered {
            self.hover.clip_bar = hovered.then_some(clip);
            self.notify_clip_detail(cx);
        }
    }

    /// Select a bar and make its clip the active one, or extend the selection.
    pub fn select_clip_bar(
        &mut self,
        clip: (TrackId, ClipId),
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.activate_panel(ActivePanel::ClipDetail, cx);
        self.selection.track_active = false;
        self.selection.notes.clear();
        self.drop_time_selection(cx);
        if self.extends_clip_bars(modifiers) && modifiers.shift {
            let between = self.clip_bars_up_to(clip);
            self.selection.clip_bars.extend(between);
        } else if self.extends_clip_bars(modifiers) {
            if !self.selection.clip_bars.remove(&clip) {
                self.selection.clip_bars.insert(clip);
            }
        } else {
            self.selection.clip_bars = [clip].into();
            self.activate_clip(clip.0, clip.1, cx);
        }
        self.notify_clip_detail(cx);
    }

    /// The bars from that of the active clip to that of `clip`, track by track and then in time.
    fn clip_bars_up_to(&self, clip: (TrackId, ClipId)) -> Vec<(TrackId, ClipId)> {
        let mut bars = Vec::new();
        for track_id in self.clip_bar_rows() {
            let on_track = self.project.edited_clips().filter(|&(id, ..)| id == track_id);
            let mut on_track: Vec<_> =
                on_track.map(|(_, clip, _)| (clip.start_beat, clip.id)).collect();
            on_track.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            bars.extend(on_track.into_iter().map(|(_, clip_id)| (track_id, clip_id)));
        }
        let place = |clip| bars.iter().position(|&bar| Some(bar) == clip);
        match (place(self.project.selected_clip), place(Some(clip))) {
            (Some(a), Some(b)) => bars[a.min(b)..=a.max(b)].to_vec(),
            _ => vec![clip],
        }
    }

    /// Give the bars the colour of their clips back.
    pub fn deselect_clip_bars(&mut self, cx: &mut Context<Self>) {
        if !self.selection.clip_bars.is_empty() {
            self.selection.clip_bars.clear();
            self.notify_clip_detail(cx);
        }
    }

    /// Whether a press with `modifiers` adds to the selected bars or takes from them.
    fn extends_clip_bars(&self, modifiers: &Modifiers) -> bool {
        !self.focus_mode && (modifiers.shift || is_primary_mod(modifiers))
    }

    pub fn press_clip_bar(
        &mut self,
        clip: (TrackId, ClipId),
        handle: RegionHandle,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let is_only = self.selected_clip_bars() == [clip].into()
            && self.project.selected_clip == Some(clip)
            && !self.extends_clip_bars(&ev.modifiers);
        // Only a bar that is selected already moves its region, so that a click never does.
        if handle == RegionHandle::Whole && !is_only {
            return self.select_clip_bar(clip, &ev.modifiers, cx);
        }
        // The markers of the active clip may lie over the bars of others.
        let beat = self
            .detail
            .view
            .beat_at_local_x(f32::from(ev.position.x - self.detail.bounds.get().left()));
        let is_below = |other: &EditedClip| {
            let (start, end) = other.span();
            other.track_id == clip.0 && (start..end).contains(&beat)
        };
        let clicked = self.edited_clips().iter().find(|c| is_below(c)).map_or(clip, EditedClip::id);
        self.start_drag_clip_region(clip.0, clip.1, handle, ev.position.x, cx);
        if let Some(DragState::ClipRegion { click, .. }) = &mut self.drag.state {
            *click = Some((clicked, ev.modifiers));
        }
    }

    /// Open the context menu of a bar, which is about all selected ones.
    pub fn right_press_clip_bar(&mut self, clip: (TrackId, ClipId), cx: &mut Context<Self>) {
        if self.selected_clip_bars().contains(&clip) {
            self.activate_panel(ActivePanel::ClipDetail, cx);
            self.selection.track_active = false;
        } else {
            self.select_clip_bar(clip, &Modifiers::default(), cx);
        }
    }

    /// The press on the region of `clip` became a drag, and is not a click on its bar any more.
    pub(super) fn drag_pressed_clip_bar(
        &mut self,
        clip: (TrackId, ClipId),
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.extends_clip_bars(modifiers) && !self.selected_clip_bars().contains(&clip) {
            self.select_clip_bar(clip, modifiers, cx);
        }
        self.snapshot_clip_regions_for_drag(clip);
        if let Some(DragState::ClipRegion { click, .. }) = &mut self.drag.state {
            *click = None;
        }
    }

    pub fn start_resize_clip_bars(&mut self, start_y: Pixels, cx: &mut Context<Self>) {
        self.activate_panel(ActivePanel::ClipDetail, cx);
        self.drag.state = Some(DragState::ResizeClipBars { start_y, start_h: self.clip_bar_h() });
        self.notify_clip_detail(cx);
    }

    pub(super) fn drag_clip_bars_height(
        &mut self,
        start_y: Pixels,
        start_h: f32,
        y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let rows = self.clip_bar_rows().len().max(1) as f32;
        let height = self.limited_bar_h(Some(start_h + f32::from(y - start_y) / rows));
        if self.clip_bar_h.replace(height) != Some(height) {
            self.notify_clip_detail(cx);
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
