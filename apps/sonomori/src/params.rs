//! Host parameters. The pattern generator reads these through [`gen_params`]
//! and does not depend on this module.

use std::sync::Arc;

use nice_plug::prelude::*;
use parking_lot::Mutex;

use crate::grooves;
use crate::json::{self, Cursor};
use crate::pattern::{self, GenParams};
use crate::score::{BARS_MAX, BARS_MIN, Beat, Lane, LaneMix, SWING_MAX, SWING_MIN};
use crate::session::DEFAULT_BPM;

pub const SEED_MIN: i32 = 1;
pub const SEED_MAX: i32 = 999_999;
pub const SLICE_SHIFT_MAX: i32 = 16;

#[derive(Params)]
pub struct SonomoriParams {
    #[id = "density"]
    pub density: FloatParam,
    #[id = "syncopation"]
    pub syncopation: FloatParam,
    #[id = "symmetry"]
    pub symmetry: FloatParam,
    #[id = "pattern_var"]
    pub pattern_var: FloatParam,
    #[id = "sound_var"]
    pub sound_var: FloatParam,
    #[id = "swing"]
    pub swing: FloatParam,
    #[id = "decay"]
    pub decay: FloatParam,
    #[id = "pitch"]
    pub pitch: IntParam,
    #[id = "tone"]
    pub tone: FloatParam,
    #[id = "sensitivity"]
    pub sensitivity: FloatParam,
    #[id = "slice_position"]
    pub slice_position: FloatParam,
    #[id = "slice_shift"]
    pub slice_shift: IntParam,
    #[id = "bars"]
    pub bars: IntParam,
    #[id = "beat"]
    pub beat: IntParam,
    #[id = "groove"]
    pub groove: IntParam,
    #[id = "tempo"]
    pub tempo: FloatParam,
    #[id = "output"]
    pub output: FloatParam,
    #[id = "seed"]
    pub seed: IntParam,
    #[id = "audition"]
    pub audition: BoolParam,
    #[id = "polyphonic"]
    pub polyphonic: BoolParam,
    #[id = "low_mute"]
    pub low_mute: BoolParam,
    #[id = "mid_mute"]
    pub mid_mute: BoolParam,
    #[id = "high_mute"]
    pub high_mute: BoolParam,
    #[id = "extra_mute"]
    pub extra_mute: BoolParam,
    #[id = "low_solo"]
    pub low_solo: BoolParam,
    #[id = "mid_solo"]
    pub mid_solo: BoolParam,
    #[id = "high_solo"]
    pub high_solo: BoolParam,
    #[id = "extra_solo"]
    pub extra_solo: BoolParam,

    /// Restored with the DAW project so the imported file reloads next session.
    #[persist = "sample_path"]
    pub sample_path: Mutex<String>,
    /// Click overrides. Empty means the generated groove plays as written.
    #[persist = "pattern_edits"]
    pub pattern_edits: Mutex<String>,
    /// Slices taken out of the pick, by start frame. See `crate::excluded`.
    #[persist = "excluded_slices"]
    pub excluded_slices: Mutex<String>,
    /// Slices locked to a lane, by frame range. See `crate::locked`.
    #[persist = "locked_slices"]
    pub locked_slices: Mutex<String>,
}

