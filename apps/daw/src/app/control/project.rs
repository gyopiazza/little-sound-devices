//! Overview, tracks, mixer, transport, and undo history.

use daw_control::ToolResult;
use daw_control::limits::{CLIPS_PAGE, HISTORY_PAGE, POINTS_PER_LANE};
use daw_control::tools::{
    History, HistoryAction, MixerChange, NewTrackKind, Playback, ProjectGet, TrackAction, TrackEdit,
    Transport,
};
use daw_core::{
    AutomationLane, AutomationTarget, Clip, ClipKind, DawHost, FocusTarget, MAX_TRACK_VOLUME,
    MixerParam, Project, Track, TrackId, TrackKind, db_to_clip_gain,
};
use gpui_kit::Context;
use serde_json::{Value, json};

use super::{db, need, no_track, num};
use crate::app::DawApp;

const fn kind_name(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Audio => "audio",
        TrackKind::Midi => "midi",
        TrackKind::Return => "return",
        TrackKind::Master => "master",
    }
}

/// Mixer settings of a track, leaving out whatever is at its default.
fn mixer_json(track: &Track) -> Value {
    let mut out = json!({ "id": track.id.0, "name": track.name });
    if track.volume != 1.0 {
        out["db"] = db(track.volume);
    }
    if track.pan != 0.0 {
        out["pan"] = num(track.pan as f64);
    }
    if track.muted {
        out["mute"] = json!(true);
    }
    if track.soloed {
        out["solo"] = json!(true);
    }
    if track.routing.mpe {
        out["mpe"] = json!(true);
    }
    let sends: Vec<Value> = track
        .sends
        .iter()
        .filter(|s| s.amount > 0.0)
        .map(|s| json!({ "to": s.return_id.0, "db": db(s.amount) }))
        .collect();
    if !sends.is_empty() {
        out["sends"] = json!(sends);
    }
    // Automated controls follow their envelope, whatever the values above say.
    let automated: Vec<&str> = track
        .automation
        .iter()
        .filter(|l| l.is_active())
        .map(|l| l.param_name.as_str())
        .collect();
    if !automated.is_empty() {
        out["automated"] = json!(automated);
    }
    out
}

fn track_json(track: &Track) -> Value {
    let mut out = mixer_json(track);
    if matches!(track.kind, TrackKind::Audio | TrackKind::Midi) {
        out["kind"] = json!(kind_name(track.kind));
    }
    if !track.devices.is_empty() {
        let devices = track.devices.iter().map(|d| {
            let mut device = json!({ "id": d.id.0, "name": d.name });
            if d.bypassed {
                device["bypassed"] = json!(true);
            }
            device
        });
        out["devices"] = devices.collect();
    }
    out
}

/// Properties of a clip except its notes.
pub(super) fn clip_json(clip: &Clip) -> Value {
    let mut out = json!({
        "id": clip.id.0,
        "name": clip.name,
        "start": num(clip.start_beat),
        "length": num(clip.length_beats),
    });
    if (clip.loop_length_beats - clip.length_beats).abs() > 1e-6 {
        out["loop_length"] = num(clip.loop_length_beats);
    }
    if clip.cut_beats > 1e-6 {
        out["cut"] = num(clip.cut_beats);
    }
    match &clip.kind {
        ClipKind::Midi(midi) => out["notes"] = json!(midi.notes.len()),
        ClipKind::Audio(audio) => {
            out["file"] = json!(audio.file_name);
            if audio.is_missing() {
                out["missing"] = json!(true);
            }
            if audio.gain != 1.0 {
                out["db"] = db(audio.gain);
            }
            if audio.transpose_semitones != 0.0 {
                out["transpose"] = num(audio.transpose_semitones as f64);
            }
        }
    }
    out
}

fn lane_json(lane: &AutomationLane, args: &ProjectGet) -> Value {
    let mut out = match lane.target {
        AutomationTarget::Mixer(MixerParam::Volume) => json!({ "target": "volume" }),
        AutomationTarget::Mixer(MixerParam::Pan) => json!({ "target": "pan" }),
        AutomationTarget::Mixer(MixerParam::Mute) => json!({ "target": "mute" }),
        AutomationTarget::Mixer(MixerParam::Send(to)) => {
            json!({ "target": "send", "to_track": to.0 })
        }
        AutomationTarget::Device {
            device_id,
            param_id,
        } => json!({
            "target": "param",
            "device": device_id.0,
            "param": param_id,
            "name": lane.param_name,
        }),
    };
    out["count"] = json!(lane.points.len());
    if args.points {
        let value = |normalized: f32| match lane.target {
            AutomationTarget::Mixer(p @ (MixerParam::Volume | MixerParam::Send(_))) => {
                db(p.denormalize(normalized))
            }
            AutomationTarget::Mixer(p) => num(p.denormalize(normalized) as f64),
            AutomationTarget::Device { .. } => num(normalized as f64),
        };
        // Beats are rounded in answers, so `from` may be a hair late.
        let from = args.from.unwrap_or(0.0) - 1e-4;
        let rest = &lane.points[lane.points.partition_point(|p| p.beat < from)..];
        let mut end = rest.len().min(POINTS_PER_LANE);
        if let Some(next) = rest.get(end) {
            // Both points of a jump share a beat and belong on the same page.
            end = rest.partition_point(|p| p.beat < next.beat - 1e-4);
            out["next_from"] = num(next.beat);
        }
        let points = rest[..end].iter().map(|p| {
            let mut point = vec![num(p.beat), value(p.value)];
            if p.curve != 0.0 {
                point.push(num(p.curve as f64));
            }
            Value::Array(point)
        });
        out["points"] = points.collect();
    }
    out
}

