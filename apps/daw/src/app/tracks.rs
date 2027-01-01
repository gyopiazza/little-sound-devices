//! Tracks and their mixer controls.

use daw_core::{
    DawHost, DeviceId, DeviceStates, Edit, EngineCommand, FocusTarget, MeterLevel, MeterSnapshot,
    MonitorMode, Project, TrackId, TrackKind, TrackRouting, samples_to_beats,
};
use daw_engine::AudioEngine;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use crate::ui::widgets::MAX_VOLUME;
use super::{ActivePanel, DawApp, Hover};

/// A panel that shows the tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackPanel {
    Arrangement,
    Mixer,
}

/// The commands that move a track among those of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackMove {
    Up,
    Down,
    Top,
    Bottom,
}

impl TrackMove {
    pub const ALL: [Self; 4] = [Self::Up, Self::Down, Self::Top, Self::Bottom];

    /// Whether the move changes the place of the track, or of one selected together with it.
    pub fn is_possible(self, project: &Project, track_id: TrackId) -> bool {
        let tracks = project.tracks_to_change(track_id);
        match self {
            Self::Up | Self::Down => project.can_move_tracks_by_one(&tracks, self == Self::Up),
            Self::Top | Self::Bottom => {
                let tracks = same_section(project, track_id, tracks);
                project.can_move_tracks(&tracks, self.end())
            }
        }
    }

    /// Move `tracks`. Those that go to an end get next to each other and stay in one section.
    fn apply(self, project: &mut Project, tracks: &[TrackId]) -> bool {
        match self {
            Self::Up | Self::Down => project.move_tracks_by_one(tracks, self == Self::Up),
            Self::Top | Self::Bottom => project.move_tracks(tracks, self.end()),
        }
    }

    /// The gap at the end that the track goes to.
    fn end(self) -> usize {
        if self == Self::Top { 0 } else { usize::MAX }
    }

    /// Where the track goes as `panel` shows it.
    pub fn direction(self, panel: TrackPanel) -> &'static str {
        match (self, panel) {
            (Self::Up, TrackPanel::Arrangement) => "Up",
            (Self::Down, TrackPanel::Arrangement) => "Down",
            (Self::Top, TrackPanel::Arrangement) => "to Top",
            (Self::Bottom, TrackPanel::Arrangement) => "to Bottom",
            (Self::Up, TrackPanel::Mixer) => "Left",
            (Self::Down, TrackPanel::Mixer) => "Right",
            (Self::Top, TrackPanel::Mixer) => "to Far Left",
            (Self::Bottom, TrackPanel::Mixer) => "to Far Right",
        }
    }
}

/// Those of `tracks` that can be next to `track_id`: returns are apart from the others.
pub(super) fn same_section(project: &Project, track_id: TrackId, tracks: Vec<TrackId>) -> Vec<TrackId> {
    let section = project.section_of(track_id).map_or(&[][..], |(section, _)| section);
    tracks.into_iter().filter(|id| section.iter().any(|t| t.id == *id)).collect()
}

/// The label of an undo step that changes that many tracks.
fn label(one: &'static str, several: &'static str, count: usize) -> &'static str {
    if count == 1 { one } else { several }
}

/// Active in-place rename editor state for an Audio, MIDI, or Return track.
pub struct TrackRenameState {
    pub track_id: TrackId,
    pub location: TrackPanel,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

/// Undo label.
pub const MPE_ON: &str = "Turn MPE On";

/// Which routing dropdown on a mixer channel strip is currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutingMenuKind {
    AudioInType,
    AudioInChannel,
    AudioOutType,
    AudioOutChannel,
    MidiInType,
    MidiInChannel,
    MidiOutType,
    MidiOutChannel,
}

impl<H: DawHost> DawApp<H> {
    /// The tracks that a command on `track_id` adds, moves or removes, see
    /// [`Project::tracks_to_change`]. Never the Master.
    fn tracks_to_edit(&self, track_id: TrackId) -> Vec<TrackId> {
        let mut tracks = self.project.tracks_to_change(track_id);
        tracks.retain(|id| self.project.section_of(*id).is_some());
        if track_id == Project::MASTER_ID { Vec::new() } else { tracks }
    }