impl Default for SonomoriParams {
    fn default() -> Self {
        let groove = GenParams::default();
        Self {
            density: macro_param("Density"),
            syncopation: macro_param("Syncopation"),
            symmetry: macro_param("Symmetry"),
            pattern_var: percent_param("Pattern Variation", groove.pattern_var),
            sound_var: percent_param("Sound Variation", groove.sound_var),
            swing: ratio_param("Swing", SWING_MIN, SWING_MIN, SWING_MAX),
            decay: percent_param("Decay", groove.decay),
            pitch: IntParam::new(
                "Pitch",
                groove.pitch as i32,
                IntRange::Linear { min: -12, max: 12 },
            )
            .with_unit(" st"),
            tone: percent_param("Tone", groove.tone),
            sensitivity: percent_param("Sensitivity", 0.45),
            slice_position: macro_param("Slice Position"),
            slice_shift: IntParam::new(
                "Slice Shift",
                0,
                IntRange::Linear {
                    min: 0,
                    max: SLICE_SHIFT_MAX,
                },
            ),
            bars: IntParam::new(
                "Bars",
                groove.bars as i32,
                IntRange::Linear {
                    min: BARS_MIN as i32,
                    max: BARS_MAX as i32,
                },
            ),
            beat: IntParam::new(
                "Beat",
                groove.beat.index(),
                IntRange::Linear {
                    min: 0,
                    max: Beat::COUNT - 1,
                },
            )
            .with_value_to_string(Arc::new(|value| {
                Beat::from_index(value).label().to_string()
            }))
            .with_string_to_value(Arc::new(|text| Beat::parse(text).map(Beat::index))),
            groove: IntParam::new(
                "Groove",
                0,
                IntRange::Linear {
                    min: 0,
                    max: grooves::COUNT as i32,
                },
            )
            .with_value_to_string(Arc::new(|value| {
                if value <= 0 {
                    "Free".to_string()
                } else {
                    value.to_string()
                }
            }))
            .with_string_to_value(Arc::new(|text| {
                if text.trim().eq_ignore_ascii_case("free") {
                    Some(0)
                } else {
                    text.trim().parse().ok()
                }
            })),
            tempo: FloatParam::new(
                "BPM",
                DEFAULT_BPM,
                FloatRange::Linear {
                    min: 40.0,
                    max: 240.0,
                },
            )
            .with_step_size(1.0)
            .with_unit(" BPM")
            .with_value_to_string(formatters::v2s_f32_rounded(0)),
            output: FloatParam::new(
                "Output",
                util::db_to_gain(0.0),
                FloatRange::gain_range(-24.0, 6.0),
            )
            .with_smoother(SmoothingStyle::Logarithmic(30.0))
            .with_unit(" dB")
            .with_value_to_string(formatters::v2s_f32_gain_to_db(1))
            .with_string_to_value(formatters::s2v_f32_gain_to_db()),
            seed: IntParam::new(
                "Seed",
                groove.seed as i32,
                IntRange::Linear {
                    min: SEED_MIN,
                    max: SEED_MAX,
                },
            ),
            audition: BoolParam::new("Audition", false),
            polyphonic: BoolParam::new("Polyphonic", false)
                .with_value_to_string(Arc::new(|v| {
                    if v { "Poly" } else { "Mono" }.to_string()
                }))
                .with_string_to_value(Arc::new(|text| {
                    let s = text.trim();
                    if s.eq_ignore_ascii_case("poly") || s.eq_ignore_ascii_case("polyphonic") || s.eq_ignore_ascii_case("on") || s.eq_ignore_ascii_case("true") {
                        Some(true)
                    } else if s.eq_ignore_ascii_case("mono") || s.eq_ignore_ascii_case("monophonic") || s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("false") {
                        Some(false)
                    } else {
                        None
                    }
                })),
            low_mute: BoolParam::new("Low Mute", false),
            mid_mute: BoolParam::new("Mid Mute", false),
            high_mute: BoolParam::new("High Mute", false),
            extra_mute: BoolParam::new("Extra Mute", false),
            low_solo: BoolParam::new("Low Solo", false),
            mid_solo: BoolParam::new("Mid Solo", false),
            high_solo: BoolParam::new("High Solo", false),
            extra_solo: BoolParam::new("Extra Solo", false),
            sample_path: Mutex::new(String::new()),
            pattern_edits: Mutex::new(String::new()),
            excluded_slices: Mutex::new(String::new()),
            locked_slices: Mutex::new(String::new()),
        }
    }
}

