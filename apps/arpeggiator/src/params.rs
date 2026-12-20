//! Host parameters for the MIDI arpeggiator.

use std::sync::Arc;

use nice_plug::prelude::*;
use parking_lot::Mutex;

use crate::engine::{
    ArpConfig, ArpMode, GATE_MAX, GATE_MIN, MAX_OCTAVES, MAX_STEPS, Rate, SWING_MAX, SWING_MIN,
};
use crate::session::DEFAULT_BPM;

#[derive(Params)]
pub struct ArpeggiatorParams {
    #[id = "enabled"]
    pub enabled: BoolParam,
    #[id = "mode"]
    pub mode: IntParam,
    #[id = "rate"]
    pub rate: IntParam,
    #[id = "octaves"]
    pub octaves: IntParam,
    #[id = "gate"]
    pub gate: FloatParam,
    #[id = "swing"]
    pub swing: FloatParam,
    #[id = "steps"]
    pub steps: IntParam,
    #[id = "latch"]
    pub latch: BoolParam,
    #[id = "retrigger"]
    pub retrigger: BoolParam,
    #[id = "transpose"]
    pub transpose: IntParam,
    #[id = "velocity_fixed"]
    pub velocity_fixed: BoolParam,
    #[id = "velocity"]
    pub velocity: FloatParam,
    #[id = "accent"]
    pub accent: FloatParam,
    #[id = "tempo"]
    pub tempo: FloatParam,

    /// Persisted step pattern string (`N`/`A`/`R`/`T` for 16 steps).
    #[persist = "step_pattern"]
    pub step_pattern: Mutex<String>,
}

impl Default for ArpeggiatorParams {
    fn default() -> Self {
        let cfg = ArpConfig::default();
        Self {
            enabled: BoolParam::new("Active", cfg.enabled)
                .with_value_to_string(Arc::new(|v| if v { "On" } else { "Bypass" }.to_string())),
            mode: IntParam::new(
                "Mode",
                cfg.mode.index(),
                IntRange::Linear {
                    min: 0,
                    max: ArpMode::COUNT - 1,
                },
            )
            .with_value_to_string(Arc::new(|value| {
                ArpMode::from_index(value).label().to_string()
            }))
            .with_string_to_value(Arc::new(|text| ArpMode::parse(text).map(ArpMode::index))),
            rate: IntParam::new(
                "Rate",
                cfg.rate.index(),
                IntRange::Linear {
                    min: 0,
                    max: Rate::COUNT - 1,
                },
            )
            .with_value_to_string(Arc::new(|value| {
                Rate::from_index(value).label().to_string()
            }))
            .with_string_to_value(Arc::new(|text| Rate::parse(text).map(Rate::index))),
            octaves: IntParam::new(
                "Octaves",
                cfg.octaves as i32,
                IntRange::Linear {
                    min: 1,
                    max: MAX_OCTAVES as i32,
                },
            ),
            gate: ratio_param("Gate", cfg.gate, GATE_MIN, GATE_MAX),
            swing: ratio_param("Swing", cfg.swing, SWING_MIN, SWING_MAX),
            steps: IntParam::new(
                "Steps",
                cfg.steps as i32,
                IntRange::Linear {
                    min: 1,
                    max: MAX_STEPS as i32,
                },
            ),
            latch: BoolParam::new("Latch", cfg.latch),
            retrigger: BoolParam::new("Retrigger", cfg.retrigger)
                .with_value_to_string(Arc::new(|v| if v { "Note" } else { "Free" }.to_string())),
            transpose: IntParam::new(
                "Transpose",
                cfg.transpose as i32,
                IntRange::Linear { min: -12, max: 12 },
            )
            .with_unit(" st"),
            velocity_fixed: BoolParam::new("Velocity Mode", cfg.velocity_fixed)
                .with_value_to_string(Arc::new(|v| if v { "Fix" } else { "In" }.to_string())),
            velocity: ratio_param("Velocity", cfg.velocity, 0.01, 1.0),
            accent: ratio_param("Accent", cfg.accent, 0.0, 0.5),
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
            step_pattern: Mutex::new(String::new()),
        }
    }
}