    /// Duplicate a track, and those selected together with it, with their clips, routing, and
    /// devices with their settings. The duplicates come after the last of them.
    pub fn duplicate_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let sources = self.tracks_to_edit(track_id);
        let before = self.project.clone();
        let mut copies = Vec::new();
        let mut copied_devices = Vec::new();
        for &source in &sources {
            if let Some((copy, devices)) = self.project.duplicate_track(source) {
                copies.push(copy);
                copied_devices.extend(devices);
            }
        }
        let Some(&first) = copies.first() else {
            return;
        };
        for copy in [copies.first(), copies.last()].into_iter().flatten() {
            let copies = same_section(&self.project, *copy, copies.clone());
            let Some((section, _)) = self.project.section_of(*copy) else {
                continue;
            };
            let last = section.iter().rposition(|t| sources.contains(&t.id));
            self.project.move_tracks(&copies, last.map_or(usize::MAX, |last| last + 1));
        }
        let shown_source = sources.iter().position(|id| *id == before.selected_track);
        let shown = shown_source.and_then(|i| copies.get(i)).copied().unwrap_or(first);
        self.project.select_tracks(shown, copies.iter().copied().collect());

        let originals: Vec<DeviceId> = copied_devices.iter().map(|(old, _)| *old).collect();
        let states = self.capture_device_states(&originals);
        let new_device_states: DeviceStates = copied_devices
            .iter()
            .filter_map(|(old, new)| Some((*new, states.get(old)?.clone())))
            .collect();
        self.sync_engine(cx);
        self.load_missing_devices(&new_device_states, cx);

        self.project.selected_clips.clear();
        self.project.selected_clip = None;
        self.selection.time = None;
        self.selection.notes.clear();
        self.selection.track_active = true;
        self.activate_panel(ActivePanel::Arrangement, cx);
        self.scroll_arrangement_to_track(shown);
        self.scroll_mixer_to_track(shown);