impl SonomoriParams {
    /// Bits of every host parameter the picture can show. Adding a parameter
    /// without mixing it here fails `every_host_param_moves_the_picture_key`.
    pub(crate) fn fingerprint(&self) -> u64 {
        let mut hash = mix(0xcbf29ce484222325, 1);
        hash = mix_float(hash, &self.density);
        hash = mix_float(hash, &self.syncopation);
        hash = mix_float(hash, &self.symmetry);
        hash = mix_float(hash, &self.pattern_var);
        hash = mix_float(hash, &self.sound_var);
        hash = mix_float(hash, &self.swing);
        hash = mix_float(hash, &self.decay);
        hash = mix_float(hash, &self.tone);
        hash = mix_float(hash, &self.sensitivity);
        hash = mix_float(hash, &self.slice_position);
        hash = mix_float(hash, &self.tempo);
        hash = mix_float(hash, &self.output);
        hash = mix_int(hash, &self.pitch);
        hash = mix_int(hash, &self.slice_shift);
        hash = mix_int(hash, &self.bars);
        hash = mix_int(hash, &self.beat);
        hash = mix_int(hash, &self.groove);
        hash = mix_int(hash, &self.seed);
        hash = mix_bool(hash, &self.audition);
        hash = mix_bool(hash, &self.polyphonic);
        hash = mix_bool(hash, &self.low_mute);
        hash = mix_bool(hash, &self.mid_mute);
        hash = mix_bool(hash, &self.high_mute);
        hash = mix_bool(hash, &self.extra_mute);
        hash = mix_bool(hash, &self.low_solo);
        hash = mix_bool(hash, &self.mid_solo);
        hash = mix_bool(hash, &self.high_solo);
        mix_bool(hash, &self.extra_solo)
    }

    pub fn lane_mute(&self, lane: Lane) -> &BoolParam {
        match lane {
            Lane::Low => &self.low_mute,
            Lane::Mid => &self.mid_mute,
            Lane::High => &self.high_mute,
            Lane::Extra => &self.extra_mute,
        }
    }

    pub fn lane_solo(&self, lane: Lane) -> &BoolParam {
        match lane {
            Lane::Low => &self.low_solo,
            Lane::Mid => &self.mid_solo,
            Lane::High => &self.high_solo,
            Lane::Extra => &self.extra_solo,
        }
    }

    pub fn lane_mix(&self) -> LaneMix {
        LaneMix::from_flags(
            [
                self.low_mute.value(),
                self.mid_mute.value(),
                self.high_mute.value(),
                self.extra_mute.value(),
            ],
            [
                self.low_solo.value(),
                self.mid_solo.value(),
                self.high_solo.value(),
                self.extra_solo.value(),
            ],
        )
    }
}

pub fn gen_params(params: &SonomoriParams) -> GenParams {
    GenParams {
        seed: params.seed.value().max(0) as u32,
        density: pattern::density_macro(params.density.value()),
        syncopation: pattern::sync_macro(params.syncopation.value()),
        symmetry: pattern::symmetry_macro(params.symmetry.value()),
        sound_var: params.sound_var.value(),
        pattern_var: params.pattern_var.value(),
        decay: params.decay.value(),
        pitch: params.pitch.value() as f32,
        tone: params.tone.value(),
        slice_position: params.slice_position.value(),
        slice_shift: params.slice_shift.value().clamp(0, SLICE_SHIFT_MAX) as u16,
        bars: (params.bars.value() as usize).clamp(BARS_MIN, BARS_MAX),
        beat: Beat::from_index(params.beat.value()),
        groove: params.groove.value().clamp(0, grooves::COUNT as i32) as u16,
    }
}

/// The knobs a pattern file stores. Beat and bars are included because they
/// are parameters. The lane arrays live with the pattern, and a file is only
/// valid when those arrays match this beat and bar count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamValues {
    pub density: f32,
    pub syncopation: f32,
    pub symmetry: f32,
    pub pattern_var: f32,
    pub sound_var: f32,
    pub swing: f32,
    pub decay: f32,
    pub pitch: i32,
    pub tone: f32,
    pub sensitivity: f32,
    pub slice_position: f32,
    pub slice_shift: i32,
    pub bars: i32,
    pub beat: Beat,
    pub tempo: f32,
    pub output: f32,
    pub seed: i32,
    pub groove: i32,
    pub polyphonic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    Syntax,
    Invalid,
}

