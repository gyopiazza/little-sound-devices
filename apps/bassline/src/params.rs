//! Host parameters. Everything the Generator does is stored once per pattern,
//! so the host can automate the Pattern choice and any setting of any pattern.

use std::sync::Arc;

use nice_plug::prelude::*;
use parking_lot::Mutex;

use crate::engine::{Config, DEFAULT_RATE, Mode, RATES, note_name, parse_note};
use crate::line::{
    Edits, Lane, MAX_MINORNESS, MAX_RANGE, MAX_SHIFT, MAX_STEPS, MIN_STEPS, Settings, Shape,
};
use crate::session::DEFAULT_BPM;
use crate::sources::{Beat, SOURCE_COUNT};

pub const PATTERN_COUNT: usize = 8;
pub const MAX_OCTAVE: i32 = 2;
const DEFAULT_ROOT: i32 = 36;
const ROOT_RANGE: (i32, i32) = (12, 84);
/// Shuffle at which both steps of a pair are equal.
const STRAIGHT: i32 = 50;

#[derive(Params)]
pub struct BasslineParams {
    #[id = "enabled"]
    pub enabled: BoolParam,
    #[id = "pattern"]
    pub pattern: IntParam,
    #[id = "mode"]
    pub mode: IntParam,
    #[id = "midi_pitch"]
    pub midi_pitch: BoolParam,
    #[id = "midi_velocity"]
    pub midi_velocity: BoolParam,
    #[id = "octave"]
    pub octave: IntParam,
    #[id = "tempo"]
    pub tempo: FloatParam,
    #[nested(array, group = "Pattern")]
    pub patterns: [PatternParams; PATTERN_COUNT],
}

#[derive(Params)]
pub struct PatternParams {
    #[id = "root"]
    pub root: IntParam,
    #[id = "steps"]
    pub steps: IntParam,
    #[id = "shift"]
    pub shift: IntParam,
    #[id = "rate"]
    pub rate: IntParam,
    #[id = "shuffle"]
    pub shuffle: IntParam,
    #[nested(id_prefix = "on", group = "OnBeat")]
    pub on: LaneParams,
    #[nested(id_prefix = "off", group = "OffBeat")]
    pub off: LaneParams,
    #[id = "range"]
    pub range: IntParam,
    #[id = "minorness"]
    pub minorness: IntParam,

    /// Notes changed by hand in the note display.
    #[persist = "edits"]
    pub edits: Mutex<Edits>,
}

#[derive(Params)]
pub struct LaneParams {
    #[id = "bank"]
    pub bank_b: BoolParam,
    #[id = "source"]
    pub source: IntParam,
    #[id = "velocity"]
    pub velocity: FloatParam,
    #[id = "length"]
    pub length: FloatParam,
    #[id = "variator"]
    pub variator: IntParam,
    #[id = "amount"]
    pub amount: FloatParam,
}

impl Default for BasslineParams {
    fn default() -> Self {
        Self {
            enabled: BoolParam::new("On", true),
            pattern: IntParam::new("Pattern", 1, linear(1, PATTERN_COUNT as i32)),
            mode: IntParam::new("Playback Mode", 0, linear(0, Mode::ALL.len() as i32 - 1))
                .with_value_to_string(Arc::new(|v| Mode::from_index(v).label().to_string()))
                .with_string_to_value(Arc::new(|text| {
                    let is_mode = |mode: &Mode| mode.label().eq_ignore_ascii_case(text.trim());
                    Mode::ALL.iter().position(is_mode).map(|i| i as i32)
                })),
            midi_pitch: BoolParam::new("MIDI Pitch", false),
            midi_velocity: BoolParam::new("MIDI Velocity", false),
            octave: IntParam::new("Octave", 0, linear(-MAX_OCTAVE, MAX_OCTAVE))
                .with_value_to_string(Arc::new(signed)),
            tempo: FloatParam::new(
                "BPM",
                DEFAULT_BPM,
                FloatRange::Linear {
                    min: 40.0,
                    max: 240.0,
                },
            )
            .with_step_size(1.0)
            .with_value_to_string(formatters::v2s_f32_rounded(0)),
            patterns: std::array::from_fn(|index| PatternParams::new(index + 1)),
        }
    }
}