impl<H: DawHost> DawApp<H> {
    pub(super) fn project_get(&self, args: &ProjectGet) -> ToolResult {
        let project = &self.project;
        if let Some(id) = args.track {
            let track = project.track(TrackId(id)).ok_or_else(|| no_track(id))?;
            return Ok(track_details(track, args));
        }
        let mut tracks = Vec::new();
        for track in &project.tracks {
            let mut out = track_json(track);
            out["clips"] = json!(track.clips.len());
            tracks.push(out);
        }
        let mut out = self.transport_json();
        out["name"] = json!(project.name);
        out["beats_per_bar"] = json!(project.beats_per_bar);
        out["length"] = num(project.content_end_beat());
        out["tracks"] = json!(tracks);
        out["returns"] = project.returns.iter().map(track_json).collect();
        out["master"] = track_json(&project.master);
        out["user_selection"] = match project.selected_clip {
            Some((track, clip)) => json!({ "track": track.0, "clip": clip.0 }),
            None => json!({ "track": project.selected_track.0 }),
        };
        Ok(out)
    }

    fn transport_json(&self) -> Value {
        let project = &self.project;
        let mut out = json!({
            "bpm": num(project.bpm),
            "beat": num(self.current_playhead_beat()),
            "playing": self.transport.is_playing,
        });
        if project.loop_enabled {
            out["loop"] = json!([num(project.loop_start_beat), num(project.loop_end_beat())]);
        }
        out
    }

    pub(super) fn track_edit(&mut self, edits: &[TrackEdit], cx: &mut Context<Self>) -> ToolResult {
        let label = match edits {
            [only] => match only.action {
                TrackAction::Add => "Add Track",
                TrackAction::Duplicate => "Duplicate Track",
                TrackAction::Delete => "Delete Track",
                TrackAction::Rename => "Rename Track",
                TrackAction::Move => "Move Track",
            },
            _ => "Edit Tracks",
        };
        let order = |project: &Project| project.all_tracks().map(|t| t.id).collect::<Vec<_>>();
        let new = self.edit_project(label, cx, |draft| {
            let before = order(&draft.project);
            let mut new = Vec::new();
            for edit in edits {
                if edit.action == TrackAction::Add {
                    let kind = match need(edit.kind, "kind")? {
                        NewTrackKind::Midi => TrackKind::Midi,
                        NewTrackKind::Audio => TrackKind::Audio,
                        NewTrackKind::Return => TrackKind::Return,
                    };
                    new.push(draft.project.add_track(kind, edit.name.clone()));
                    continue;
                }
                let id = TrackId(need(edit.track, "track")?);
                if draft.track(id.0)?.kind == TrackKind::Master {
                    return Err("The master track cannot be changed this way.".into());
                }
                draft.focus = FocusTarget::Track { track_id: id };
                match edit.action {
                    TrackAction::Add => {}
                    TrackAction::Duplicate => {
                        let (copy, devices) = draft
                            .project
                            .duplicate_track(id)
                            .ok_or_else(|| no_track(id.0))?;
                        draft.copied_devices.extend(devices);
                        if let Some(name) = &edit.name {
                            draft.project.rename_track(copy, name);
                        }
                        new.push(copy);
                    }
                    TrackAction::Delete => {
                        draft.project.remove_track(id);
                    }
                    TrackAction::Rename => {
                        let name = need(edit.name.as_deref(), "name")?;
                        if name.trim().is_empty() {
                            return Err("A track name cannot be empty.".into());
                        }
                        draft.project.rename_track(id, name);
                    }
                    TrackAction::Move => {
                        let to = need(edit.index, "index")?;
                        let (_, from) = draft.project.section_of(id).ok_or_else(|| no_track(id.0))?;
                        // The place the track leaves shifts those after it.
                        draft.project.move_track(id, if to > from { to.saturating_add(1) } else { to });
                    }
                }
            }
            draft.is_unchanged = edits.iter().all(|e| e.action == TrackAction::Move)
                && before == order(&draft.project);
            Ok(new)
        })?;
        let tracks = new.iter().filter_map(|id| {
            let track = self.project.track(*id)?;
            Some(json!({ "id": id.0, "name": track.name }))
        });
        Ok(json!({ "new": tracks.collect::<Value>() }))
    }

