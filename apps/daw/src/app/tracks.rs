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

    /// The gap to move the track into, or `None` if it is there already.
    pub fn gap(self, project: &Project, track_id: TrackId) -> Option<usize> {
        let (section, index) = project.section_of(track_id)?;
        let gap = match self {
            Self::Up => index.saturating_sub(1),
            Self::Down => index + 2,
            Self::Top => 0,
            Self::Bottom => section.len(),
        };
        project.can_move_track(track_id, gap).then_some(gap)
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
    /// Duplicate an Audio, MIDI, or Return track (including its clips, routing, and
    /// plugin devices with cloned plugin state), placing the duplicate right after it.
    pub fn duplicate_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if track_id == Project::MASTER_ID {
            return;
        }
        let Some(src_track) = self.project.track(track_id) else {
            return;
        };
        let src_dev_ids: Vec<DeviceId> = src_track.devices.iter().map(|d| d.id).collect();
        let src_states = self.capture_device_states(&src_dev_ids);

        let before = self.project.clone();
        let Some((new_track_id, device_map)) = self.project.duplicate_track(track_id) else {
            return;
        };

        let new_device_states: DeviceStates = device_map
            .iter()
            .filter_map(|(old, new)| Some((*new, src_states.get(old)?.clone())))
            .collect();
        self.sync_engine(cx);
        self.load_missing_devices(&new_device_states, cx);

        self.project.selected_clips.clear();
        self.project.selected_clip = None;
        self.selection.time = None;
        self.selection.notes.clear();
        self.selection.track_active = true;
        self.activate_panel(ActivePanel::Arrangement, cx);
        self.scroll_arrangement_to_track(new_track_id);
        self.scroll_mixer_to_track(new_track_id);

        self.record_undo(Edit::new("Duplicate Track", before, FocusTarget::Track { track_id })
        .then_focus(FocusTarget::Track {
                track_id: new_track_id,
            })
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
        self.project.selected_track = track_id;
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
        self.project.selected_track = track_id;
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

    pub fn delete_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if track_id == Project::MASTER_ID {
            return;
        }
        if self
            .renaming_track
            .as_ref()
            .is_some_and(|r| r.track_id == track_id)
        {
            self.renaming_track = None;
        }
        if self.pending_rename.is_some_and(|(id, _)| id == track_id) {
            self.pending_rename = None;
        }
        let before = self.project.clone();
        let device_ids: Vec<DeviceId> = self
            .project
            .track(track_id)
            .map(|t| t.devices.iter().map(|d| d.id).collect())
            .unwrap_or_default();
        let mut dev_before = DeviceStates::new();
        for dev_id in device_ids {
            dev_before.extend(self.stop_device(track_id, dev_id));
        }
        if self.project.remove_track(track_id) {
            if self
                .selection.time
                .is_some_and(|s| s.track_id == track_id || s.end_track_id == track_id)
            {
                self.selection.time = None;
            }
            if self.project.selected_clip.is_some_and(|(tid, _)| tid == track_id) {
                self.project.selected_clip = None;
            }
            self.selection.notes.clear();
            self.automation_picks.remove(&track_id);
            let next_track = self.project.selected_track;
            self.selection.track_active = next_track != Project::MASTER_ID;
            self.record_undo(Edit::new("Delete Track", before, FocusTarget::Track { track_id })
            .then_focus(FocusTarget::Track {
                    track_id: next_track,
                })
            .device_states(dev_before, DeviceStates::new()));
            self.sync_engine(cx);
            self.notify_all(cx);
        }
    }

    pub fn move_selected_track(&mut self, to: TrackMove, cx: &mut Context<Self>) {
        self.move_track_to(self.project.selected_track, to, cx);
    }

    pub fn move_track_to(&mut self, track_id: TrackId, to: TrackMove, cx: &mut Context<Self>) {
        if let Some(gap) = to.gap(&self.project, track_id) {
            self.move_track(track_id, gap, cx);
        }
    }

    /// Move a track into a gap between those of its kind, see [`Project::move_track`]. Does
    /// nothing during a drag, whose undo step would contain the move.
    pub fn move_track(&mut self, track_id: TrackId, gap: usize, cx: &mut Context<Self>) {
        if self.drag.state.is_some() {
            return;
        }
        let before = self.project.clone();
        if !self.project.move_track(track_id, gap) {
            return;
        }
        // Undoing the recording must not undo this as well.
        if let Some(session) = &mut self.recording {
            session.before_project.move_track(track_id, gap);
        }
        self.project.selected_track = track_id;
        self.keep_time_selection(&before);
        self.hover = Hover::default();
        self.scroll_arrangement_to_track(track_id);
        self.scroll_mixer_to_track(track_id);
        self.record_undo(Edit::new("Move Track", before, FocusTarget::Track { track_id }));
        self.sync_engine(cx);
        self.notify_all(cx);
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
        let Some(current) = self.project.track(track_id).map(|t| t.volume) else {
            return;
        };
        if (current - 1.0).abs() < 1e-5 {
            return;
        }
        let before = self.project.clone();
        self.set_track_volume(track_id, 1.0, cx);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(Edit::new("Reset Volume", before, focus));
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
        let Some(current) = self.project.track(track_id).map(|t| t.pan) else {
            return;
        };
        if current.abs() < 1e-5 {
            return;
        }
        let before = self.project.clone();
        self.set_track_pan(track_id, 0.0, cx);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(Edit::new("Reset Pan", before, focus));
    }

    pub fn toggle_mute(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let before = self.project.clone();
        if let Some(track) = self.project.track_mut(track_id) {
            track.muted = !track.muted;
            let muted = track.muted;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetMute { track_id, muted });
            }
            let focus = FocusTarget::Track { track_id };
            self.record_undo(Edit::new("Toggle Mute", before, focus));
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
        }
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
        let focus = FocusTarget::Track { track_id };
        self.record_undo(Edit::new("Toggle Solo", before, focus));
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
        let focus = FocusTarget::Track { track_id };
        self.record_undo(Edit::new("Toggle Record Arm", before, focus));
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
        let before = self.project.clone();
        if let Some(track) = self.project.track_mut(track_id) {
            if track.routing.monitor == monitor {
                return;
            }
            track.routing.monitor = monitor;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetMonitorMode { track_id, monitor });
                if let Some(err) = eng.update_audio_inputs(&self.project) {
                    self.status_message = Some(format!("Audio input error: {err}"));
                }
            }
            let focus = FocusTarget::Track { track_id };
            self.record_undo(Edit::new("Change Monitor Mode", before, focus));
            self.sync_overlay_monitoring();
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
            self.notify_transport(cx);
        }
    }

    pub fn update_track_routing(
        &mut self,
        track_id: TrackId,
        label: &'static str,
        mutate: impl FnOnce(&mut TrackRouting),
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let updated = if let Some(track) = self.project.track_mut(track_id) {
            let prev = track.routing.clone();
            mutate(&mut track.routing);
            if track.routing == prev {
                None
            } else {
                Some(track.routing.clone())
            }
        } else {
            None
        };
        if let Some(routing) = updated {
            if let Some(ref mut eng) = self.engine {
                if let Some(err) = eng.update_audio_inputs(&self.project) {
                    self.status_message = Some(format!("Audio input error: {err}"));
                }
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
            let focus = FocusTarget::Track { track_id };
            self.record_undo(Edit::new(label, before, focus));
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
        self.select_track_in(track_id, TrackPanel::Mixer, cx);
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
        let current = self
            .project
            .track(track_id)
            .and_then(|t| t.sends.iter().find(|s| s.return_id == return_id))
            .map(|s| s.amount);
        if current.is_none_or(|v| v.abs() < 1e-5) {
            return;
        }
        let before = self.project.clone();
        self.set_send(track_id, return_id, 0.0, cx);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(Edit::new("Reset Send", before, focus));
    }

    pub fn toggle_device_bypass(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if let Some(track) = self.project.track_mut(track_id) {
            if let Some(dev) = track.devices.iter_mut().find(|d| d.id == device_id) {
                dev.bypassed = !dev.bypassed;
                let bypassed = dev.bypassed;
                if let Some(ref mut eng) = self.engine {
                    eng.send(EngineCommand::SetDeviceBypass {
                        track_id,
                        device_id,
                        bypassed,
                    });
                }
                let focus = FocusTarget::Device {
                    track_id,
                    device_id,
                };
                self.record_undo(Edit::new("Toggle Device Bypass", before, focus));
                cx.notify();
            }
        }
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