impl From<json::Error> for ReadError {
    fn from(_: json::Error) -> Self {
        ReadError::Syntax
    }
}

const DENSITY: u32 = 1 << 0;
const SYNCOPATION: u32 = 1 << 1;
const SYMMETRY: u32 = 1 << 2;
const PATTERN_VAR: u32 = 1 << 3;
const SOUND_VAR: u32 = 1 << 4;
const SWING: u32 = 1 << 5;
const DECAY: u32 = 1 << 6;
const PITCH: u32 = 1 << 7;
const TONE: u32 = 1 << 8;
const SENSITIVITY: u32 = 1 << 9;
const BARS: u32 = 1 << 10;
const BEAT: u32 = 1 << 11;
const TEMPO: u32 = 1 << 12;
const OUTPUT: u32 = 1 << 13;
const SEED: u32 = 1 << 14;
const GROOVE: u32 = 1 << 15;
const SLICE_POSITION: u32 = 1 << 16;
const SLICE_SHIFT: u32 = 1 << 17;
const POLYPHONIC: u32 = 1 << 18;
const ALL_PARAMS: u32 = DENSITY
    | SYNCOPATION
    | SYMMETRY
    | PATTERN_VAR
    | SOUND_VAR
    | SWING
    | DECAY
    | PITCH
    | TONE
    | SENSITIVITY
    | BARS
    | BEAT
    | TEMPO
    | OUTPUT
    | SEED
    | GROOVE
    | SLICE_POSITION
    | SLICE_SHIFT
    | POLYPHONIC;

impl Default for ParamValues {
    fn default() -> Self {
        Self::capture(&SonomoriParams::default())
    }
}

impl ParamValues {
    pub fn capture(params: &SonomoriParams) -> Self {
        Self {
            density: params.density.value(),
            syncopation: params.syncopation.value(),
            symmetry: params.symmetry.value(),
            pattern_var: params.pattern_var.value(),
            sound_var: params.sound_var.value(),
            swing: params.swing.value(),
            decay: params.decay.value(),
            pitch: params.pitch.value(),
            tone: params.tone.value(),
            sensitivity: params.sensitivity.value(),
            slice_position: params.slice_position.value(),
            slice_shift: params.slice_shift.value(),
            bars: params.bars.value(),
            beat: Beat::from_index(params.beat.value()),
            tempo: params.tempo.value(),
            output: params.output.value(),
            seed: params.seed.value(),
            groove: params.groove.value(),
            polyphonic: params.polyphonic.value(),
        }
    }

    pub fn apply(&self, params: &SonomoriParams, setter: &ParamSetter<'_>) {
        set_float(setter, &params.density, self.density);
        set_float(setter, &params.syncopation, self.syncopation);
        set_float(setter, &params.symmetry, self.symmetry);
        set_float(setter, &params.pattern_var, self.pattern_var);
        set_float(setter, &params.sound_var, self.sound_var);
        set_float(setter, &params.swing, self.swing);
        set_float(setter, &params.decay, self.decay);
        set_int(setter, &params.pitch, self.pitch);
        set_float(setter, &params.tone, self.tone);
        set_float(setter, &params.sensitivity, self.sensitivity);
        set_float(setter, &params.slice_position, self.slice_position);
        set_int(setter, &params.slice_shift, self.slice_shift);
        set_int(setter, &params.bars, self.bars);
        set_int(setter, &params.beat, self.beat.index());
        set_float(setter, &params.tempo, self.tempo);
        set_float(setter, &params.output, self.output);
        set_int(setter, &params.seed, self.seed);
        set_int(setter, &params.groove, self.groove);
        set_bool(setter, &params.polyphonic, self.polyphonic);
    }

