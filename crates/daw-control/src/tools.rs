//! Everything an agent can do. Adding a tool means adding its arguments and one entry to the
//! table at the end; the MCP listing, argument checking, and [`Command`] all follow from it.
//!
//! Doc comments on arguments are sent to the agent, so they are written for it and kept short.

use std::borrow::Cow;

use daw_core::{ExpressionKind, ExpressionPoint, MidiNote};
use schemars::{JsonSchema, Schema, SchemaGenerator, generate::SchemaSettings, json_schema};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::limits::{
    DEFAULT_RENDER_SECS, MAX_EDITS, MAX_NOTES_WRITTEN, MAX_PITCHES, MAX_POINTS_WRITTEN,
    MAX_RENDER_SECS, MAX_SEARCH_PAGE, SEARCH_PAGE,
};
use crate::wire::ToolError;

// -----------------------------------------------------------------------------
// Shared argument types
// -----------------------------------------------------------------------------

/// A list whose allowed size is both announced to the agent and enforced.
#[derive(Debug)]
pub struct Batch<T, const MIN: usize, const MAX: usize>(Vec<T>);

impl<T, const MIN: usize, const MAX: usize> std::ops::Deref for Batch<T, MIN, MAX> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

/// Only a list that may be empty can be left out.
impl<T, const MAX: usize> Default for Batch<T, 0, MAX> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>, const MIN: usize, const MAX: usize> Deserialize<'de>
    for Batch<T, MIN, MAX>
{
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let items = Vec::<T>::deserialize(deserializer)?;
        if (MIN..=MAX).contains(&items.len()) {
            return Ok(Self(items));
        }
        Err(serde::de::Error::custom(format!(
            "got a list of {}, but one call takes {MIN} to {MAX}",
            items.len()
        )))
    }
}

impl<T: JsonSchema, const MIN: usize, const MAX: usize> JsonSchema for Batch<T, MIN, MAX> {
    fn schema_name() -> Cow<'static, str> {
        format!("{}Batch", T::schema_name()).into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "array",
            "items": generator.subschema_for::<T>(),
            "maxItems": MAX,
        })
    }
}

/// `[pitch, start, length, velocity?, probability?, {expression}?]`, the compact form notes travel
/// in. The expression may also come right after the length or the velocity.
#[derive(Debug, Clone, PartialEq)]
pub struct Note(pub MidiNote);

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "a note has numbers and then perhaps {pitch_bend, slide, pressure, \
                 release_velocity}, with up to 512 points [beat, value] each"
)]
enum NoteItem {
    Number(f64),
    Expression(Expression),
}

/// With beats from the start of the note.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Expression {
    pitch_bend: Batch<ExpressionPoint, 0, MAX_POINTS_WRITTEN>,
    slide: Batch<ExpressionPoint, 0, MAX_POINTS_WRITTEN>,
    pressure: Batch<ExpressionPoint, 0, MAX_POINTS_WRITTEN>,
    release_velocity: Option<u8>,
}

impl Expression {
    fn give_to(self, note: &mut MidiNote) -> Result<(), &'static str> {
        note.release_velocity = self.release_velocity.unwrap_or(note.release_velocity);
        let envelopes = [
            (ExpressionKind::PitchBend, self.pitch_bend),
            (ExpressionKind::Slide, self.slide),
            (ExpressionKind::Pressure, self.pressure),
        ];
        let is_valid = |(kind, points): &(ExpressionKind, Batch<ExpressionPoint, 0, _>)| {
            points.iter().all(|p| p.value == kind.clamp(p.value))
        };
        if note.release_velocity > 127 || !envelopes.iter().all(is_valid) {
            return Err("pitch_bend must be -48 to 48, slide and pressure 0-1, \
                        release_velocity 0-127");
        }
        note.edit_expression(|expression| {
            for (kind, points) in envelopes {
                expression.set_points(kind, points.0);
            }
        });
        Ok(())
    }
}