impl ArpeggiatorParams {
    pub fn config(&self) -> ArpConfig {
        ArpConfig {
            enabled: self.enabled.value(),
            mode: ArpMode::from_index(self.mode.value()),
            rate: Rate::from_index(self.rate.value()),
            octaves: self.octaves.value().clamp(1, MAX_OCTAVES as i32) as u8,
            gate: self.gate.value().clamp(GATE_MIN, GATE_MAX),
            swing: self.swing.value().clamp(SWING_MIN, SWING_MAX),
            steps: self.steps.value().clamp(1, MAX_STEPS as i32) as usize,
            latch: self.latch.value(),
            retrigger: self.retrigger.value(),
            transpose: self.transpose.value().clamp(-12, 12) as i8,
            velocity_fixed: self.velocity_fixed.value(),
            velocity: self.velocity.value().clamp(0.01, 1.0),
            accent: self.accent.value().clamp(0.0, 0.5),
        }
    }

    /// Bits of every host parameter the picture can show. Adding a parameter
    /// without mixing it here fails `every_host_param_moves_the_picture_key`.
    pub(crate) fn fingerprint(&self) -> u64 {
        let mut hash = mix(0xcbf29ce484222325, 1);
        hash = mix_bool(hash, &self.enabled);
        hash = mix_int(hash, &self.mode);
        hash = mix_int(hash, &self.rate);
        hash = mix_int(hash, &self.octaves);
        hash = mix_float(hash, &self.gate);
        hash = mix_float(hash, &self.swing);
        hash = mix_int(hash, &self.steps);
        hash = mix_bool(hash, &self.latch);
        hash = mix_bool(hash, &self.retrigger);
        hash = mix_int(hash, &self.transpose);
        hash = mix_bool(hash, &self.velocity_fixed);
        hash = mix_float(hash, &self.velocity);
        hash = mix_float(hash, &self.accent);
        mix_float(hash, &self.tempo)
    }

    /// Reset all host parameters to their defaults via the host setter.
    pub fn reset_defaults(&self, setter: &ParamSetter<'_>) {
        let cfg = ArpConfig::default();
        set_bool(setter, &self.enabled, cfg.enabled);
        set_int(setter, &self.mode, cfg.mode.index());
        set_int(setter, &self.rate, cfg.rate.index());
        set_int(setter, &self.octaves, cfg.octaves as i32);
        set_float(setter, &self.gate, cfg.gate);
        set_float(setter, &self.swing, cfg.swing);
        set_int(setter, &self.steps, cfg.steps as i32);
        set_bool(setter, &self.latch, cfg.latch);
        set_bool(setter, &self.retrigger, cfg.retrigger);
        set_int(setter, &self.transpose, cfg.transpose as i32);
        set_bool(setter, &self.velocity_fixed, cfg.velocity_fixed);
        set_float(setter, &self.velocity, cfg.velocity);
        set_float(setter, &self.accent, cfg.accent);
        set_float(setter, &self.tempo, DEFAULT_BPM);
    }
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

const RATIO_STEP: f32 = 0.01;

fn ratio_param(name: &'static str, default: f32, min: f32, max: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min, max })
        .with_step_size(RATIO_STEP)
        .with_value_to_string(Arc::new(|value| format!("{:.0}%", value * 100.0)))
        .with_string_to_value(Arc::new(parse_ratio))
}

fn parse_ratio(text: &str) -> Option<f32> {
    let trimmed = text.trim().trim_end_matches('%').trim();
    let value = trimmed.parse::<f32>().ok()?;
    Some(if value > 1.5 { value / 100.0 } else { value })
}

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

#[cfg(test)]
mod tests {
    use nice_plug::prelude::Params;

    use super::*;

    #[test]
    fn host_defaults_match_engine_defaults() {
        let params = ArpeggiatorParams::default();
        assert_eq!(params.config(), ArpConfig::default());
    }

    #[test]
    fn every_host_param_moves_the_picture_key() {
        let params = ArpeggiatorParams::default();
        let base = params.fingerprint();
        for (id, ptr, _) in params.param_map() {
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
}