    pub(crate) fn write_json(&self) -> String {
        let fields = [
            format!("    \"density\": {}", json::format_number(self.density)),
            format!(
                "    \"syncopation\": {}",
                json::format_number(self.syncopation)
            ),
            format!("    \"symmetry\": {}", json::format_number(self.symmetry)),
            format!(
                "    \"pattern_var\": {}",
                json::format_number(self.pattern_var)
            ),
            format!("    \"sound_var\": {}", json::format_number(self.sound_var)),
            format!("    \"swing\": {}", json::format_number(self.swing)),
            format!("    \"decay\": {}", json::format_number(self.decay)),
            format!("    \"pitch\": {}", self.pitch),
            format!("    \"tone\": {}", json::format_number(self.tone)),
            format!(
                "    \"sensitivity\": {}",
                json::format_number(self.sensitivity)
            ),
            format!(
                "    \"slice_position\": {}",
                json::format_number(self.slice_position)
            ),
            format!("    \"slice_shift\": {}", self.slice_shift),
            format!("    \"bars\": {}", self.bars),
            format!("    \"beat\": \"{}\"", self.beat.label()),
            format!("    \"tempo\": {}", json::format_number(self.tempo)),
            format!("    \"output\": {}", json::format_number(self.output)),
            format!("    \"seed\": {}", self.seed),
            format!("    \"groove\": {}", self.groove),
            format!("    \"polyphonic\": {}", self.polyphonic),
        ];
        format!("{{\n{}\n  }}", fields.join(",\n"))
    }

    /// `cursor` is positioned on the params object.
    pub(crate) fn read(cursor: &mut Cursor<'_>) -> Result<Self, ReadError> {
        cursor.expect(b'{')?;
        let mut values = Self::default();
        // Groove, slice picking, and polyphonic controls arrived after version 2.
        let mut seen = GROOVE | SLICE_POSITION | SLICE_SHIFT | POLYPHONIC;
        let mut invalid = false;
        cursor.object(|cursor, key| {
            match key {
                "density" => {
                    values.density = cursor.number()?;
                    seen |= DENSITY;
                }
                "syncopation" => {
                    values.syncopation = cursor.number()?;
                    seen |= SYNCOPATION;
                }
                "symmetry" => {
                    values.symmetry = cursor.number()?;
                    seen |= SYMMETRY;
                }
                "pattern_var" => {
                    values.pattern_var = cursor.number()?;
                    seen |= PATTERN_VAR;
                }
                "sound_var" => {
                    values.sound_var = cursor.number()?;
                    seen |= SOUND_VAR;
                }
                "swing" => {
                    values.swing = cursor.number()?;
                    seen |= SWING;
                }
                "decay" => {
                    values.decay = cursor.number()?;
                    seen |= DECAY;
                }
                "pitch" => {
                    values.pitch = read_i32(cursor, &mut invalid)?;
                    seen |= PITCH;
                }
                "tone" => {
                    values.tone = cursor.number()?;
                    seen |= TONE;
                }
                "sensitivity" => {
                    values.sensitivity = cursor.number()?;
                    seen |= SENSITIVITY;
                }
                "slice_position" => {
                    values.slice_position = cursor.number()?;
                    seen |= SLICE_POSITION;
                }
                "slice_shift" => {
                    values.slice_shift = read_i32(cursor, &mut invalid)?;
                    seen |= SLICE_SHIFT;
                }
                "bars" => {
                    values.bars = read_i32(cursor, &mut invalid)?;
                    seen |= BARS;
                }
                "beat" => {
                    match Beat::parse(&cursor.string()?) {
                        Some(beat) => values.beat = beat,
                        None => invalid = true,
                    }
                    seen |= BEAT;
                }
                "tempo" => {
                    values.tempo = cursor.number()?;
                    seen |= TEMPO;
                }
                "output" => {
                    values.output = cursor.number()?;
                    seen |= OUTPUT;
                }
                "seed" => {
                    values.seed = read_i32(cursor, &mut invalid)?;
                    seen |= SEED;
                }
                "groove" => {
                    values.groove = read_i32(cursor, &mut invalid)?;
                    seen |= GROOVE;
                }
                "polyphonic" => {
                    values.polyphonic = cursor.bool()?;
                    seen |= POLYPHONIC;
                }
                _ => cursor.skip_value()?,
            }
            Ok(())
        })?;
        cursor.expect(b'}')?;
        if invalid || seen != ALL_PARAMS {
            return Err(ReadError::Invalid);
        }
        values.clamp_knobs();
        Ok(values)
    }

