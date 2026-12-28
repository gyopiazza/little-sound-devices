//! Clips, their notes, and automation.

use std::path::PathBuf;
use std::sync::Arc;

use daw_control::limits::{EXPRESSION_PAGE, NOTES_PAGE};
use daw_control::tools::{
    AudioImport, AutomationOf, AutomationWrite, ClipAction, ClipEdit, ClipGet, Note,
    NotesTransform, NotesWrite, ParamRef,
};
use daw_control::{ToolError, ToolResult, params};
use daw_core::{
    AudioClip, AutomationLane, AutomationPoint, AutomationTarget, Clip, ClipId, ClipKind,
    DEFAULT_RELEASE_VELOCITY, DawHost, DeviceId, ExpressionKind, FocusTarget, MIN_LENGTH_BEATS, MidiClip, MidiNote, MixerParam, PluginInstance,
    Project, TrackId, TrackKind, db_to_clip_gain, sanitize_transpose_semitones,
};
use daw_engine::{is_audio_file, load_audio_file};
use gpui_kit::{Context, Task};
use serde_json::{Map, Value, json};

use super::project::clip_json;
use super::{Draft, need, no_clip, no_track, num, rounded};
use crate::app::DawApp;
use crate::app::automation::mixer_param_label;

/// Tolerance when comparing beats.
const EPS: f64 = 1e-4;

fn midi_mut(clip: &mut Clip) -> Result<&mut MidiClip, ToolError> {
    match &mut clip.kind {
        ClipKind::Midi(midi) => Ok(midi),
        ClipKind::Audio(_) => Err("This is an audio clip; it has no notes.".into()),
    }
}

/// Which notes of a clip a call is about. Agents count beats from the start of the clip, or from
/// `cut` before it, while notes are stored relative to material that may begin earlier.
struct NoteRange {
    offset: f64,
    from: f64,
    to: f64,
}

impl NoteRange {
    fn new(clip: &Clip, from: Option<f64>, to: Option<f64>) -> Self {
        let offset = match &clip.kind {
            ClipKind::Midi(midi) => midi.offset_beats,
            ClipKind::Audio(_) => 0.0,
        };
        Self {
            offset,
            from: from.unwrap_or(0.0).max(0.0),
            to: to.unwrap_or(f64::INFINITY).min(clip.loop_length_beats),
        }
    }

    fn contains(&self, note: &MidiNote) -> bool {
        let start = note.start_beat - self.offset;
        start >= self.from - EPS && start < self.to - EPS
    }
}

fn expression_points(note: &MidiNote) -> usize {
    let expression = note.expression.iter();
    expression.flat_map(|e| ExpressionKind::ALL.map(|kind| e.points(kind).len())).sum()
}