impl<'de> Deserialize<'de> for Note {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut v = Vec::new();
        let mut expression = None;
        for item in Vec::<NoteItem>::deserialize(deserializer)? {
            match item {
                NoteItem::Number(number) if expression.is_none() => v.push(number),
                NoteItem::Expression(last) if expression.is_none() => expression = Some(last),
                _ => return Err(D::Error::custom("the expression of a note comes last")),
            }
        }
        if !(3..=5).contains(&v.len()) {
            return Err(D::Error::custom(
                "a note is [pitch, start, length, velocity?, probability?, {expression}?]",
            ));
        }
        let mut note = MidiNote { start_beat: v[1], duration_beats: v[2], ..Default::default() };
        let velocity = v.get(3).copied().unwrap_or(note.velocity.into());
        let probability = v.get(4).copied().unwrap_or(1.0);
        if !(0.0..=127.0).contains(&v[0]) || !(1.0..=127.0).contains(&velocity) {
            return Err(D::Error::custom("pitch must be 0-127 and velocity 1-127"));
        }
        if v[1] < 0.0 || v[2] <= 0.0 || !(0.0..=1.0).contains(&probability) {
            return Err(D::Error::custom(
                "start must be 0 or more, length above 0, probability 0-1",
            ));
        }
        note.pitch = v[0].round() as u8;
        note.velocity = velocity.round() as u8;
        note.probability = probability as f32;
        if let Some(expression) = expression {
            expression.give_to(&mut note).map_err(D::Error::custom)?;
        }
        Ok(Self(note))
    }
}

impl JsonSchema for Note {
    fn schema_name() -> Cow<'static, str> {
        "Note".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "array",
            "items": { "type": ["number", "object"] },
            "minItems": 3,
            "maxItems": 6,
        })
    }
}

/// `[beat, value, curve?]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub beat: f64,
    pub value: f32,
    pub curve: f32,
}

impl<'de> Deserialize<'de> for Point {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = Vec::<f64>::deserialize(deserializer)?;
        if !(2..=3).contains(&v.len()) || v[0] < 0.0 {
            return Err(D::Error::custom(
                "a point is [beat, value, curve?] with beat 0 or more",
            ));
        }
        Ok(Self {
            beat: v[0],
            value: v[1] as f32,
            curve: v.get(2).map_or(0.0, |c| c.clamp(-1.0, 1.0) as f32),
        })
    }
}

impl JsonSchema for Point {
    fn schema_name() -> Cow<'static, str> {
        "Point".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 3 })
    }
}

/// A plugin parameter by id or by name.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ParamRef {
    Id(u32),
    Name(String),
}

impl JsonSchema for ParamRef {
    fn schema_name() -> Cow<'static, str> {
        "ParamRef".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": ["integer", "string"] })
    }
}