impl PatternParams {
    fn new(number: usize) -> Self {
        let name = |name: &str| format!("P{number} {name}");
        Self {
            root: IntParam::new(
                name("Root Note"),
                DEFAULT_ROOT,
                linear(ROOT_RANGE.0, ROOT_RANGE.1),
            )
            .with_value_to_string(Arc::new(|key| note_name(key.clamp(0, 127) as u8)))
            .with_string_to_value(Arc::new(parse_note)),
            steps: IntParam::new(
                name("Steps"),
                32,
                linear(MIN_STEPS as i32, MAX_STEPS as i32),
            ),
            shift: IntParam::new(name("Shift"), 0, linear(-MAX_SHIFT, MAX_SHIFT))
                .with_value_to_string(Arc::new(signed)),
            rate: IntParam::new(
                name("Rate"),
                DEFAULT_RATE,
                linear(0, RATES.len() as i32 - 1),
            )
            .with_value_to_string(Arc::new(|index| rate(index).0.to_string()))
            .with_string_to_value(Arc::new(|text| {
                let is_rate = |rate: &(&str, f64)| rate.0.eq_ignore_ascii_case(text.trim());
                RATES.iter().position(is_rate).map(|i| i as i32)
            })),
            shuffle: IntParam::new(name("Shuffle"), STRAIGHT, linear(STRAIGHT, 75))
                .with_value_to_string(Arc::new(|percent| {
                    if percent <= STRAIGHT {
                        "Off".to_string()
                    } else {
                        format!("{percent}%")
                    }
                }))
                .with_string_to_value(Arc::new(|text| {
                    if text.trim().eq_ignore_ascii_case("off") {
                        Some(STRAIGHT)
                    } else {
                        text.trim().trim_end_matches('%').trim().parse().ok()
                    }
                })),
            on: LaneParams::new(&name("OnBeat"), 26),
            off: LaneParams::new(&name("OffBeat"), 20),
            range: IntParam::new(name("Note Range"), 0, linear(-MAX_RANGE, MAX_RANGE))
                .with_value_to_string(Arc::new(signed)),
            minorness: IntParam::new(name("Minorness"), 2, linear(0, MAX_MINORNESS))
                .with_value_to_string(Arc::new(|value| {
                    if value == 0 {
                        "Off".to_string()
                    } else {
                        value.to_string()
                    }
                }))
                .with_string_to_value(Arc::new(|text| {
                    if text.trim().eq_ignore_ascii_case("off") {
                        Some(0)
                    } else {
                        text.trim().parse().ok()
                    }
                })),
            edits: Mutex::new(Edits::default()),
        }
    }

    pub fn lane(&self, beat: Beat) -> &LaneParams {
        match beat {
            Beat::On => &self.on,
            Beat::Off => &self.off,
        }
    }

    pub fn settings(&self) -> Settings {
        Settings {
            steps: self.steps.value().max(0) as usize,
            shift: self.shift.value(),
            on: self.on.lane(),
            off: self.off.lane(),
            range: self.range.value(),
            minorness: self.minorness.value(),
        }
    }
}

impl LaneParams {
    fn new(prefix: &str, source: i32) -> Self {
        let name = |name: &str| format!("{prefix} {name}");
        Self {
            bank_b: BoolParam::new(name("Bank"), false)
                .with_value_to_string(Arc::new(|b| if b { "B" } else { "A" }.to_string()))
                .with_string_to_value(Arc::new(|text| {
                    match text.trim().to_ascii_uppercase().as_str() {
                        "A" => Some(false),
                        "B" => Some(true),
                        _ => None,
                    }
                })),
            source: IntParam::new(name("Source"), source, linear(1, SOURCE_COUNT as i32)),
            velocity: percent(name("Velocity"), 0.8, 0.0).with_value_to_string(Arc::new(|v| {
                if v <= 0.0 {
                    "Off".to_string()
                } else {
                    format!("{:.0}%", v * 100.0)
                }
            })),
            length: percent(name("Note Length"), 0.0, -1.0)
                .with_value_to_string(Arc::new(signed_percent)),
            variator: IntParam::new(name("Variator"), 0, linear(0, Shape::COUNT - 1))
                .with_value_to_string(Arc::new(|index| Shape::from_index(index).label()))
                .with_string_to_value(Arc::new(|text| {
                    (0..Shape::COUNT).find(|&index| {
                        Shape::from_index(index)
                            .label()
                            .eq_ignore_ascii_case(text.trim())
                    })
                })),
            amount: percent(name("Variator Amount"), 0.0, -1.0)
                .with_value_to_string(Arc::new(signed_percent)),
        }
    }

    pub fn lane(&self) -> Lane {
        Lane {
            bank_b: self.bank_b.value(),
            source: (self.source.value() - 1).max(0) as usize,
            velocity: self.velocity.value(),
            length: self.length.value(),
            shape: Shape::from_index(self.variator.value()),
            amount: self.amount.value(),
        }
    }
}

impl BasslineParams {
    pub fn selected_index(&self) -> usize {
        (self.pattern.value().clamp(1, PATTERN_COUNT as i32) - 1) as usize
    }

    pub fn selected(&self) -> &PatternParams {
        &self.patterns[self.selected_index()]
    }

    pub fn config(&self) -> Config {
        let pattern = self.selected();
        Config {
            enabled: self.enabled.value(),
            mode: Mode::from_index(self.mode.value()),
            midi_pitch: self.midi_pitch.value(),
            midi_velocity: self.midi_velocity.value(),
            octave: self.octave.value(),
            root: pattern.root.value().clamp(0, 127) as u8,
            step_beats: rate(pattern.rate.value()).1,
            shuffle: f64::from(pattern.shuffle.value()) / 100.0,
        }
    }