/// `None` for a note without any.
fn expression_json(note: &MidiNote) -> Option<Value> {
    let mut out = Map::new();
    if let Some(expression) = &note.expression {
        for (name, kind) in [
            ("pitch_bend", ExpressionKind::PitchBend),
            ("slide", ExpressionKind::Slide),
            ("pressure", ExpressionKind::Pressure),
        ] {
            let points = expression.points(kind).iter();
            let points = points.map(|p| json!([num(p.beat), num(p.value.into())]));
            let points: Vec<_> = points.collect();
            if !points.is_empty() {
                out.insert(name.into(), Value::Array(points));
            }
        }
    }
    if note.release_velocity != DEFAULT_RELEASE_VELOCITY {
        out.insert("release_velocity".into(), json!(note.release_velocity));
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// Clips may not overlap; checked once all edits of a call are done, so that several clips can
/// trade places.
fn check_overlaps(project: &Project, placed: &[ClipId]) -> Result<(), ToolError> {
    for id in placed {
        let Some(track) = project.track_of_clip(*id) else {
            continue;
        };
        let Some(clip) = track.clips.iter().find(|c| c.id == *id) else {
            continue;
        };
        let end = clip.start_beat + clip.length_beats;
        let hit = track.clips.iter().find(|other| {
            other.id != clip.id
                && other.start_beat < end - EPS
                && clip.start_beat < other.start_beat + other.length_beats - EPS
        });
        if let Some(other) = hit {
            return Err(format!(
                "'{}' (beats {} to {}) would overlap clip {} '{}' (beats {} to {}) on track {}. \
                 Move, shorten or delete one of them in the same call.",
                clip.name,
                num(clip.start_beat),
                num(end),
                other.id.0,
                other.name,
                num(other.start_beat),
                num(other.start_beat + other.length_beats),
                track.id.0,
            )
            .into());
        }
    }
    Ok(())
}

fn check_track_takes(draft: &mut Draft, track: u64, kind: TrackKind) -> Result<(), ToolError> {
    let what = if kind == TrackKind::Midi {
        "MIDI"
    } else {
        "audio"
    };
    if draft.track(track)?.kind == kind {
        Ok(())
    } else {
        Err(format!("Track {track} does not take {what} clips.").into())
    }
}

fn check_start(start: f64) -> Result<f64, ToolError> {
    if start.is_finite() && start >= 0.0 {
        Ok(start)
    } else {
        Err("A position must be 0 or later.".into())
    }
}

/// `(source track, start, length, target track, new start)` of a duplicate, whose automation
/// comes along. The source is where the clip was before the call, as its automation is read
/// from there.
type Copied = (TrackId, f64, f64, TrackId, f64);

fn edit_clips(draft: &mut Draft, edits: &[ClipEdit]) -> Result<Vec<ClipId>, ToolError> {
    let before = draft.project.clone();
    let mut new = Vec::new();
    let mut placed = Vec::new();
    let mut copied: Vec<Copied> = Vec::new();
    for edit in edits {
        if edit.action == ClipAction::Add {
            let track = need(edit.track, "track")?;
            check_track_takes(draft, track, TrackKind::Midi)?;
            let start = check_start(need(edit.start, "start")?)?;
            let bar = draft.project.beats_per_bar as f64;
            let id = draft
                .project
                .add_clip(
                    TrackId(track),
                    edit.name.clone().unwrap_or_else(|| "MIDI Clip".into()),
                    start,
                    edit.loop_length.or(edit.length).unwrap_or(bar),
                    ClipKind::Midi(MidiClip::new(Vec::new())),
                )
                .ok_or_else(|| no_track(track))?;
            if let Some(length) = edit.length {
                draft
                    .project
                    .resize_clip(TrackId(track), id, start, length.max(MIN_LENGTH_BEATS));
            }
            new.push(id);
            placed.push(id);
            continue;
        }

        let id = need(edit.clip, "clip")?;
        let clip_id = ClipId(id);
        let (track_id, clip) = draft.clip(id)?;
        let kind = match clip.kind {
            ClipKind::Midi(_) => TrackKind::Midi,
            ClipKind::Audio(_) => TrackKind::Audio,
        };
        let target = edit.track.unwrap_or(track_id.0);
        match edit.action {
            ClipAction::Add => {}
            ClipAction::Delete => {
                draft.project.remove_clip(track_id, clip_id);
            }
            ClipAction::Split => {
                let beat = need(edit.start, "start")?;
                let (_, right) = draft
                    .project
                    .split_clip(track_id, clip_id, beat)
                    .ok_or_else(|| format!("Beat {} is not inside clip {id}.", num(beat)))?;
                new.push(right);
            }
            ClipAction::Duplicate => {
                let source = clip.clone();
                check_track_takes(draft, target, kind)?;
                let start = check_start(
                    edit.start
                        .unwrap_or(source.start_beat + source.length_beats),
                )?;
                let name = edit.name.clone().unwrap_or(source.name);
                let copy = draft
                    .project
                    .add_clip(
                        TrackId(target),
                        name,
                        start,
                        source.length_beats,
                        source.kind,
                    )
                    .ok_or_else(|| no_track(target))?;
                if let Some(clip) = draft.project.clip_mut(TrackId(target), copy) {
                    // New clips have a minimum length that the source may be below.
                    clip.length_beats = source.length_beats;
                    clip.loop_length_beats = source.loop_length_beats;
                    clip.cut_beats = source.cut_beats;
                    clip.color = source.color;
                }
                let (from, at) = before
                    .track_of_clip(clip_id)
                    .and_then(|t| Some((t.id, before.clip(t.id, clip_id)?.start_beat)))
                    .unwrap_or((track_id, source.start_beat));
                copied.push((
                    from,
                    at,
                    source.length_beats,
                    TrackId(target),
                    start,
                ));
                new.push(copy);
                placed.push(copy);
            }
            ClipAction::Set => {
                set_clip(clip, edit)?;
                if edit.start.is_some() || edit.length.is_some() || edit.track.is_some() {
                    placed.push(clip_id);
                }
                if target != track_id.0 {
                    let clip = clip.clone();
                    check_track_takes(draft, target, kind)?;
                    draft.project.remove_clip(track_id, clip_id);
                    draft.track(target)?.clips.push(clip);
                }
            }
        }
    }
    check_overlaps(&draft.project, &placed)?;

    let moved: Vec<(TrackId, ClipId)> = placed
        .iter()
        .filter_map(|id| Some((draft.project.track_of_clip(*id)?.id, *id)))
        .collect();
    draft.project.carry_clip_automation(&before, &moved);
    for (from, at, length, to, start) in copied {
        let sections = before.extract_track_automation(from, at, at + length);
        draft
            .project
            .paste_track_automation(to, start, length, &sections);
    }
    Ok(new)
}

fn set_clip(clip: &mut Clip, edit: &ClipEdit) -> Result<(), ToolError> {
    if let Some(name) = &edit.name {
        clip.name = name.clone();
    }
    if let Some(start) = edit.start {
        clip.start_beat = check_start(start)?;
    }
    if let Some(length) = edit.loop_length {
        midi_mut(clip).map_err(|_| "Only MIDI clips can change `loop_length`.")?;
        clip.loop_length_beats = length.max(MIN_LENGTH_BEATS);
        clip.set_cut(clip.cut_beats);
    }
    if let Some(length) = edit.length {
        clip.length_beats = length.max(MIN_LENGTH_BEATS);
    }
    if edit.db.is_some() || edit.transpose.is_some() {
        let ClipKind::Audio(audio) = &mut clip.kind else {
            return Err("`db` and `transpose` are for audio clips; use notes_transform.".into());
        };
        if let Some(db) = edit.db {
            audio.gain = db_to_clip_gain(db);
        }
        if let Some(semitones) = edit.transpose {
            audio.transpose_semitones = sanitize_transpose_semitones(semitones);
        }
    }
    Ok(())
}

impl<H: DawHost> DawApp<H> {
    pub(super) fn clip_get(&self, args: &ClipGet) -> ToolResult {
        let id = ClipId(args.clip);
        let track = self
            .project
            .track_of_clip(id)
            .ok_or_else(|| no_clip(args.clip))?;
        let clip = self
            .project
            .clip(track.id, id)
            .ok_or_else(|| no_clip(args.clip))?;
        let mut out = clip_json(clip);
        out["track"] = json!(track.id.0);
        let ClipKind::Midi(midi) = &clip.kind else {
            return Ok(out);
        };

        let range = NoteRange::new(clip, args.from, args.to);
        let mut notes: Vec<&MidiNote> = midi.notes.iter().filter(|n| range.contains(n)).collect();
        notes.sort_by(|a, b| {
            let by_start = a.start_beat.total_cmp(&b.start_beat);
            by_start.then(a.pitch.cmp(&b.pitch))
        });
        let mut points = 0;
        let page = notes.iter().take(NOTES_PAGE).take_while(|n| {
            let fits_any = points == 0;
            points += expression_points(n);
            fits_any || points <= EXPRESSION_PAGE
        });
        let page = page.count();
        if page < notes.len() {
            // Between notes that start together, a call that goes on there would repeat some.
            let start = |i: usize| notes[i].start_beat - range.offset;
            let splits = |&i: &usize| start(i - 1) < rounded(start(i)) - EPS;
            let next = (1..=page).rev().find(splits);
            if let Some(next) = next.or_else(|| (page + 1..notes.len()).find(splits)) {
                out["next_from"] = num(start(next));
                notes.truncate(next);
            }
        }
        out["notes"] = notes
            .iter()
            .map(|n| {
                let mut note = vec![
                    json!(n.pitch),
                    num(n.start_beat - range.offset),
                    num(n.duration_beats),
                    json!(n.velocity),
                ];
                if n.probability < 1.0 {
                    note.push(num(n.probability as f64));
                }
                note.extend(expression_json(n));
                Value::Array(note)
            })
            .collect();
        Ok(out)
    }

    pub(super) fn clip_edit(&mut self, edits: &[ClipEdit], cx: &mut Context<Self>) -> ToolResult {
        let label = match edits {
            [only] => match only.action {
                ClipAction::Add => "Add Clip",
                ClipAction::Delete => "Delete Clip",
                ClipAction::Duplicate => "Duplicate Clip",
                ClipAction::Split => "Split Clip",
                ClipAction::Set => "Change Clip",
            },
            _ => "Edit Clips",
        };
        let new = self.edit_project(label, cx, |draft| edit_clips(draft, edits))?;
        Ok(self.new_clips_json(&new))
    }

    fn new_clips_json(&self, new: &[ClipId]) -> Value {
        let clips = new.iter().filter_map(|id| {
            let track = self.project.track_of_clip(*id)?;
            let clip = self.project.clip(track.id, *id)?;
            Some(json!({
                "id": id.0,
                "start": num(clip.start_beat),
                "length": num(clip.length_beats),
            }))
        });
        json!({ "new": clips.collect::<Value>() })
    }

    pub(super) fn audio_import(
        &mut self,
        args: AudioImport,
        cx: &mut Context<Self>,
    ) -> Task<ToolResult> {
        let path = PathBuf::from(&args.path);
        let cached = self.project.find_cached_audio_buffer(&path);
        cx.spawn(async move |this, cx| {
            if !path.is_absolute() || !is_audio_file(&path) {
                return Err("`path` must be the absolute path of an audio file.".into());
            }
            let buffer = match cached {
                Some(buffer) => buffer,
                None => {
                    let path = path.clone();
                    let load = async move { load_audio_file(&path) };
                    Arc::new(cx.background_executor().spawn(load).await?)
                }
            };
            Self::wait_until_editable(&this, cx).await?;
            let import = |app: &mut Self, cx: &mut Context<Self>| {
                let new = app.edit_project("Import Audio", cx, |draft| {
                    check_track_takes(draft, args.track, TrackKind::Audio)?;
                    let start = check_start(args.start)?;
                    let length = buffer.duration_secs() * draft.project.bpm / 60.0;
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let file = draft.project.audio_files.add(path.clone(), &buffer);
                    let audio = AudioClip::new(buffer, name.to_string(), Some(file));
                    let track_id = TrackId(args.track);
                    let id = draft
                        .project
                        .add_clip(track_id, name, start, length, ClipKind::Audio(audio))
                        .ok_or_else(|| no_track(args.track))?;
                    check_overlaps(&draft.project, &[id])?;
                    draft.focus = FocusTarget::Track { track_id };
                    Ok(id)
                })?;
                Ok(app.new_clips_json(&[new]))
            };
            this.update(cx, import).map_err(|e| e.to_string())?
        })
    }

    pub(super) fn notes_write(&mut self, args: &NotesWrite, cx: &mut Context<Self>) -> ToolResult {
        let label = if args.replace {
            "Replace Notes"
        } else {
            "Add Notes"
        };
        let count = self.edit_project(label, cx, |draft| {
            let (_, clip) = draft.clip(args.clip)?;
            let range = NoteRange::new(clip, args.from, args.to);
            let length = clip.loop_length_beats;
            let midi = midi_mut(clip)?;
            if let Some(note) = args.notes.iter().map(|n| &n.0).find(|n| n.start_beat >= length - EPS) {
                return Err(format!(
                    "A note starts at beat {}, but the clip ends at {}. Make room first with \
                     clip_edit set, giving both `length` and `loop_length`.",
                    num(note.start_beat),
                    num(length)
                )
                .into());
            }
            let mut removed = Vec::new();
            if args.replace {
                let notes = midi.notes.iter().enumerate();
                removed.extend(notes.filter(|(_, n)| range.contains(n)).map(|(i, _)| i));
                midi.notes.retain(|n| !range.contains(n));
            }
            midi.notes
                .make_mut()
                .extend(args.notes.iter().map(|Note(note)| MidiNote {
                    start_beat: note.start_beat + range.offset,
                    duration_beats: note.duration_beats.max(MIN_LENGTH_BEATS),
                    ..note.clone()
                }));
            let count = midi.notes.len();
            draft.edited_notes = Some((ClipId(args.clip), removed));
            Ok(count)
        })?;
        Ok(json!({ "notes": count }))
    }

    pub(super) fn notes_transform(
        &mut self,
        args: &NotesTransform,
        cx: &mut Context<Self>,
    ) -> ToolResult {
        let changed = self.edit_project("Change Notes", cx, |draft| {
            let (_, clip) = draft.clip(args.clip)?;
            let range = NoteRange::new(clip, args.from, args.to);
            let last_start = clip.loop_length_beats - MIN_LENGTH_BEATS;
            let mut changed = 0;
            for note in midi_mut(clip)?.notes.make_mut() {
                let picked = args.pitches.is_empty() || args.pitches.contains(&note.pitch);
                if !picked || !range.contains(note) {
                    continue;
                }
                changed += 1;
                let mut start = note.start_beat - range.offset;
                if let Some(grid) = args.quantize.filter(|g| *g > 0.0) {
                    let last_line = (last_start / grid).floor() * grid;
                    start = ((start / grid).round() * grid).min(last_line.max(0.0));
                }
                start += args.shift.unwrap_or(0.0);
                if !(0.0..=last_start + MIN_LENGTH_BEATS - EPS).contains(&start) {
                    return Err("This would move notes outside the clip.".into());
                }
                let pitch = note.pitch as i32 + args.transpose.unwrap_or(0);
                note.pitch = u8::try_from(pitch)
                    .ok()
                    .filter(|p| *p <= 127)
                    .ok_or("This would move notes outside the pitch range 0-127.")?;
                note.start_beat = start + range.offset;
                let length = note.duration_beats * args.length_scale.unwrap_or(1.0);
                note.stretch_to(length.max(MIN_LENGTH_BEATS));
                let velocity = note.velocity as f64 * args.velocity_scale.unwrap_or(1.0);
                note.velocity = velocity.round().clamp(1.0, 127.0) as u8;
            }
            if changed == 0 {
                return Err("No notes match; nothing was changed.".into());
            }
            draft.edited_notes = Some((ClipId(args.clip), Vec::new()));
            Ok(changed)
        })?;
        Ok(json!({ "changed": changed }))
    }

    pub(super) fn automation_write(
        &mut self,
        args: &AutomationWrite,
        cx: &mut Context<Self>,
    ) -> ToolResult {
        let track_id = TrackId(args.track);
        let lane = self.automation_lane_for(args)?;
        let target = lane.target;
        let points = self.edit_project("Automation", cx, |draft| {
            draft.focus = FocusTarget::Track { track_id };
            let track = draft.track(args.track)?;
            if args.clear {
                track.automation.retain(|l| l.target != target);
            }
            if args.points.is_empty() && args.from.is_none() && args.to.is_none() {
                if args.clear {
                    return Ok(0);
                }
                return Err("Give `points`, a range to empty, or `clear`.".into());
            }

            let mut points: Vec<AutomationPoint> = args
                .points
                .iter()
                .map(|p| AutomationPoint {
                    beat: p.beat,
                    value: normalize(target, p.value),
                    curve: p.curve,
                })
                .collect();
            points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
            // Without new points, an open end reaches as far as the existing envelope.
            let existing = track.automation_lane(target).and_then(|l| l.points.last());
            let last = points.last().or(existing).map_or(0.0, |p| p.beat);
            let from = args.from.unwrap_or(points.first().map_or(0.0, |p| p.beat));
            let to = args.to.unwrap_or(last.max(from));
            let outside = |p: &AutomationPoint| p.beat < from - EPS || p.beat > to + EPS;
            if to < from || points.iter().any(outside) {
                return Err("`from` must come before `to`, with all points between them.".into());
            }
            for point in &mut points {
                point.beat -= from;
            }

            if track.automation_lane(target).is_none() {
                track.automation.push(lane);
                track.automation_expanded = true;
            }
            let lane = track
                .automation_lane_mut(target)
                .ok_or("The automation lane could not be created.")?;
            lane.overwrite_range(from, to - from, &points);
            Ok(lane.points.len())
        })?;
        Ok(json!({ "points": points }))
    }

    /// An empty lane for what `args` wants to automate.
    fn automation_lane_for(&self, args: &AutomationWrite) -> Result<AutomationLane, ToolError> {
        let track = self
            .project
            .track(TrackId(args.track))
            .ok_or_else(|| no_track(args.track))?;
        let mixer = match args.target {
            AutomationOf::Volume => MixerParam::Volume,
            AutomationOf::Pan => MixerParam::Pan,
            AutomationOf::Mute if track.kind == TrackKind::Master => {
                return Err("The master track has no mute.".into());
            }
            AutomationOf::Mute => MixerParam::Mute,
            AutomationOf::Send => {
                let to = TrackId(need(args.to_track, "to_track")?);
                if !track.sends.iter().any(|s| s.return_id == to) {
                    return Err(format!("Track {} has no send to {}.", args.track, to.0).into());
                }
                MixerParam::Send(to)
            }
            AutomationOf::Param => {
                let id = need(args.device, "device")?;
                let wanted: &ParamRef = need(args.param.as_ref(), "param")?;
                if !track.devices.iter().any(|d| d.id.0 == id) {
                    return Err(format!("Device {id} is not on track {}.", args.track).into());
                }
                let infos = self.live_device(id)?.parameters();
                let param = params::resolve(&infos, wanted)?;
                return Ok(AutomationLane::new(
                    AutomationTarget::Device {
                        device_id: DeviceId(id),
                        param_id: param.id,
                    },
                    param.name.clone(),
                    param.value_kind(),
                    param.value_normalized as f32,
                ));
            }
        };
        Ok(AutomationLane::new(
            AutomationTarget::Mixer(mixer),
            mixer_param_label(&self.project, mixer),
            mixer.value_kind(),
            mixer.current_normalized(track),
        ))
    }
}

/// Lane value for a value in the unit agents use (dB, pan position, on/off, or 0-1).
fn normalize(target: AutomationTarget, value: f32) -> f32 {
    match target {
        AutomationTarget::Mixer(param @ (MixerParam::Volume | MixerParam::Send(_))) => {
            param.normalize(db_to_clip_gain(value))
        }
        AutomationTarget::Mixer(param) => param.normalize(value),
        AutomationTarget::Device { .. } => value.clamp(0.0, 1.0),
    }
}