// -----------------------------------------------------------------------------
// Project
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectGet {
    /// Track id: return its clips, devices, sends and automation instead of the overview.
    pub track: Option<u64>,
    /// Skip this many clips.
    #[serde(default)]
    pub offset: usize,
    /// Include automation points.
    #[serde(default)]
    pub points: bool,
    /// Only automation points at or after this beat.
    pub from: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackAction {
    Add,
    Duplicate,
    Delete,
    Rename,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NewTrackKind {
    Midi,
    Audio,
    Return,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackEdit {
    pub action: TrackAction,
    /// Track id (all actions except add).
    pub track: Option<u64>,
    /// For add.
    pub kind: Option<NewTrackKind>,
    /// For add and rename.
    pub name: Option<String>,
    /// New position for move, 0 = first. Returns are counted apart from the other tracks.
    pub index: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackEdits {
    pub edits: Batch<TrackEdit, 1, MAX_EDITS>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendChange {
    /// Return track id.
    pub to: u64,
    /// -60 or less is off, 0 is the maximum.
    pub db: f32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MixerChange {
    pub track: u64,
    /// 0 is unity, -60 or less is silent, about 3.5 is the maximum.
    pub db: Option<f32>,
    /// -1 left to 1 right.
    pub pan: Option<f32>,
    pub mute: Option<bool>,
    pub solo: Option<bool>,
    /// MIDI tracks: play the expression of notes, for instruments with MPE.
    pub mpe: Option<bool>,
    #[serde(default)]
    pub sends: Batch<SendChange, 0, MAX_EDITS>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MixerSet {
    pub changes: Batch<MixerChange, 1, MAX_EDITS>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Playback {
    Play,
    Stop,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Transport {
    pub playback: Option<Playback>,
    /// Move the playhead here (before playing).
    pub beat: Option<f64>,
    pub bpm: Option<f64>,
    pub loop_on: Option<bool>,
    pub loop_start: Option<f64>,
    pub loop_end: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistoryAction {
    List,
    Undo,
    Redo,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub action: HistoryAction,
    /// For list: skip this many undo steps.
    #[serde(default)]
    pub offset: usize,
}

// -----------------------------------------------------------------------------
// Clips
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipGet {
    /// A note at beat n is heard at start + n, less `cut` if the clip has one.
    pub clip: u64,
    /// Only notes starting at or after this beat in the clip.
    pub from: Option<f64>,
    /// Only notes starting before this beat in the clip.
    pub to: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClipAction {
    /// Create an empty MIDI clip.
    Add,
    Delete,
    Duplicate,
    Split,
    /// Change any of name, track, start, length, loop_length, db, transpose.
    Set,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipEdit {
    pub action: ClipAction,
    /// Clip id (all actions except add).
    pub clip: Option<u64>,
    /// Track id for add, or to put the clip or its duplicate on.
    pub track: Option<u64>,
    pub name: Option<String>,
    /// Position in the project; for split, where to cut. A duplicate defaults to right after.
    pub start: Option<f64>,
    /// Longer than the content repeats it.
    pub length: Option<f64>,
    /// Length of a MIDI clip's content; raise it with length to make room for more notes.
    pub loop_length: Option<f64>,
    /// Audio clip gain, up to 24.
    pub db: Option<f32>,
    /// Audio clip pitch in semitones, -48 to 48.
    pub transpose: Option<f32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipEdits {
    pub edits: Batch<ClipEdit, 1, MAX_EDITS>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioImport {
    /// Absolute path of an audio file on the user's computer.
    pub path: String,
    /// Audio track id.
    pub track: u64,
    pub start: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotesWrite {
    pub clip: u64,
    /// Each [pitch, start, length, velocity=100, probability=1]; start is in beats from the
    /// start of the clip, pitch 60 is middle C. On tracks with MPE, {pitch_bend, slide, pressure,
    /// release_velocity=64} may follow, with envelopes as [[beat from note start, value], ...]:
    /// pitch_bend in semitones, the others 0-1 (slide 0.5 is neutral).
    pub notes: Batch<Note, 0, MAX_NOTES_WRITTEN>,
    /// First remove the notes starting between from and to.
    #[serde(default)]
    pub replace: bool,
    /// Default: start of the clip.
    pub from: Option<f64>,
    /// Default: end of the clip.
    pub to: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotesTransform {
    pub clip: u64,
    /// Only notes starting at or after this beat in the clip.
    pub from: Option<f64>,
    /// Only notes starting before this beat in the clip.
    pub to: Option<f64>,
    /// Only these pitches.
    #[serde(default)]
    pub pitches: Batch<u8, 0, MAX_PITCHES>,
    /// Move start to this grid in beats, e.g. 0.25 for sixteenths.
    pub quantize: Option<f64>,
    /// Semitones.
    pub transpose: Option<i32>,
    /// Beats.
    pub shift: Option<f64>,
    /// Multiply lengths.
    pub length_scale: Option<f64>,
    /// Multiply velocities.
    pub velocity_scale: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutomationOf {
    Volume,
    Pan,
    Mute,
    Send,
    Param,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutomationWrite {
    pub track: u64,
    pub target: AutomationOf,
    /// Return track id, for send.
    pub to_track: Option<u64>,
    /// Device id, for param.
    pub device: Option<u64>,
    /// Parameter id or name, for param.
    pub param: Option<ParamRef>,
    /// Each [beat, value, curve=0]. Values: volume and send in dB, pan -1 to 1, mute 0 or 1,
    /// param 0 to 1. Curve -1 to 1 bends the line to the next point.
    pub points: Batch<Point, 0, MAX_POINTS_WRITTEN>,
    /// Replace existing points from here (default: first new point).
    pub from: Option<f64>,
    /// Replace existing points up to here (default: last new point).
    pub to: Option<f64>,
    /// Remove all automation of this target first.
    #[serde(default)]
    pub clear: bool,
}

// -----------------------------------------------------------------------------
// Plugins
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginType {
    Instrument,
    Effect,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginFind {
    /// Words from the plugin or vendor name.
    #[serde(default)]
    pub query: String,
    pub kind: Option<PluginType>,
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeviceAction {
    Add,
    Remove,
    Bypass,
    Enable,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceEdit {
    pub action: DeviceAction,
    /// Device id (all actions except add).
    pub device: Option<u64>,
    /// Track id, for add.
    pub track: Option<u64>,
    /// Plugin id from plugin_find, for add.
    pub plugin: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceEdits {
    pub edits: Batch<DeviceEdit, 1, MAX_EDITS>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamsInspect {
    pub device: u64,
    /// Skip this many groups.
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamsFind {
    pub device: u64,
    /// Words from the parameter or group name; empty matches all.
    #[serde(default)]
    pub query: String,
    /// Exact group name from params_inspect.
    pub group: Option<String>,
    /// Only parameters that are not at their default.
    #[serde(default)]
    pub changed: bool,
    #[schemars(description = format!("Default {SEARCH_PAGE}, at most {MAX_SEARCH_PAGE}."))]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamValue {
    /// Parameter id or exact name.
    pub param: ParamRef,
    /// 0 to 1 across the parameter's range.
    pub value: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamsSet {
    pub device: u64,
    pub changes: Batch<ParamValue, 1, MAX_EDITS>,
}

// -----------------------------------------------------------------------------
// Listening
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderAnalyze {
    /// Track id to hear alone (through its devices, sends, any track it plays into, and the master).
    /// Default: the full mix.
    pub track: Option<u64>,
    #[serde(default)]
    pub from: f64,
    #[schemars(description = format!(
        "Default: end of the project, or {DEFAULT_RENDER_SECS} seconds after from. At most \
         {MAX_RENDER_SECS} seconds."
    ))]
    pub to: Option<f64>,
}

// -----------------------------------------------------------------------------
// The table
// -----------------------------------------------------------------------------

/// How one tool is presented to the agent.
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub read_only: bool,
    pub schema: fn() -> Map<String, Value>,
}

macro_rules! tools {
    ($($variant:ident($args:ty) = $name:literal, $access:ident, $description:literal;)+) => {
        /// A checked call from an agent.
        #[derive(Debug)]
        pub enum Command {
            $($variant($args),)+
        }

        impl Command {
            pub fn parse(tool: &str, arguments: Value) -> Result<Self, ToolError> {
                match tool {
                    $($name => serde_json::from_value(arguments)
                        .map(Self::$variant)
                        .map_err(|e| format!("Invalid arguments: {e}").into()),)+
                    _ => Err(format!("There is no tool named '{tool}'.").into()),
                }
            }

            pub fn is_read_only(&self) -> bool {
                match self {
                    $(Self::$variant(_) => tools!(@ $access),)+
                }
            }
        }

        pub const TOOLS: &[ToolSpec] = &[
            $(ToolSpec {
                name: $name,
                description: $description,
                read_only: tools!(@ $access),
                schema: compact_schema::<$args>,
            },)+
        ];
    };
    (@ reads) => { true };
    (@ edits) => { false };
}

tools! {
    ProjectGet(ProjectGet) = "project_get", reads,
        "Overview of the project: tempo, loop, one line per track. With track: details of that track.";
    TrackEdit(TrackEdits) = "track_edit", edits,
        "Add, duplicate, delete, rename or move tracks. Returns new ids.";
    MixerSet(MixerSet) = "mixer_set", edits,
        "Set volume, pan, mute, solo, send levels and MPE. Omitted fields stay unchanged.";
    Transport(Transport) = "transport", edits,
        "Play, stop, move the playhead, or change tempo and loop. Returns the resulting state.";
    History(History) = "history", edits,
        "List, undo or redo project steps. The list also contains the user's own edits, so check it before undoing.";
    ClipGet(ClipGet) = "clip_get", reads,
        "A clip's properties and, for MIDI, its notes as in notes_write.";
    ClipEdit(ClipEdits) = "clip_edit", edits,
        "Add, delete, duplicate, split or change clips. Returns new ids.";
    AudioImport(AudioImport) = "audio_import", edits,
        "Place an audio file on an audio track as a new clip.";
    NotesWrite(NotesWrite) = "notes_write", edits,
        "Add notes to a MIDI clip, or replace a range. To delete notes, replace with an empty list.";
    NotesTransform(NotesTransform) = "notes_transform", edits,
        "Change existing notes of a MIDI clip: quantize, transpose, shift, scale length or velocity.";
    AutomationWrite(AutomationWrite) = "automation_write", edits,
        "Draw automation for a mixer control or plugin parameter, replacing points in the written range.";
    PluginFind(PluginFind) = "plugin_find", reads,
        "Search installed plugins. Returns ids for device_edit.";
    DeviceEdit(DeviceEdits) = "device_edit", edits,
        "Add, remove, bypass or enable plugins on tracks. New devices go last in the chain. Returns new ids.";
    ParamsInspect(ParamsInspect) = "params_inspect", reads,
        "What a plugin offers: all parameters if there are few, otherwise their groups to search with params_find.";
    ParamsFind(ParamsFind) = "params_find", reads,
        "Search a plugin's parameters, best match first. Values are 0-1; text is what the plugin displays.";
    ParamsSet(ParamsSet) = "params_set", edits,
        "Set plugin parameters. Returns the new values as the plugin displays them.";
    RenderAnalyze(RenderAnalyze) = "render_analyze", reads,
        "Render part of the project in the background and measure loudness, peaks, stereo width and spectrum.";
}

/// JSON schema without the parts that cost tokens and tell an agent nothing.
fn compact_schema<T: JsonSchema>() -> Map<String, Value> {
    let settings = SchemaSettings::draft2020_12().with(|s| {
        s.meta_schema = None;
        s.inline_subschemas = true;
    });
    let mut schema = settings
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    prune(&mut schema);
    match schema {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn prune(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|key, v| {
                !(matches!(key.as_str(), "title" | "format") && v.is_string())
                    && !(key == "default" && (v.is_null() || *v == false || *v == 0 || *v == ""))
            });
            // Optional fields are simply left out; no need to also offer null.
            if let Some(Value::Array(types)) = map.get_mut("type") {
                types.retain(|t| t != "null");
                if let [only] = types.as_slice() {
                    map["type"] = only.clone();
                }
            }
            if let Some(Value::Array(choices)) = map.get_mut("enum") {
                choices.retain(|c| !c.is_null());
            }
            if let Some(Value::Array(options)) = map.get_mut("anyOf") {
                options.retain(|o| o["type"] != "null");
                if let [Value::Object(only)] = options.as_slice() {
                    let only = only.clone();
                    map.remove("anyOf");
                    map.extend(only);
                }
            }
            map.values_mut().for_each(prune);
        }
        Value::Array(items) => items.iter_mut().for_each(prune),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn listing_all_tools_stays_affordable() {
        let listing: String = TOOLS
            .iter()
            .map(|t| {
                let schema = Value::Object((t.schema)()).to_string();
                assert!(
                    !schema.contains("null") && !schema.contains("$ref"),
                    "{schema}"
                );
                format!("{}{}{schema}", t.name, t.description)
            })
            .collect();
        // Every agent session pays for this text; about four characters make a token.
        assert!(
            listing.len() < 14_000,
            "tool listing is {} chars",
            listing.len()
        );
    }

    #[test]
    fn arguments_are_checked_with_helpful_errors() {
        let ok = Command::parse(
            "notes_write",
            json!({"clip": 4, "notes": [[60, 0, 1], [64.0, 1, 0.5, 90]]}),
        );
        let Ok(Command::NotesWrite(args)) = ok else {
            panic!("{ok:?}")
        };
        assert_eq!((args.notes[0].0.velocity, args.notes[1].0.velocity), (100, 90));

        let error = |tool, args| Command::parse(tool, args).unwrap_err().0;
        assert!(error("notes_write", json!({"clip": 4, "notes": [[200, 0, 1]]})).contains("0-127"));
        let bent = json!([60, 0, 1, { "pitch_bend": [[0, 60]] }]);
        assert!(error("notes_write", json!({"clip": 4, "notes": [bent]})).contains("-48 to 48"));
        assert!(
            error("mixer_set", json!({"changes": [{"track": 2, "volume": 1}]})).contains("`db`")
        );
        assert!(error("save", json!({})).contains("no tool named"));
    }
}