    pub(super) fn mixer_set(
        &mut self,
        changes: &[MixerChange],
        cx: &mut Context<Self>,
    ) -> ToolResult {
        self.edit_project("Mixer", cx, |draft| {
            for change in changes {
                let track = draft.track(change.track)?;
                if let Some(db) = change.db {
                    track.volume = db_to_clip_gain(db).min(MAX_TRACK_VOLUME);
                }
                if let Some(pan) = change.pan {
                    track.pan = pan.clamp(-1.0, 1.0);
                }
                if track.kind == TrackKind::Master && (change.mute.or(change.solo)).is_some() {
                    return Err("The master track has no mute or solo.".into());
                }
                track.muted = change.mute.unwrap_or(track.muted);
                track.soloed = change.solo.unwrap_or(track.soloed);
                if change.mpe.is_some() && track.kind != TrackKind::Midi {
                    return Err("Only MIDI tracks have MPE.".into());
                }
                track.routing.mpe = change.mpe.unwrap_or(track.routing.mpe);
                for send in change.sends.iter() {
                    let level = track
                        .sends
                        .iter_mut()
                        .find(|s| s.return_id.0 == send.to)
                        .ok_or_else(|| {
                            format!("Track {} has no send to {}.", change.track, send.to)
                        })?;
                    level.amount = db_to_clip_gain(send.db).min(1.0);
                }
                draft.focus = FocusTarget::Track {
                    track_id: TrackId(change.track),
                };
            }
            Ok(())
        })?;
        let tracks = changes
            .iter()
            .filter_map(|c| Some(mixer_json(self.project.track(TrackId(c.track))?)));
        Ok(json!({ "tracks": tracks.collect::<Value>() }))
    }

    pub(super) fn agent_transport(
        &mut self,
        args: &Transport,
        cx: &mut Context<Self>,
    ) -> ToolResult {
        let loop_changed = args.loop_on.is_some() || args.loop_start.or(args.loop_end).is_some();
        if args.bpm.is_some() || loop_changed {
            let label = match (args.bpm, loop_changed) {
                (Some(_), false) => "Change Tempo",
                (None, _) => "Change Loop",
                _ => "Change Tempo and Loop",
            };
            self.edit_project(label, cx, |draft| {
                let project = &mut draft.project;
                if let Some(bpm) = args.bpm {
                    project.bpm = bpm.clamp(Project::MIN_BPM, Project::MAX_BPM);
                }
                let start = args.loop_start.unwrap_or(project.loop_start_beat);
                let end = args.loop_end.unwrap_or(project.loop_end_beat());
                if loop_changed && (start < 0.0 || end <= start) {
                    return Err("The loop must end after it starts.".into());
                }
                if loop_changed {
                    project.set_loop_bounds(start, end);
                }
                project.loop_enabled = args.loop_on.unwrap_or(project.loop_enabled);
                Ok(())
            })?;
        }
        if let Some(beat) = args.beat {
            // Playback would start at the selection instead.
            self.selection.time = None;
            self.seek_to_beat(beat, cx);
        }
        match args.playback {
            Some(Playback::Play) if !self.transport.is_playing => self.play_from_insert_marker(cx),
            Some(Playback::Stop) if self.transport.is_playing => self.stop_playback(cx),
            _ => {}
        }
        Ok(self.transport_json())
    }

    pub(super) fn agent_history(
        &mut self,
        args: &History,
        cx: &mut Context<Self>,
    ) -> ToolResult {
        match args.action {
            HistoryAction::List => {
                let steps = self.history.undo_labels().skip(args.offset);
                let mut out = json!({
                    "undo": steps.take(HISTORY_PAGE).collect::<Vec<_>>(),
                    "redo": self.history.redo_label(),
                });
                let next = args.offset.saturating_add(HISTORY_PAGE);
                if self.history.undo_labels().nth(next).is_some() {
                    out["next_offset"] = json!(next);
                }
                Ok(out)
            }
            HistoryAction::Undo => {
                let label = self
                    .history
                    .undo_label()
                    .ok_or("There is nothing to undo.")?;
                let label = label.to_string();
                self.keep_follow(|app| app.undo(cx));
                Ok(json!({ "undone": label }))
            }
            HistoryAction::Redo => {
                let label = self
                    .history
                    .redo_label()
                    .ok_or("There is nothing to redo.")?;
                let label = label.to_string();
                self.keep_follow(|app| app.redo(cx));
                Ok(json!({ "redone": label }))
            }
        }
    }
}

fn track_details(track: &Track, args: &ProjectGet) -> Value {
    let mut out = track_json(track);
    let mut clips: Vec<&Clip> = track.clips.iter().collect();
    clips.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
    let page = clips.iter().skip(args.offset).take(CLIPS_PAGE);
    out["clips"] = page.map(|c| clip_json(c)).collect();
    let next = args.offset.saturating_add(CLIPS_PAGE);
    if next < clips.len() {
        out["total_clips"] = json!(clips.len());
        out["next_offset"] = json!(next);
    }
    let lanes: Vec<Value> = track
        .automation
        .iter()
        .filter(|l| l.is_active())
        .map(|l| lane_json(l, args))
        .collect();
    if !lanes.is_empty() {
        out["automation"] = json!(lanes);
    }
    out
}
