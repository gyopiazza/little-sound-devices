//! Carries out agents' commands on the open project.
//!
//! Reading tools answer from the current state. Editing tools change a [`Draft`] that either
//! becomes the project as one undo step or is thrown away, so a failed call changes nothing.

mod clips;
mod devices;
mod listen;
mod project;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use daw_control::server::{Call, ControlServer};
use daw_control::{Command, ToolError, ToolResult};
use daw_core::{
    AudioClip, Clip, ClipId, ClipKind, DeviceId, EngineCommand, FocusTarget, MIN_CLIP_GAIN_DB,
    PluginHost, PluginInstance as _, Project, Track, TrackId, clip_gain_to_db,
};
use gpui_kit::{AsyncApp, Context, Task, WeakEntity};
use serde_json::{Value, json};

use super::DawApp;
use super::plugins::{DeviceStates, device_slots};

/// Marks steps made by an agent in the undo history the user sees.
const AGENT_LABEL: &str = "Agent";

/// How often, and how many times, to check whether the user let go of what they are dragging.
const GESTURE_POLL: Duration = Duration::from_millis(50);
const GESTURE_POLLS: usize = 200;

/// What a command comes back with.
enum Outcome {
    Done(ToolResult),
    /// Takes a while; the app stays usable and other commands can run meanwhile.
    Later(Task<ToolResult>),
}

/// A copy of the project an edit works on.
struct Draft {
    project: Project,
    /// What undoing or redoing the edit should bring into view.
    focus: FocusTarget,
    /// `(original, copy)` of duplicated devices, which start with the original's settings.
    copied_devices: Vec<(DeviceId, DeviceId)>,
    /// Clip whose notes were edited, and the former indices of those removed. All others keep
    /// their order and come before any new ones.
    edited_notes: Option<(ClipId, Vec<usize>)>,
}

impl Draft {
    fn track(&mut self, id: u64) -> Result<&mut Track, ToolError> {
        self.project
            .track_mut(TrackId(id))
            .ok_or_else(|| no_track(id))
    }

    /// The clip `id` and the track it is on.
    fn clip(&mut self, id: u64) -> Result<(TrackId, &mut Clip), ToolError> {
        let clip_id = ClipId(id);
        let track_id = self
            .project
            .track_of_clip(clip_id)
            .ok_or_else(|| no_clip(id))?
            .id;
        self.focus = FocusTarget::Track { track_id };
        let clip = self.project.clip_mut(track_id, clip_id);
        Ok((track_id, clip.ok_or_else(|| no_clip(id))?))
    }
}

fn no_track(id: u64) -> ToolError {
    format!("There is no track {id}. Use project_get to list tracks.").into()
}

fn no_clip(id: u64) -> ToolError {
    format!("There is no clip {id}. Use project_get with a track to list its clips.").into()
}

fn no_device(id: u64) -> ToolError {
    format!("There is no device {id}. Use project_get to list devices.").into()
}

fn needs_midi_track(plugin: &str, track: &str) -> ToolError {
    format!("{plugin} needs notes, and '{track}' is not a MIDI track. Add it to a MIDI track.")
        .into()
}

/// An argument that only some actions need.
fn need<T>(value: Option<T>, name: &str) -> Result<T, ToolError> {
    value.ok_or_else(|| format!("This action needs `{name}`.").into())
}

/// Number without floating-point noise or a needless `.0`.
fn num(value: f64) -> Value {
    let rounded = (value * 1e4).round() / 1e4;
    if rounded.fract() == 0.0 {
        json!(rounded as i64)
    } else {
        json!(rounded)
    }
}

/// Linear gain in dB; the lowest value stands for silence.
fn db(gain: f32) -> Value {
    let db = clip_gain_to_db(gain).max(MIN_CLIP_GAIN_DB) as f64;
    num((db * 100.0).round() / 100.0)
}

/// Pitch and start of the notes in the selected clip, counted from where the clip starts.
fn selected_clip_notes(project: &Project) -> Vec<(u8, f64)> {
    let selected = project.selected_clip;
    match selected.and_then(|(track, clip)| Some(&project.clip(track, clip)?.kind)) {
        Some(ClipKind::Midi(midi)) => {
            let notes = midi.notes.iter();
            notes.map(|n| (n.pitch, n.start_beat - midi.offset_beats)).collect()
        }
        _ => Vec::new(),
    }
}

