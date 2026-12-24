//! Tracks and their mixer controls.

use daw_core::{
    DawHost, DeviceId, DeviceStates, Edit, EngineCommand, FocusTarget, MeterLevel, MeterSnapshot,
    MonitorMode, Project, TrackId, TrackKind, TrackRouting, samples_to_beats,
};
use daw_engine::AudioEngine;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use crate::ui::widgets::MAX_VOLUME;
use super::{ActivePanel, DawApp};

/// Which panel hosts an active in-place track/return rename editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameLocation {
    Arrangement,
    Mixer,
}

/// Active in-place rename editor state for an Audio, MIDI, or Return track.
pub struct TrackRenameState {
    pub track_id: TrackId,
    pub location: RenameLocation,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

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

/// Open mixer routing dropdown anchor state (rendered at root so it never clips).
#[derive(Debug, Clone, Copy)]
pub struct RoutingMenuState {
    pub track_id: TrackId,
    pub kind: RoutingMenuKind,
    pub anchor: Point<Pixels>,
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
        self.sync_engine();
        self.load_missing_devices(&new_device_states, cx);

        self.selected_clips.clear();
        self.project.selected_clip = None;
        self.time_selection = None;
        self.selected_note_indices.clear();
        self.track_selection_active = true;
        self.active_panel = ActivePanel::Arrangement;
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
        if self.settings_open || self.pending_unsaved_action.is_some() {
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
        location: RenameLocation,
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
        location: RenameLocation,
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

        self.open_routing_menu = None;
        self.last_rename_location = location;
        self.project.selected_track = track_id;
        match location {
            RenameLocation::Arrangement => self.scroll_arrangement_to_track(track_id),
            RenameLocation::Mixer => self.scroll_mixer_to_track(track_id),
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
        self.focus_new_track(new_id);
        self.record_undo(Edit::new(
            "Add Track",
            before,
            FocusTarget::Track {
                track_id: prev_track,
            },
        )
        .then_focus(FocusTarget::Track { track_id: new_id }));
        self.sync_engine();
        self.notify_all(cx);
    }

    /// Drop every other selection in favor of the track just added.
    pub(super) fn focus_new_track(&mut self, new_id: TrackId) {
        self.selected_clips.clear();
        self.project.selected_clip = None;
        self.time_selection = None;
        self.selected_note_indices.clear();
        self.track_selection_active = new_id != Project::MASTER_ID;
        self.active_panel = ActivePanel::Arrangement;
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
            self.selected_clips.retain(|&(tid, _)| tid != track_id);
            if self
                .time_selection
                .is_some_and(|s| s.track_id == track_id || s.end_track_id == track_id)
            {
                self.time_selection = None;
            }
            if self.project.selected_clip.is_some_and(|(tid, _)| tid == track_id) {
                self.project.selected_clip = None;
            }
            self.selected_note_indices.clear();
            if self
                .open_automation_menu
                .as_ref()
                .is_some_and(|m| m.track_id == track_id)
            {
                self.open_automation_menu = None;
            }
            if self
                .open_routing_menu
                .as_ref()
                .is_some_and(|m| m.track_id == track_id)
            {
                self.open_routing_menu = None;
            }
            self.automation_picks.remove(&track_id);
            let next_track = self.project.selected_track;
            self.track_selection_active = next_track != Project::MASTER_ID;
            self.record_undo(Edit::new("Delete Track", before, FocusTarget::Track { track_id })
            .then_focus(FocusTarget::Track {
                    track_id: next_track,
                })
            .device_states(dev_before, DeviceStates::new()));
            self.sync_engine();
            self.notify_all(cx);
        }
    }

    pub fn reorder_track_by_id(
        &mut self,
        dragged_id: TrackId,
        target_id: TrackId,
        cx: &mut Context<Self>,
    ) {
        let Some(from_idx) = self.project.tracks.iter().position(|t| t.id == dragged_id) else {
            return;
        };
        let Some(to_idx) = self.project.tracks.iter().position(|t| t.id == target_id) else {
            return;
        };
        let before = self.project.clone();
        if self.project.reorder_track(from_idx, to_idx) {
            let focus = FocusTarget::Track {
                track_id: dragged_id,
            };
            self.record_undo(Edit::new("Reorder Track", before, focus));
            self.sync_engine();
            self.notify_all(cx);
        }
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
            let now_sample = self.transport.sample_position;
            let now_beat =
                samples_to_beats(now_sample, sr as f64, bpm).max(self.current_playhead_beat());

            let mut punched_out = Vec::new();
            if let Some(ref mut session) = self.recording {
                for &(tid, armed) in &changes {
                    if !armed {
                        if let Some(take) = session.tracks.remove(&tid) {
                            session.take_counter += 1;
                            punched_out.push((take, session.take_counter));
                        }
                    } else if !session.tracks.contains_key(&tid) {
                        if let Some(track) = self.project.track(tid) {
                            if let Some(take) = Self::start_track_take(
                                &self.project,
                                track,
                                now_sample,
                                now_beat,
                                sr,
                            ) {
                                session.tracks.insert(tid, take);
                            }
                        }
                    }
                }
            }
            let mut committed_any = false;
            for (take, idx) in punched_out {
                if self.commit_track_take(take, now_beat, idx).is_some() {
                    committed_any = true;
                }
            }
            if committed_any {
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
        let was_menu_open = self.open_routing_menu.take().is_some();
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
        if was_menu_open {
            cx.notify();
        } else {
            self.notify_mixer(cx);
            self.notify_transport(cx);
        }
    }

    pub fn open_routing_dropdown(
        &mut self,
        track_id: TrackId,
        kind: RoutingMenuKind,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.open_routing_menu {
            if existing.track_id == track_id && existing.kind == kind {
                self.open_routing_menu = None;
                cx.notify();
                return;
            }
        }
        if kind == RoutingMenuKind::AudioInType {
            self.audio_input_devices = AudioEngine::list_input_devices();
        }
        self.open_routing_menu = Some(RoutingMenuState {
            track_id,
            kind,
            anchor,
        });
        cx.notify();
    }

    pub fn close_routing_dropdown(&mut self, cx: &mut Context<Self>) {
        if self.open_routing_menu.take().is_some() {
            cx.notify();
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