    /// Keep the musical ranges the sliders already enforce. Bars stay raw so
    /// the pattern file can reject a bar count the grid cannot play.
    fn clamp_knobs(&mut self) {
        self.density = macro_unit(self.density);
        self.syncopation = macro_unit(self.syncopation);
        self.symmetry = macro_unit(self.symmetry);
        self.pattern_var = unit(self.pattern_var);
        self.sound_var = unit(self.sound_var);
        self.swing = finite(self.swing).clamp(SWING_MIN, SWING_MAX);
        self.decay = unit(self.decay);
        self.pitch = self.pitch.clamp(-12, 12);
        self.tone = unit(self.tone);
        self.sensitivity = unit(self.sensitivity);
        self.slice_position = macro_unit(self.slice_position);
        self.slice_shift = self.slice_shift.clamp(0, SLICE_SHIFT_MAX);
        self.tempo = finite(self.tempo).clamp(40.0, 240.0);
        let quiet = util::db_to_gain(-24.0);
        let loud = util::db_to_gain(6.0);
        self.output = finite(self.output).clamp(quiet.min(loud), quiet.max(loud));
        self.seed = self.seed.clamp(SEED_MIN, SEED_MAX);
        self.groove = self.groove.clamp(0, grooves::COUNT as i32);
    }
}

fn read_i32(cursor: &mut Cursor<'_>, invalid: &mut bool) -> Result<i32, json::Error> {
    let value = cursor.integer()?;
    if value < i32::MIN as i64 || value > i32::MAX as i64 {
        *invalid = true;
        Ok(0)
    } else {
        Ok(value as i32)
    }
}

fn unit(value: f32) -> f32 {
    finite(value).clamp(0.0, 1.0)
}

fn macro_unit(value: f32) -> f32 {
    finite(value).clamp(MACRO_MIN, MACRO_MAX)
}

fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

pub(crate) fn set_int(setter: &ParamSetter<'_>, param: &IntParam, value: i32) {
    setter.begin_set_parameter(param);
    setter.set_parameter(param, value);
    setter.end_set_parameter(param);
}

pub(crate) fn set_float(setter: &ParamSetter<'_>, param: &FloatParam, value: f32) {
    setter.begin_set_parameter(param);
    setter.set_parameter(param, value);
    setter.end_set_parameter(param);
}

pub(crate) fn set_bool(setter: &ParamSetter<'_>, param: &BoolParam, value: bool) {
    setter.begin_set_parameter(param);
    setter.set_parameter(param, value);
    setter.end_set_parameter(param);
}

const MACRO_MIN: f32 = -0.5;
const MACRO_MAX: f32 = 0.5;

fn macro_param(name: &'static str) -> FloatParam {
    FloatParam::new(
        name,
        0.0,
        FloatRange::Linear {
            min: MACRO_MIN,
            max: MACRO_MAX,
        },
    )
    .with_step_size(RATIO_STEP)
    .with_value_to_string(Arc::new(format_macro))
    .with_string_to_value(Arc::new(|text| parse_ratio(text, true)))
}

fn format_macro(value: f32) -> String {
    let percent = (value * 100.0).round();
    if percent == 0.0 {
        "0%".to_string()
    } else {
        format!("{percent:+.0}%")
    }
}

