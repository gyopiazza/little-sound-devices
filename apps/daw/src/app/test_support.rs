//! In-memory plugin host for tests: a synth whose knobs, presets, and failures tests control.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use daw_core::{
    AudioProcessor, EditorWindowId, MidiBuffer, MidiEvent, PluginDescriptor, PluginFormat,
    PluginHost, PluginInstance, PluginKind, PluginParamInfo,
};
use parking_lot::Mutex;

pub const PARAM_COUNT: u32 = 200;
/// Parameter controlling the fake synth's output level.
pub const LEVEL: u32 = 0;
const GROUPS: [&str; 4] = ["Osc", "Filter", "Envelope", "Effects"];

pub fn synth_descriptor() -> PluginDescriptor {
    PluginDescriptor {
        id: "test:synth".into(),
        name: "Test Synth".into(),
        vendor: "Tests".into(),
        format: PluginFormat::Native,
        kind: PluginKind::Instrument,
        uri: String::new(),
    }
}

/// The same synth, for which the host allows starting it in the background.
pub fn background_synth_descriptor() -> PluginDescriptor {
    PluginDescriptor {
        id: "test:background-synth".into(),
        ..synth_descriptor()
    }
}

/// The same synth, which passes for an audio effect until it has started.
pub fn unlabelled_synth_descriptor() -> PluginDescriptor {
    PluginDescriptor {
        id: "test:unlabelled-synth".into(),
        kind: PluginKind::Effect,
        ..synth_descriptor()
    }
}

/// Let every queued plugin start.
pub fn finish_device_loads(cx: &mut gpui_kit::TestAppContext) {
    for _ in 0..8 {
        cx.executor().advance_clock(super::device_loads::BREATHER);
        cx.run_until_parked();
    }
}

#[derive(Clone)]
pub struct Patch {
    pub params: Vec<f64>,
    /// Setting not exposed as a parameter, like a loaded wavetable.
    pub wavetable: u8,
}

pub struct TestPlugin {
    descriptor: PluginDescriptor,
    window: EditorWindowId,
    editor_open: bool,
    pub patch: Arc<Mutex<Patch>>,
    pub fail_save: bool,
    /// Saved instead of the present settings, like a plugin waiting for its next audio block.
    pub late_state: Option<Vec<u8>>,
}

impl PluginInstance for TestPlugin {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn open_editor(&mut self) -> Result<(), String> {
        self.editor_open = true;
        Ok(())
    }

    fn close_editor(&mut self) {
        self.editor_open = false;
    }

    fn is_editor_open(&self) -> bool {
        self.editor_open
    }

    fn editor_window(&self) -> Option<EditorWindowId> {
        Some(self.window)
    }

    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>> {
        Some(Box::new(TestProcessor {
            patch: Arc::clone(&self.patch),
            phase: 0.0,
        }))
    }

    fn save_state(&self) -> Result<Vec<u8>, String> {
        if self.fail_save {
            return Err("busy".into());
        }
        if let Some(bytes) = &self.late_state {
            return Ok(bytes.clone());
        }
        let patch = self.patch.lock();
        let mut bytes = vec![patch.wavetable];
        bytes.extend(patch.params.iter().flat_map(|v| v.to_le_bytes()));
        Ok(bytes)
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let (wavetable, params) = bytes.split_first().ok_or("empty state")?;
        *self.patch.lock() = Patch {
            params: params
                .chunks_exact(8)
                .map(|b| f64::from_le_bytes(b.try_into().unwrap()))
                .collect(),
            wavetable: *wavetable,
        };
        Ok(())
    }

    fn parameters(&self) -> Vec<PluginParamInfo> {
        let patch = self.patch.lock();
        (0..PARAM_COUNT)
            .map(|id| {
                let group = GROUPS[id as usize % GROUPS.len()];
                PluginParamInfo {
                    id,
                    name: match id {
                        LEVEL => "Level".into(),
                        1 | 5 => "Cutoff".into(),
                        _ => format!("Param {id}"),
                    },
                    group: group.into(),
                    unit: String::new(),
                    step_count: 0,
                    bipolar: false,
                    default_normalized: 0.5,
                    value_normalized: patch.params[id as usize],
                }
            })
            .collect()
    }

    fn set_parameters(&mut self, values: &[(u32, f64)]) -> Result<(), String> {
        let mut patch = self.patch.lock();
        for &(id, value) in values {
            *patch
                .params
                .get_mut(id as usize)
                .ok_or("unknown parameter")? = value;
        }
        Ok(())
    }

    fn parameter_text(&self, _id: u32, normalized: f64) -> Option<String> {
        Some(format!("{:.0} %", normalized * 100.0))
    }
}

struct TestProcessor {
    patch: Arc<Mutex<Patch>>,
    phase: f32,
}

impl AudioProcessor for TestProcessor {
    fn prepare(&mut self, _sample_rate: f64, _max_block_size: usize) {}

    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        _midi: &[MidiEvent],
        _midi_out: &mut MidiBuffer,
        _bpm: f64,
        is_playing: bool,
        _sample_position: u64,
    ) {
        let level = if is_playing {
            self.patch.lock().params[LEVEL as usize] as f32
        } else {
            0.0
        };
        for (l, r) in left.iter_mut().zip(right) {
            self.phase = (self.phase + 1000.0 / 48_000.0).fract();
            *l = (self.phase * std::f32::consts::TAU).sin() * level;
            *r = *l;
        }
    }
}

#[derive(Default)]
pub struct TestPluginHost {
    started: AtomicUsize,
}

impl PluginHost for TestPluginHost {
    type Instance = TestPlugin;
    type Error = String;

    fn scan_plugins(&self) -> Vec<PluginDescriptor> {
        vec![synth_descriptor()]
    }

    fn starts_in_background(&self, descriptor: &PluginDescriptor) -> bool {
        descriptor.id == background_synth_descriptor().id
    }

    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        _sample_rate: f64,
        _max_block_size: usize,
    ) -> Result<Self::Instance, Self::Error> {
        let mut descriptor = descriptor.clone();
        if descriptor.id == unlabelled_synth_descriptor().id {
            descriptor.kind = PluginKind::Instrument;
        } else if ![synth_descriptor().id, background_synth_descriptor().id]
            .contains(&descriptor.id)
        {
            return Err("unsupported".into());
        }
        Ok(TestPlugin {
            descriptor,
            window: EditorWindowId(self.started.fetch_add(1, Ordering::Relaxed) + 1),
            editor_open: false,
            patch: Arc::new(Mutex::new(Patch {
                params: vec![0.5; PARAM_COUNT as usize],
                wavetable: 0,
            })),
            fail_save: false,
            late_state: None,
        })
    }
}