    /// Bits of every host parameter the picture can show, which leaves out the
    /// patterns that are not selected. Adding a parameter without mixing it
    /// here fails `every_host_param_moves_the_picture_key`.
    pub(crate) fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325;
        for bits in [
            bits(&self.enabled),
            bits(&self.pattern),
            bits(&self.mode),
            bits(&self.midi_pitch),
            bits(&self.midi_velocity),
            bits(&self.octave),
            bits(&self.tempo),
        ] {
            hash = mix(hash, bits);
        }
        let pattern = self.selected();
        for bits in [
            bits(&pattern.root),
            bits(&pattern.steps),
            bits(&pattern.shift),
            bits(&pattern.rate),
            bits(&pattern.shuffle),
            bits(&pattern.range),
            bits(&pattern.minorness),
        ] {
            hash = mix(hash, bits);
        }
        for lane in [&pattern.on, &pattern.off] {
            for bits in [
                bits(&lane.bank_b),
                bits(&lane.source),
                bits(&lane.velocity),
                bits(&lane.length),
                bits(&lane.variator),
                bits(&lane.amount),
            ] {
                hash = mix(hash, bits);
            }
        }
        hash
    }
}

fn rate(index: i32) -> (&'static str, f64) {
    RATES[(index.max(0) as usize).min(RATES.len() - 1)]
}

fn linear(min: i32, max: i32) -> IntRange {
    IntRange::Linear { min, max }
}

fn signed(value: i32) -> String {
    if value == 0 {
        "0".to_string()
    } else {
        format!("{value:+}")
    }
}

fn signed_percent(value: f32) -> String {
    match (value * 100.0).round() as i32 {
        0 => "0%".to_string(),
        percent => format!("{percent:+}%"),
    }
}

/// A ratio up to 1, shown and typed in percent.
fn percent(name: String, default: f32, min: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min, max: 1.0 })
        .with_step_size(0.01)
        .with_string_to_value(Arc::new(|text| {
            if text.trim().eq_ignore_ascii_case("off") {
                return Some(0.0);
            }
            let number = text.trim().trim_end_matches('%').trim();
            number.parse::<f32>().ok().map(|percent| percent / 100.0)
        }))
}

pub(crate) fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}

fn bits(param: &impl Param) -> u64 {
    u64::from(param.modulated_normalized_value().to_bits())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::line::Line;

    #[test]
    fn every_host_param_moves_the_picture_key() {
        let params = BasslineParams::default();
        let map = params.param_map();
        let ids: HashSet<&str> = map.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(ids.len(), map.len(), "parameter ids repeat");

        for (id, ptr, _) in &map {
            let pattern: usize = id
                .rsplit_once('_')
                .and_then(|(_, suffix)| suffix.parse().ok())
                .unwrap_or(1);
            let select = params.pattern.preview_normalized(pattern as i32);
            let pattern_ptr = params.pattern.as_ptr();
            unsafe { pattern_ptr._internal_set_normalized_value(select) };
            let base = params.fingerprint();
            let current = unsafe { ptr.modulated_normalized_value() };
            let target = if current < 0.5 { 1.0 } else { 0.0 };
            assert!(unsafe { ptr._internal_set_normalized_value(target) });
            assert_ne!(
                params.fingerprint(),
                base,
                "{id} is missing from the picture key"
            );
            unsafe { ptr._internal_set_normalized_value(current) };
        }
    }

    #[test]
    fn shown_values_can_be_typed_back() {
        let params = BasslineParams::default();
        for (id, ptr, _) in params.param_map() {
            for step in 0..=20 {
                let normalized = step as f32 / 20.0;
                unsafe {
                    let plain = ptr.preview_normalized(ptr.preview_plain(normalized));
                    let text = ptr.normalized_value_to_string(plain, true);
                    let back = ptr.string_to_normalized_value(&text);
                    let back = back.unwrap_or_else(|| panic!("{id} does not read {text:?}"));
                    assert!((back - plain).abs() < 0.01, "{id}: {text:?}");
                }
            }
        }
    }

    #[test]
    fn edits_are_saved_with_their_own_pattern() {
        let saved = BasslineParams::default();
        let settings = saved.patterns[2].settings();
        let line = Line::resolve(&settings, &Edits::default());
        let edits = Edits {
            pitch: Some(line.capture_pitch(&settings)),
            rhythm: None,
        };
        *saved.patterns[2].edits.lock() = edits;
        let loaded = BasslineParams::default();
        loaded.deserialize_fields(&saved.serialize_fields());
        for (index, pattern) in loaded.patterns.iter().enumerate() {
            let expected = if index == 2 { edits } else { Edits::default() };
            assert_eq!(*pattern.edits.lock(), expected);
        }
    }

    #[test]
    fn the_default_pattern_has_both_kinds_of_notes() {
        let pattern = &BasslineParams::default().patterns[0];
        let line = Line::resolve(&pattern.settings(), &Edits::default());
        for beat in [Beat::On, Beat::Off] {
            assert!(line.cells().iter().any(|c| c.on && c.beat == beat));
        }
    }
}