fn percent_param(name: &'static str, default: f32) -> FloatParam {
    ratio_param(name, default, 0.0, 1.0)
}

fn ratio_param(name: &'static str, default: f32, min: f32, max: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min, max })
        .with_step_size(RATIO_STEP)
        .with_value_to_string(Arc::new(|value| format!("{:.0}%", value * 100.0)))
        .with_string_to_value(Arc::new(|text| parse_ratio(text, false)))
}

const RATIO_STEP: f32 = 0.01;

fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}

fn mix_f32(hash: u64, value: f32) -> u64 {
    mix(hash, value.to_bits() as u64)
}

fn mix_float(hash: u64, param: &FloatParam) -> u64 {
    let hash = mix_f32(hash, param.value());
    mix_f32(hash, param.modulated_normalized_value())
}

fn mix_int(hash: u64, param: &IntParam) -> u64 {
    let hash = mix(hash, param.value() as u32 as u64);
    mix_f32(hash, param.modulated_normalized_value())
}

fn mix_bool(hash: u64, param: &BoolParam) -> u64 {
    let hash = mix(hash, param.value() as u64);
    mix_f32(hash, param.modulated_normalized_value())
}

fn parse_ratio(text: &str, signed: bool) -> Option<f32> {
    let trimmed = text.trim().trim_end_matches('%').trim();
    let value = trimmed.parse::<f32>().ok()?;
    let as_percent = if signed {
        value.abs() > 1.5
    } else {
        value > 1.5
    };
    Some(if as_percent { value / 100.0 } else { value })
}

#[cfg(test)]
mod tests {
    use nice_plug::prelude::Params;

    use super::*;

    #[test]
    fn host_defaults_are_the_groove_defaults() {
        let params = SonomoriParams::default();
        assert_eq!(params.density.value(), 0.0);
        assert_eq!(params.syncopation.value(), 0.0);
        assert_eq!(params.symmetry.value(), 0.0);
        assert_eq!(params.density.to_string(), "0%");
        assert_eq!(gen_params(&params), GenParams::default());
    }

    #[test]
    fn every_host_param_moves_the_picture_key() {
        let params = SonomoriParams::default();
        let base = params.fingerprint();
        for (id, ptr, _) in params.param_map() {
            // `ptr` points into `params`, which lives for this loop.
            let current = unsafe { ptr.modulated_normalized_value() };
            let mut moved = false;
            for target in [0.0, 1.0] {
                let changed = unsafe { ptr._internal_set_normalized_value(target) };
                if !changed {
                    continue;
                }
                assert_ne!(
                    params.fingerprint(),
                    base,
                    "{id} is missing from the picture key"
                );
                unsafe { ptr._internal_set_normalized_value(current) };
                moved = true;
                break;
            }
            assert!(moved, "{id} could not leave its default");
        }
    }

    #[test]
    fn lane_mix_reads_host_mute_and_solo_params() {
        let params = SonomoriParams::default();
        assert_eq!(params.lane_mix().audible_mask(), 0b1111);

        unsafe {
            params
                .lane_mute(Lane::Low)
                .as_ptr()
                ._internal_set_normalized_value(1.0);
        }
        assert!(params.lane_mix().is_muted(Lane::Low));
        assert_eq!(params.lane_mix().audible_mask(), 0b1110);

        unsafe {
            params
                .lane_solo(Lane::Mid)
                .as_ptr()
                ._internal_set_normalized_value(1.0);
        }
        assert!(params.lane_mix().is_soloed(Lane::Mid));
        assert_eq!(params.lane_mix().audible_mask(), 0b0010);

        // Un-soloing restores the mute state on Low.
        unsafe {
            params
                .lane_solo(Lane::Mid)
                .as_ptr()
                ._internal_set_normalized_value(0.0);
        }
        assert_eq!(params.lane_mix().audible_mask(), 0b1110);
    }
}