fn is_same_note(a: &(u8, f64), b: &(u8, f64)) -> bool {
    a.0 == b.0 && (a.1 - b.1).abs() < 1e-6
}

/// Beats to seconds.
fn seconds(project: &Project, beats: f64) -> f64 {
    beats * 60.0 / project.bpm
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    // -------------------------------------------------------------------------
    // Connection
    // -------------------------------------------------------------------------

    pub fn toggle_agent_control(&mut self, cx: &mut Context<Self>) {
        self.settings.control.enabled = !self.settings.control.enabled;
        self.apply_control_setting(cx);
        self.save_settings();
        cx.notify();
    }

    /// Start or stop listening for agents, as the settings say.
    pub(super) fn apply_control_setting(&mut self, cx: &mut Context<Self>) {
        self.control_server = None;
        if !self.settings.control.enabled {
            return;
        }
        match ControlServer::start() {
            Ok((server, calls)) => self.serve_agents(server, calls, cx),
            Err(err) => {
                self.settings.control.enabled = false;
                self.status_message = Some(format!("Agent control could not start: {err}"));
            }
        }
    }

    /// Carry out `calls` in order until `server` is dropped.
    pub(super) fn serve_agents(
        &mut self,
        server: ControlServer,
        calls: async_channel::Receiver<Call>,
        cx: &mut Context<Self>,
    ) {
        self.control_server = Some(server);
        cx.spawn(async move |this, cx| {
            while let Ok(Call { command, answer }) = calls.recv().await {
                if !command.is_read_only()
                    && let Err(err) = Self::wait_until_editable(&this, cx).await
                {
                    answer.send(Err(err));
                    continue;
                }
                match this.update(cx, |app, cx| app.run_command(command, cx)) {
                    Ok(Outcome::Done(result)) => answer.send(result),
                    Ok(Outcome::Later(task)) => {
                        cx.spawn(async move |_| answer.send(task.await)).detach()
                    }
                    Err(_) => return,
                }
            }
        })
        .detach();
    }

    /// Wait for the user to finish a drag, so an agent never changes what is under their hand.
    async fn wait_until_editable(
        this: &WeakEntity<Self>,
        cx: &mut AsyncApp,
    ) -> Result<(), ToolError> {
        for _ in 0..GESTURE_POLLS {
            let (recording, dragging) = this
                .update(cx, |app, _| {
                    let dragging = app.drag_state.is_some() || app.pending_drag_undo.is_some();
                    (app.recording.is_some(), dragging)
                })
                .map_err(|e| e.to_string())?;
            if recording {
                return Err("The user is recording. Edits are possible once they stop.".into());
            }
            if !dragging {
                return Ok(());
            }
            cx.background_executor().timer(GESTURE_POLL).await;
        }
        Err("The user is in the middle of an edit. Try again in a moment.".into())
    }

    fn run_command(&mut self, command: Command, cx: &mut Context<Self>) -> Outcome {
        Outcome::Done(match command {
            Command::ProjectGet(args) => self.project_get(&args),
            Command::TrackEdit(args) => self.track_edit(&args.edits, cx),
            Command::MixerSet(args) => self.mixer_set(&args.changes, cx),
            Command::Transport(args) => self.agent_transport(&args, cx),
            Command::History(args) => self.agent_history(&args, cx),
            Command::ClipGet(args) => self.clip_get(&args),
            Command::ClipEdit(args) => self.clip_edit(&args.edits, cx),
            Command::AudioImport(args) => return Outcome::Later(self.audio_import(args, cx)),
            Command::NotesWrite(args) => self.notes_write(&args, cx),
            Command::NotesTransform(args) => self.notes_transform(&args, cx),
            Command::AutomationWrite(args) => self.automation_write(&args, cx),
            Command::PluginFind(args) => self.plugin_find(&args),
            Command::DeviceEdit(args) => self.device_edit(&args.edits, cx),
            Command::ParamsInspect(args) => self.params_inspect(&args),
            Command::ParamsFind(args) => self.params_find(&args),
            Command::ParamsSet(args) => self.params_set(&args, cx),
            Command::RenderAnalyze(args) => return Outcome::Later(self.render_analyze(args, cx)),
        })
    }

    // -------------------------------------------------------------------------
    // Editing
    // -------------------------------------------------------------------------

    /// Run `edit` on a draft and make it the project as one undo step, or leave everything as
    /// it was if any part fails.
    fn edit_project<T>(
        &mut self,
        label: &str,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Draft) -> Result<T, ToolError>,
    ) -> Result<T, ToolError> {
        let mut draft = Draft {
            project: self.project.clone(),
            focus: FocusTarget::Global,
            copied_devices: Vec::new(),
            edited_notes: None,
        };
        let value = edit(&mut draft)?;
        self.commit_draft(format!("{AGENT_LABEL}: {label}"), draft, cx)?;
        Ok(value)
    }

    fn commit_draft(
        &mut self,
        label: String,
        draft: Draft,
        cx: &mut Context<Self>,
    ) -> Result<(), ToolError> {
        let Draft {
            mut project,
            focus,
            copied_devices,
            edited_notes,
        } = draft;

        // The user's selection is theirs; editing functions move it to what they create.
        if project.track(self.project.selected_track).is_some() {
            project.selected_track = self.project.selected_track;
        }
        project.selected_clip = self
            .project
            .selected_clip
            .and_then(|(_, clip)| Some((project.track_of_clip(clip)?.id, clip)));

        // Everything that can fail comes first.
        let mut copied_states = DeviceStates::new();
        for (original, copy) in &copied_devices {
            let state = match copied_states.get(original) {
                Some(state) => Some(state.clone()),
                None => self.capture_device_states(&[*original]).remove(original),
            };
            copied_states.extend(state.map(|state| (*copy, state)));
        }
        let existing: HashSet<DeviceId> = device_slots(&self.project)
            .map(|(_, slot)| slot.id)
            .collect();
        let mut loaded = Vec::new();
        let mut unavailable = DeviceStates::new();
        let mut failed = Vec::new();
        let mut waiting = Vec::new();
        for (track_id, slot) in device_slots(&project).filter(|(_, d)| !existing.contains(&d.id)) {
            let state = copied_states.get(&slot.id);
            let is_copy = copied_devices.iter().any(|(_, copy)| *copy == slot.id);
            match self.load_device(slot, state.map(Vec::as_slice)) {
                Ok(instance) => {
                    let plugin = instance.descriptor();
                    let track = project.track(track_id);
                    if let Some(track) = track.filter(|t| !is_copy && !plugin.kind.fits(t.kind)) {
                        self.correct_scanned_kind(plugin, cx);
                        return Err(needs_midi_track(&slot.name, &track.name));
                    }
                    loaded.push((track_id, slot.id, instance));
                }
                // A copy of a plugin that is missing on this computer is as good as the original.
                Err(err) if is_copy => {
                    if self.waits_for_scan(&slot.descriptor) {
                        waiting.push(slot.id);
                    } else {
                        failed.push((slot.id, err));
                    }
                    unavailable.extend(state.map(|state| (slot.id, state.clone())));
                }
                Err(err) => return Err(format!("{} failed to load: {err}", slot.name).into()),
            }
        }

        let removed_states = self.stop_devices_missing_from(&project);
        let before = std::mem::replace(&mut self.project, project);
        self.transport.bpm = self.project.bpm;
        self.sync_engine();
        let added: Vec<DeviceId> = loaded.iter().map(|(_, id, _)| *id).collect();
        for (track_id, device_id, instance) in loaded {
            self.learn_plugin_kind(track_id, device_id, instance.descriptor(), cx);
            self.attach_device(track_id, device_id, instance);
        }
        self.unloaded_device_states.extend(unavailable);
        for (device_id, err) in failed {
            self.device_loads.fail(device_id, err);
        }
        for device_id in waiting {
            self.queue_device(device_id, cx);
        }
        self.sync_changed_bypass(&before);
        self.render_changed_audio_clips(&before);
        self.update_ui_targets(&before, edited_notes);

        let added_states = self.capture_device_states(&added);
        self.record_background_undo(
            label.clone(),
            before,
            focus.clone(),
            focus,
            removed_states,
            added_states,
        );
        self.show_plugin_issues(Some(label));
        self.notify_all(cx);
        Ok(())
    }

    fn sync_changed_bypass(&mut self, before: &Project) {
        let was: HashMap<DeviceId, bool> = device_slots(before)
            .map(|(_, d)| (d.id, d.bypassed))
            .collect();
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        for (track_id, slot) in device_slots(&self.project) {
            if was.get(&slot.id).copied().unwrap_or(false) != slot.bypassed {
                engine.send(EngineCommand::SetDeviceBypass {
                    track_id,
                    device_id: slot.id,
                    bypassed: slot.bypassed,
                });
            }
        }
    }

    /// Stretch or resample audio clips again whose sound no longer matches `before`.
    fn render_changed_audio_clips(&mut self, before: &Project) {
        let sample_rate = self.engine_sample_rate();
        let key = |audio: &AudioClip, project: &Project| audio.cache_key(sample_rate, project.bpm);
        let mut changed = Vec::new();
        for track in &self.project.tracks {
            for clip in &track.clips {
                let ClipKind::Audio(audio) = &clip.kind else {
                    continue;
                };
                let same = before.clip(track.id, clip.id).is_some_and(|was| {
                    matches!(&was.kind, ClipKind::Audio(a) if key(a, before) == key(audio, &self.project))
                });
                if !same {
                    changed.push((track.id, clip.id));
                }
            }
        }
        for (track_id, clip_id) in changed {
            self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
        }
    }

    /// Keep selections on what they pointed at in `before`; drop those, hovers, and open menus
    /// whose target is no longer there.
    fn update_ui_targets(&mut self, before: &Project, edited_notes: Option<(ClipId, Vec<usize>)>) {
        let project = &self.project;
        let has_track = |id: TrackId| project.track(id).is_some();
        // A clip may be on another track now.
        let track_of = |clip: ClipId| Some(project.track_of_clip(clip)?.id);

        let notes = |project: &Project| {
            let (track, clip) = project.selected_clip?;
            match &project.clip(track, clip)?.kind {
                ClipKind::Midi(midi) => Some((clip, midi.notes.id())),
                ClipKind::Audio(_) => None,
            }
        };
        if notes(before) != notes(project) {
            let selected = std::mem::take(&mut self.selected_note_indices);
            self.selected_note_indices = match edited_notes {
                Some((_, removed)) => selected
                    .into_iter()
                    .filter(|index| !removed.contains(index))
                    .map(|index| index - removed.iter().filter(|r| **r < index).count())
                    .collect(),
                // Splitting builds the notes anew.
                None => {
                    let was = selected_clip_notes(before);
                    let is_selected = |note: &(u8, f64)| {
                        let same = |i: &usize| was.get(*i).is_some_and(|w| is_same_note(w, note));
                        selected.iter().any(same)
                    };
                    let now = selected_clip_notes(project).into_iter().enumerate();
                    now.filter(|(_, note)| is_selected(note)).map(|(i, _)| i).collect()
                }
            };
        }
        self.selected_clips = std::mem::take(&mut self.selected_clips)
            .into_iter()
            .filter_map(|(_, clip)| Some((track_of(clip)?, clip)))
            .collect();
        self.time_selection = self
            .time_selection
            .filter(|s| has_track(s.track_id) && has_track(s.end_track_id));
        self.last_midi_timespan = self
            .last_midi_timespan
            .and_then(|(_, clip, from, to)| Some((track_of(clip)?, clip, from, to)));
        self.selected_warp_marker = self
            .selected_warp_marker
            .and_then(|(_, clip, marker)| Some((track_of(clip)?, clip, marker)));
        self.hovered_warp_marker = None;
        self.hovered_arrangement_clip = None;
        self.hovered_piano_note = None;
        self.hovered_midi_lane_note = None;
        self.automation_hover = None;
        self.open_warp_mode_menu = None;
        self.open_automation_menu = self
            .open_automation_menu
            .take()
            .filter(|m| has_track(m.track_id));
        self.open_routing_menu = self
            .open_routing_menu
            .take()
            .filter(|m| has_track(m.track_id));
        self.automation_picks.retain(|&track, _| has_track(track));
        self.renaming_track = self.renaming_track.take().filter(|r| has_track(r.track_id));
        self.pending_rename = self.pending_rename.filter(|&(track, _)| has_track(track));
        self.sync_detail_zoom_limits();
    }
}

#[cfg(test)]
mod tests;