        let label = label("Duplicate Track", "Duplicate Tracks", copies.len());
        self.record_undo(Edit::new(label, before, FocusTarget::Track { track_id })
        .then_focus(FocusTarget::Track { track_id: shown })
        .device_states(DeviceStates::new(), new_device_states));
        cx.notify();
    }

    /// Request in-place rename for the currently selected track (or return track).
    /// Safe to invoke from global keybindings / native menu bar without re-borrowing `Window`.
    pub fn request_rename_selected_track(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.pending_unsaved_action.is_some() {
            return;
        }
        let track_id = self.project.selected_track;
        let location = self.last_rename_location;
        self.request_rename_track(track_id, location, cx);
    }

    /// Queue an in-place rename for `track_id` at `location`, materialized on the next render frame.
    pub fn request_rename_track(
        &mut self,
        track_id: TrackId,
        location: TrackPanel,
        cx: &mut Context<Self>,
    ) {
        if track_id == Project::MASTER_ID || self.project.track(track_id).is_none() {
            return;
        }
        self.last_rename_location = location;
        self.project.show_track(track_id);
        self.pending_rename = Some((track_id, location));
        cx.notify();
    }

    /// Start in-place renaming of an Audio, MIDI, or Return track immediately using `window`.
    pub fn begin_rename_track(
        &mut self,
        track_id: TrackId,
        location: TrackPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if track_id == Project::MASTER_ID {
            return;
        }
        let Some(current_name) = self.project.track(track_id).map(|t| t.name.clone()) else {
            return;
        };

        if let Some(existing) = &self.renaming_track {
            if existing.track_id == track_id && existing.location == location {
                existing.input.update(cx, |state, cx| {
                    state.focus(window, cx);
                });
                return;
            }
        }
        if self.renaming_track.is_some() {
            self.commit_rename_track_without_window(cx);
        }

        self.last_rename_location = location;
        self.project.show_track(track_id);
        match location {
            TrackPanel::Arrangement => self.scroll_arrangement_to_track(track_id),
            TrackPanel::Mixer => self.scroll_mixer_to_track(track_id),
        }

        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_value(current_name, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
        });

        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.commit_rename_track(window, cx);
                }
                InputEvent::Change | InputEvent::Focus => {}
            },
        );

        self.renaming_track = Some(TrackRenameState {
            track_id,
            location,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Commit the active in-place rename (if any) and restore focus to the DAW workspace.
    pub fn commit_rename_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.renaming_track.take() else {
            return;
        };
        let raw = state.input.read(cx).value().to_string();
        self.apply_track_rename(state.track_id, raw, cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn commit_rename_track_without_window(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.renaming_track.take() else {
            return;
        };
        let raw = state.input.read(cx).value().to_string();
        self.apply_track_rename(state.track_id, raw, cx);
    }

    /// Cancel the active in-place rename without modifying the track name.
    pub fn cancel_rename_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming_track.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub(super) fn apply_track_rename(&mut self, track_id: TrackId, new_name: String, cx: &mut Context<Self>) {
        let before = self.project.clone();
        if self.project.rename_track(track_id, new_name) {
            let focus = FocusTarget::Track { track_id };
            self.record_undo(Edit::new("Rename Track", before, focus));
            cx.notify();
        }
    }

    pub fn add_track(&mut self, kind: TrackKind, cx: &mut Context<Self>) {
        let before = self.project.clone();
        let prev_track = self.project.selected_track;
        let new_id = self.project.add_track(kind, None);
        self.focus_new_track(new_id, cx);
        self.record_undo(Edit::new(
            "Add Track",
            before,
            FocusTarget::Track {
                track_id: prev_track,
            },
        )
        .then_focus(FocusTarget::Track { track_id: new_id }));
        self.sync_engine(cx);
        self.notify_all(cx);
    }

    /// Drop every other selection in favor of the track just added.
    pub(super) fn focus_new_track(&mut self, new_id: TrackId, cx: &mut Context<Self>) {
        self.project.selected_clips.clear();
        self.project.selected_clip = None;
        self.selection.time = None;
        self.selection.notes.clear();
        self.selection.track_active = new_id != Project::MASTER_ID;
        self.activate_panel(ActivePanel::Arrangement, cx);
    }

    /// Delete a track, and those selected together with it.
    pub fn delete_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let deleted = self.tracks_to_edit(track_id);
        if deleted.is_empty() {
            return;
        }
        let is_deleted = |id: TrackId| deleted.contains(&id);
        if self.renaming_track.as_ref().is_some_and(|r| is_deleted(r.track_id)) {
            self.renaming_track = None;
        }
        if self.pending_rename.is_some_and(|(id, _)| is_deleted(id)) {
            self.pending_rename = None;
        }
        let before = self.project.clone();
        let mut states_before = DeviceStates::new();
        for &id in &deleted {
            let devices = before.track(id).map_or(&[][..], |t| &t.devices);
            for slot in devices {
                states_before.extend(self.stop_device(id, slot.id));
            }
            self.project.remove_track(id);
            self.automation_picks.remove(&id);
        }
        if self.selection.time.is_some_and(|s| is_deleted(s.track_id) || is_deleted(s.end_track_id)) {
            self.selection.time = None;
        }
        if self.project.selected_clip.is_some_and(|(id, _)| is_deleted(id)) {
            self.project.selected_clip = None;
        }
        self.selection.notes.clear();
        let next_track = self.project.selected_track;
        self.selection.track_active = next_track != Project::MASTER_ID;
        let label = label("Delete Track", "Delete Tracks", deleted.len());
        self.record_undo(Edit::new(label, before, FocusTarget::Track { track_id })
        .then_focus(FocusTarget::Track { track_id: next_track })
        .device_states(states_before, DeviceStates::new()));
        self.sync_engine(cx);
        self.notify_all(cx);
    }

    pub fn move_selected_track(&mut self, to: TrackMove, cx: &mut Context<Self>) {
        self.move_track_to(self.project.selected_track, to, cx);
    }

    /// Move a track, and those selected together with it.
    pub fn move_track_to(&mut self, track_id: TrackId, to: TrackMove, cx: &mut Context<Self>) {
        let mut tracks = self.tracks_to_edit(track_id);
        if matches!(to, TrackMove::Top | TrackMove::Bottom) {
            tracks = same_section(&self.project, track_id, tracks);
        }
        self.move_tracks(track_id, tracks, |project, tracks| to.apply(project, tracks), cx);
    }

    /// Move a track into a gap between those of its kind, and those selected together with it next
    /// to it, see [`Project::move_tracks`].
    pub fn move_track(&mut self, track_id: TrackId, gap: usize, cx: &mut Context<Self>) {
        let tracks = same_section(&self.project, track_id, self.tracks_to_edit(track_id));
        self.move_tracks(track_id, tracks, |project, tracks| project.move_tracks(tracks, gap), cx);
    }

    /// Does nothing during a drag, whose undo step would contain the move.
    fn move_tracks(
        &mut self,
        track_id: TrackId,
        tracks: Vec<TrackId>,
        apply: impl Fn(&mut Project, &[TrackId]) -> bool,
        cx: &mut Context<Self>,
    ) {
        if self.drag.state.is_some() {
            return;
        }
        let before = self.project.clone();
        if !apply(&mut self.project, &tracks) {
            return;
        }
        // Undoing the recording must not undo this as well.
        if let Some(session) = &mut self.recording {
            apply(&mut session.before_project, &tracks);
        }
        self.project.show_track(track_id);
        self.keep_time_selection(&before);
        self.hover = Hover::default();
        self.scroll_arrangement_to_track(track_id);
        self.scroll_mixer_to_track(track_id);
        let label = label("Move Track", "Move Tracks", tracks.len());
        self.record_undo(Edit::new(label, before, FocusTarget::Track { track_id }));
        self.sync_engine(cx);
        self.notify_all(cx);
    }

    /// Record what has changed since `before` in the mixer as one step.
    fn record_mixer_undo(&mut self, label: &'static str, before: Project, track_id: TrackId) {
        self.record_undo(Edit::new(label, before, FocusTarget::Track { track_id }));
    }

    pub fn set_track_volume(&mut self, track_id: TrackId, volume: f32, cx: &mut Context<Self>) {
        let clamped = volume.clamp(0.0, MAX_VOLUME);
        if let Some(track) = self.project.track_mut(track_id) {
            if (track.volume - clamped).abs() < 1e-6 {
                return;
            }
            track.volume = clamped;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetVolume {
                    track_id,
                    volume: clamped,
                });
            }
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn reset_track_volume(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let mut tracks = self.project.tracks_to_change(track_id);
        tracks.retain(|id| self.project.track(*id).is_some_and(|t| (t.volume - 1.0).abs() >= 1e-5));
        if tracks.is_empty() {
            return;
        }
        let before = self.project.clone();
        for id in tracks {
            self.set_track_volume(id, 1.0, cx);
        }
        self.record_mixer_undo("Reset Volume", before, track_id);
    }

    pub fn set_track_pan(&mut self, track_id: TrackId, pan: f32, cx: &mut Context<Self>) {
        let clamped = pan.clamp(-1.0, 1.0);
        if let Some(track) = self.project.track_mut(track_id) {
            if (track.pan - clamped).abs() < 1e-6 {
                return;
            }
            track.pan = clamped;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetPan {
                    track_id,
                    pan: clamped,
                });
            }
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn reset_track_pan(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let mut tracks = self.project.tracks_to_change(track_id);
        tracks.retain(|id| self.project.track(*id).is_some_and(|t| t.pan.abs() >= 1e-5));
        if tracks.is_empty() {
            return;
        }
        let before = self.project.clone();
        for id in tracks {
            self.set_track_pan(id, 0.0, cx);
        }
        self.record_mixer_undo("Reset Pan", before, track_id);
    }

    /// Mute or unmute a track. Those selected together with it get the same state.
    pub fn toggle_mute(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let Some(muted) = self.project.track(track_id).map(|t| !t.muted) else {
            return;
        };
        let before = self.project.clone();
        for id in self.project.tracks_to_change(track_id) {
            let Some(track) = self.project.track_mut(id).filter(|t| t.muted != muted) else {
                continue;
            };
            track.muted = muted;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetMute { track_id: id, muted });
            }
        }
        self.record_mixer_undo("Toggle Mute", before, track_id);
        self.notify_mixer(cx);
        self.notify_arrangement(cx);
    }

    pub fn toggle_solo(&mut self, track_id: TrackId, additive: bool, cx: &mut Context<Self>) {
        let before = self.project.clone();
        let changes = self.project.toggle_solo(track_id, additive);
        if changes.is_empty() {
            return;
        }
        if let Some(ref mut eng) = self.engine {
            for (tid, soloed) in changes {
                eng.send(EngineCommand::SetSolo {
                    track_id: tid,
                    soloed,
                });
            }
        }
        self.record_mixer_undo("Toggle Solo", before, track_id);
        self.notify_mixer(cx);
        self.notify_arrangement(cx);
    }

    pub fn toggle_armed(&mut self, track_id: TrackId, additive: bool, cx: &mut Context<Self>) {
        // If actively recording, drain any audio/MIDI captured up to this instant before punch-in/out.
        if self.recording.is_some() {
            self.drain_recording_buffers();
        }
        let before = self.project.clone();
        let changes = self.project.toggle_armed(track_id, additive);
        if changes.is_empty() {
            return;
        }
        if let Some(ref mut eng) = self.engine {
            for &(tid, armed) in &changes {
                eng.send(EngineCommand::SetArmed {
                    track_id: tid,
                    armed,
                });
            }
            if let Some(err) = eng.update_audio_inputs(&self.project) {
                self.status_message = Some(format!("Audio input error: {err}"));
            }
        }

        // Punch tracks in or out dynamically if global recording is active (Ableton Live behavior).
        if self.recording.is_some() {
            let sr = self.transport.sample_rate.max(1);
            let bpm = self.project.bpm.max(1.0);
            let now_beat = samples_to_beats(self.transport.sample_position, sr as f64, bpm)
                .max(self.current_playhead_beat());

            let mut punched_out = Vec::new();
            for &(tid, armed) in &changes {
                let Some(ref mut session) = self.recording else {
                    break;
                };
                if !armed {
                    punched_out.extend(session.tracks.remove(&tid));
                } else if !session.tracks.contains_key(&tid) {
                    session.take_counter += 1;
                    let index = session.take_counter;
                    let take = self.start_track_take(tid, now_beat, index);
                    if let (Some(take), Some(session)) = (take, &mut self.recording) {
                        session.tracks.insert(tid, take);
                    }
                }
            }
            if !self.commit_takes(punched_out, now_beat).is_empty() {
                if let Some(ref mut session) = self.recording {
                    session.committed_any = true;
                }
                if let Some(ref mut eng) = self.engine {
                    eng.sync_project(&self.project);
                }
            }
            self.sync_overlay_monitoring();
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
            return;
        }

        if !self.transport.is_playing && !self.has_any_monitoring_track() {
            self.meters = MeterSnapshot::default();
        }
        self.record_mixer_undo("Toggle Record Arm", before, track_id);
        self.sync_overlay_monitoring();
        self.notify_mixer(cx);
        self.notify_arrangement(cx);
        self.notify_transport(cx);
    }

    pub fn set_monitor_mode(
        &mut self,
        track_id: TrackId,
        monitor: MonitorMode,
        cx: &mut Context<Self>,
    ) {
        let mut tracks = self.project.tracks_to_change(track_id);
        tracks.retain(|id| {
            let track = self.project.track(*id);
            track.is_some_and(|t| {
                matches!(t.kind, TrackKind::Audio | TrackKind::Midi) && t.routing.monitor != monitor
            })
        });
        if tracks.is_empty() {
            return;
        }
        let before = self.project.clone();
        for &id in &tracks {
            if let Some(track) = self.project.track_mut(id) {
                track.routing.monitor = monitor;
            }
        }
        if let Some(ref mut eng) = self.engine {
            for track_id in tracks {
                eng.send(EngineCommand::SetMonitorMode { track_id, monitor });
            }
            if let Some(err) = eng.update_audio_inputs(&self.project) {
                self.status_message = Some(format!("Audio input error: {err}"));
            }
        }
        self.record_mixer_undo("Change Monitor Mode", before, track_id);
        self.sync_overlay_monitoring();
        self.notify_mixer(cx);
        self.notify_arrangement(cx);
        self.notify_transport(cx);
    }

    /// Change the routing of a track, and of those of its kind selected together with it, except
    /// where one would lead to itself.
    pub fn update_track_routing(
        &mut self,
        track_id: TrackId,
        label: &'static str,
        mutate: impl Fn(&mut TrackRouting),
        cx: &mut Context<Self>,
    ) {
        let kind = self.project.track(track_id).map(|t| t.kind);
        let before = self.project.clone();
        let mut updated = Vec::new();
        for id in self.project.tracks_to_change(track_id) {
            let Some(track) = self.project.track_mut(id).filter(|t| Some(t.kind) == kind) else {
                continue;
            };
            let mut routing = track.routing.clone();
            mutate(&mut routing);
            if routing != track.routing && !routing.refers_to(id) {
                track.routing = routing.clone();
                updated.push((id, routing));
            }
        }
        if !updated.is_empty() {
            if let Some(ref mut eng) = self.engine {
                if let Some(err) = eng.update_audio_inputs(&self.project) {
                    self.status_message = Some(format!("Audio input error: {err}"));
                }
                for (track_id, routing) in updated {
                    let audio_in_slot = eng.resolve_audio_in_slot(&routing.audio_in);
                    let midi_in_port = eng.resolve_midi_in_port(&routing.midi_in);
                    let midi_out_port = eng.resolve_midi_out_port(&routing.midi_out);
                    eng.send(EngineCommand::SetTrackRouting(Box::new(
                        daw_core::SetTrackRoutingPayload {
                            track_id,
                            routing: daw_core::RtTrackRouting::from(&routing),
                            audio_in_slot,
                            midi_in_port,
                            midi_out_port,
                        },
                    )));
                }
            }
            self.record_mixer_undo(label, before, track_id);
        }
        self.sync_overlay_monitoring();
        self.notify_mixer(cx);
        self.notify_transport(cx);
    }

    pub fn toggle_mpe(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let is_on = self.project.track(track_id).is_some_and(|track| track.routing.mpe);
        let label = if is_on { "Turn MPE Off" } else { MPE_ON };
        self.update_track_routing(track_id, label, |routing| routing.mpe = !is_on, cx);
    }

    /// Before the menu of `kind` opens in a mixer strip.
    pub fn prepare_routing_menu(
        &mut self,
        track_id: TrackId,
        kind: RoutingMenuKind,
        cx: &mut Context<Self>,
    ) {
        self.clear_time_selection(cx);
        self.select_track_of_control(track_id, TrackPanel::Mixer, cx);
        if kind == RoutingMenuKind::AudioInType {
            self.settings_window.hardware.inputs = AudioEngine::list_input_devices();
        }
    }

    pub fn set_send(
        &mut self,
        track_id: TrackId,
        return_id: TrackId,
        amount: f32,
        cx: &mut Context<Self>,
    ) {
        let clamped = amount.clamp(0.0, 1.0);
        if let Some(track) = self.project.track_mut(track_id) {
            if let Some(send) = track.sends.iter_mut().find(|s| s.return_id == return_id) {
                if (send.amount - clamped).abs() < 1e-6 {
                    return;
                }
                send.amount = clamped;
            } else {
                return;
            }
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetSend {
                    track_id,
                    return_id,
                    amount: clamped,
                });
            }
            self.notify_mixer(cx);
        }
    }

    pub fn reset_send(&mut self, track_id: TrackId, return_id: TrackId, cx: &mut Context<Self>) {
        let mut tracks = self.project.tracks_to_change(track_id);
        let is_on = |amount: f32| amount.abs() >= 1e-5;
        tracks.retain(|id| self.project.send_amount(*id, return_id).is_some_and(is_on));
        if tracks.is_empty() {
            return;
        }
        let before = self.project.clone();
        for id in tracks {
            self.set_send(id, return_id, 0.0, cx);
        }
        self.record_mixer_undo("Reset Send", before, track_id);
    }

    /// Bypass or enable a device. Those selected together with it get the same state.
    pub fn toggle_device_bypass(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        let devices = self.devices_to_change(device_id);
        let before = self.project.clone();
        let Some(bypassed) = self.project.device_mut(track_id, device_id).map(|d| !d.bypassed) else {
            return;
        };
        for id in devices {
            if let Some(device) = self.project.device_mut(track_id, id) {
                device.bypassed = bypassed;
                self.send_device_bypass(track_id, id, bypassed);
            }
        }
        let focus = FocusTarget::Device { track_id, device_id };
        self.record_undo(Edit::new("Toggle Device Bypass", before, focus));
        cx.notify();
    }

    pub fn meter_for(&self, track_id: TrackId) -> MeterLevel {
        if track_id == Project::MASTER_ID {
            return self.meters.master_meter;
        }
        self.meters
            .track_meters
            .iter()
            .chain(self.meters.return_meters.iter())
            .find(|(id, _)| *id == track_id)
            .map(|(_, m)| *m)
            .unwrap_or_default()
    }
}
