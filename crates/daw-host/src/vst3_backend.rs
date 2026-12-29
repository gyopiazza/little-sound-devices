//! VST3 hosting backend backed by `vst3-host` (safe Rust VST3 host with full
//! multi-bus audio buffers, MIDI, state save/load, and native GUI embedding).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use daw_core::audio::{AudioProcessor, MidiBuffer, MidiEvent, MidiEventKind, ParamChangeQueue, ProcessContext};
use daw_core::plugin::{
    EditorWindowId, PluginDescriptor, PluginFormat, PluginInstance, PluginKind, PluginParamInfo, looks_bipolar,
};
use vst3_host::audio::{AudioBusLayout, BusAudioBuffers, BusDirection, MediaType};
use vst3_host::midi::{MidiChannel, MidiEvent as Vst3MidiEvent};
use vst3_host::plugin::{
    OutputEventConsumer, Plugin as Vst3Plugin, PluginUnit, TransportPosition, WindowHandle,
};
use vst3_host::{Vst3Host, discovery};

use crate::block_lock::{BlockLock, MISSED_MIDI, keep_midi};
use crate::editor::{NativeEditorWindow, ResizeHandler};
use crate::format::{FormatBackend, ScannedPlugin};
use crate::plugin_io::{read_output, write_input};

/// Starts the `unique_id` of a plugin whose class is only known once it is loaded.
const UNKNOWN_CLASS: &str = "path:";

fn is_instrument(category: &str) -> bool {
    category.to_ascii_lowercase().contains("instrument")
}

pub(crate) struct Vst3;

impl FormatBackend for Vst3 {
    fn format(&self) -> PluginFormat {
        PluginFormat::Vst3
    }

    /// Does not load the plugin: reads `moduleinfo.json` if the bundle has one, and otherwise only
    /// checks for a binary and goes by the bundle's name.
    fn scan(&self, bundle: &Path) -> Result<Vec<ScannedPlugin>, String> {
        if let Ok(Some(module)) = discovery::read_module_info(bundle) {
            let plugins: Vec<_> = module
                .classes
                .iter()
                .filter(|c| c.category == "Audio Module Class")
                .map(|class| {
                    let or = |text: &String, fallback: &String| {
                        if text.is_empty() { fallback } else { text }.clone()
                    };
                    ScannedPlugin {
                        format: self.format(),
                        unique_id: class.class_id.clone(),
                        name: or(&class.name, &module.name),
                        vendor: or(&class.vendor, &module.factory.vendor),
                        kind: if class.sub_categories.iter().any(|s| is_instrument(s)) {
                            PluginKind::Instrument
                        } else {
                            PluginKind::Effect
                        },
                        path: bundle.to_path_buf(),
                        out_of_process: false,
                    }
                })
                .collect();
            if !plugins.is_empty() {
                return Ok(plugins);
            }
        }

        discovery::get_vst3_binary_path(bundle).map_err(|e| e.to_string())?;
        let canonical = std::fs::canonicalize(bundle).unwrap_or_else(|_| bundle.to_path_buf());
        Ok(vec![ScannedPlugin {
            format: self.format(),
            unique_id: format!("{UNKNOWN_CLASS}{}", canonical.to_string_lossy()),
            name: bundle
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("VST3 Plugin")
                .to_string(),
            vendor: String::new(),
            kind: PluginKind::Effect,
            path: bundle.to_path_buf(),
            out_of_process: false,
        }])
    }

    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        plugin: &ScannedPlugin,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Box<dyn PluginInstance>, String> {
        let (path, class_id) = (&plugin.path, plugin.unique_id.as_str());
        let mut host = Vst3Host::builder()
            .sample_rate(sample_rate)
            .block_size(max_block_size.max(64))
            .build()
            .map_err(|e| format!("failed to build VST3 host: {e}"))?;

        let mut vst3 = if class_id.is_empty() || class_id.starts_with(UNKNOWN_CLASS) {
            host.load_plugin(path)
        } else {
            host.load_plugin_class(path, class_id)
                .or_else(|_| host.load_plugin(path))
        }
        .map_err(|e| format!("failed to load VST3 '{}': {e}", path.display()))?;
        keep_module_loaded(path);

        let layout = vst3
            .audio_bus_layout()
            .map_err(|e| format!("failed to query VST3 bus layout: {e}"))?;

        // Re-activate default-active audio buses after `load_plugin` (`setBusArrangements`),
        // since iPlug2-based VST3 plugins recreate their bus list in `setBusArrangements`
        // and reset `bus->isActive()` to false.
        for (idx, bus) in layout.inputs.iter().enumerate() {
            if bus.active {
                let _ = vst3.set_bus_active(MediaType::Audio, BusDirection::Input, idx as i32, true);
            }
        }
        for (idx, bus) in layout.outputs.iter().enumerate() {
            if bus.active {
                let _ = vst3.set_bus_active(MediaType::Audio, BusDirection::Output, idx as i32, true);
            }
        }

        vst3
            .start_processing()
            .map_err(|e| format!("failed to start VST3 processing: {e}"))?;

        // Only once, as the list comes with the names of all programs.
        let param_groups = param_groups(&vst3.get_units().unwrap_or_default());
        let has_midi_output = vst3.info().has_midi_output;
        let mut descriptor = descriptor.clone();
        if class_id.starts_with(UNKNOWN_CLASS) && is_instrument(&vst3.info().category) {
            // Unknown to the scan, which does not load plugins.
            descriptor.kind = PluginKind::Instrument;
        }
        let output_events = vst3.output_event_handle();
        let bus_buffers = BusAudioBuffers::new(&layout, max_block_size.max(64), sample_rate);
        let shared = Arc::new(BlockLock::new(vst3));
        let processor = Vst3AudioProcessor {
            plugin: Arc::clone(&shared),
            layout,
            bus_buffers,
            has_midi_output,
            output_events,
            sample_rate,
            max_block_size: max_block_size.max(64),
            last_bpm: f64::NAN,
            last_playing: None,
            last_beats_per_bar: 0,
            param_queue: ParamChangeQueue::new(),
            missed_midi: MidiBuffer::with_capacity(MISSED_MIDI),
        };

        Ok(Box::new(Vst3HostedInstance {
            descriptor,
            plugin: shared,
            param_groups,
            processor: Some(Box::new(processor)),
            editor_window: None,
            sample_rate,
        }))
    }
}

/// Keep a loaded plugin's code in memory until the app quits. Some plugins do not count their
/// instances, so closing one copy would unload the code another copy is still running.
#[cfg(target_os = "macos")]
fn keep_module_loaded(bundle: &Path) {
    use std::os::unix::ffi::OsStrExt;

    let Ok(entries) = std::fs::read_dir(bundle.join("Contents/MacOS")) else {
        return;
    };
    for entry in entries.flatten() {
        if let Ok(path) = std::ffi::CString::new(entry.path().as_os_str().as_bytes()) {
            // SAFETY: `RTLD_NOLOAD` only looks up images that are already loaded.
            unsafe {
                libc::dlopen(
                    path.as_ptr(),
                    libc::RTLD_LAZY | libc::RTLD_NOLOAD | libc::RTLD_NODELETE,
                );
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn keep_module_loaded(_bundle: &Path) {}

/// The root unit stands for the plugin itself.
const ROOT_UNIT: i32 = 0;

/// The groups that `units` make, by the id of the unit: its name after those of the units it is
/// in. The root unit is none.
fn param_groups(units: &[PluginUnit]) -> HashMap<i32, String> {
    let find = |id: i32| units.iter().find(|unit| unit.id == id && id != ROOT_UNIT);
    let path = |unit: &PluginUnit| {
        // No longer than there are units, in case they are in each other.
        let way_up = std::iter::successors(Some(unit), |unit| find(unit.parent_id));
        let names = way_up.take(units.len()).map(|unit| unit.name.trim());
        let mut names: Vec<&str> = names.filter(|name| !name.is_empty()).collect();
        names.reverse();
        names.join("/")
    };
    units.iter().filter(|unit| unit.id != ROOT_UNIT).map(|unit| (unit.id, path(unit))).collect()
}

struct Vst3HostedInstance {
    descriptor: PluginDescriptor,
    plugin: Arc<BlockLock<Vst3Plugin>>,
    /// Names of the units that parameters can be in.
    param_groups: HashMap<i32, String>,
    processor: Option<Box<dyn AudioProcessor>>,
    editor_window: Option<NativeEditorWindow>,
    sample_rate: f64,
}

impl PluginInstance for Vst3HostedInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn open_editor(&mut self) -> Result<(), String> {
        if let Some(win) = self.editor_window.as_ref() {
            if win.is_visible() {
                win.focus();
                return Ok(());
            }
            self.close_editor();
        }

        let name = &self.descriptor.name;
        let mut plugin = self.plugin.lock();
        if !plugin.has_editor() {
            return Err(format!("{name} has no window of its own"));
        }

        let on_resize = plugin.editor_can_resize().then(|| {
            let plugin = Arc::clone(&self.plugin);
            Box::new(move |width: u32, height: u32| {
                let mut plugin = plugin.lock_unless_held()?;
                let (w, h) = plugin.resize_editor(width as i32, height as i32).ok()?;
                Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
            }) as ResizeHandler
        });
        let window = NativeEditorWindow::open_with_view(name, on_resize, |raw_view, _scale| {
            let handle = unsafe { WindowHandle::from_raw(raw_view) };
            plugin
                .open_editor(handle)
                .map_err(|e| format!("{name} could not open its window: {e}"))?;
            // macOS sizes are the same on every display; a scale would enlarge the interface.
            #[cfg(not(target_os = "macos"))]
            let _ = plugin.set_editor_scale_factor(_scale as f32);
            Ok(plugin
                .attached_editor_size()
                .ok()
                .flatten()
                .or_else(|| plugin.get_editor_size().ok())
                .map(|(w, h)| (w.max(0) as u32, h.max(0) as u32)))
        })?;

        self.editor_window = Some(window);
        Ok(())
    }

    fn close_editor(&mut self) {
        if self.editor_window.is_none() {
            return;
        }
        if let Some(win) = &self.editor_window {
            win.release_view();
        }
        {
            let mut plugin = self.plugin.lock();
            if plugin.is_editor_open() {
                let _ = plugin.close_editor();
            }
        }
        if let Some(win) = self.editor_window.take() {
            win.close();
        }
    }

    fn is_editor_open(&self) -> bool {
        self.editor_window
            .as_ref()
            .is_some_and(NativeEditorWindow::is_visible)
    }

    fn editor_window(&self) -> Option<EditorWindowId> {
        self.editor_window.as_ref().map(NativeEditorWindow::id)
    }

    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>> {
        self.processor.take()
    }

    fn save_state(&self) -> Result<Vec<u8>, String> {
        match self.plugin.lock_between_blocks().save_state() {
            Err(err) if has_no_state(&err) => Ok(Vec::new()),
            result => result.map_err(|e| e.to_string()),
        }
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut plugin = self.plugin.lock();
        plugin.load_state(bytes).map_err(|e| e.to_string())
    }

    fn parameters(&self) -> Vec<PluginParamInfo> {
        // VST3 `ParameterInfo` flags: kIsReadOnly, kIsHidden, kIsProgramChange.
        const READ_ONLY: u32 = 1 << 1;
        const HIDDEN: u32 = 1 << 4;
        const PROGRAM_CHANGE: u32 = 1 << 15;
        let plugin = self.plugin.lock_between_blocks();
        let Ok(params) = plugin.get_parameters() else {
            return Vec::new();
        };
        params
            .into_iter()
            .filter(|p| {
                p.can_automate
                    && !p.is_read_only
                    && p.flags & (READ_ONLY | HIDDEN | PROGRAM_CHANGE) == 0
            })
            .map(|p| PluginParamInfo {
                id: p.id,
                bipolar: p.step_count == 0 && looks_bipolar(&p.name, p.default),
                name: p.name,
                group: self.param_groups.get(&p.unit_id).cloned().unwrap_or_default(),
                unit: p.unit,
                step_count: p.step_count.max(0) as u32,
                default_normalized: p.default.clamp(0.0, 1.0),
                value_normalized: p.value.clamp(0.0, 1.0),
            })
            .collect()
    }

    fn set_parameters(&mut self, values: &[(u32, f64)]) -> Result<(), String> {
        let mut plugin = self.plugin.lock_between_blocks();
        let set = |plugin: &mut Vst3Plugin| {
            values.iter().try_for_each(|&(id, value)| {
                plugin
                    .set_parameter(id, value.clamp(0.0, 1.0))
                    .map_err(|e| e.to_string())
            })
        };
        set(&mut plugin)?;
        // A block without samples hands the values to the part of the plugin that saves them,
        // also while it is bypassed and gets no audio.
        let layout = plugin.audio_bus_layout().map_err(|e| e.to_string())?;
        let mut no_audio = BusAudioBuffers::new(&layout, 0, self.sample_rate);
        let _ = plugin.process_bus_audio(&mut no_audio);
        // Not every plugin accepts that, so the next real block brings them again.
        set(&mut plugin)
    }

    fn show_parameter(&mut self, id: u32, normalized: f64) {
        // Also reaches the controller, which the window belongs to.
        let _ = self.plugin.lock_between_blocks().set_parameter(id, normalized.clamp(0.0, 1.0));
    }

    fn show_automation(&mut self, ids: &[u32]) {
        // The values the audio thread has set wait for the main thread to use the controller.
        if let Some(&id) = ids.first() {
            let _ = self.plugin.lock_between_blocks().get_parameter(id);
        }
    }

    fn parameter_text(&self, id: u32, normalized: f64) -> Option<String> {
        self.plugin.lock().format_parameter(id, normalized).ok()
    }

    fn parameter_texts(&self, values: &[(u32, f64)]) -> Vec<Option<String>> {
        let plugin = self.plugin.lock_between_blocks();
        values.iter().map(|&(id, value)| plugin.format_parameter(id, value).ok()).collect()
    }
}

/// Whether saving failed only because the plugin has nothing to save (`kNotImplemented`, which is
/// what the VST3 SDK answers unless a plugin says otherwise).
fn has_no_state(err: &vst3_host::Error) -> bool {
    const NOT_IMPLEMENTED: i32 = if cfg!(windows) { 0x8000_4001_u32 as i32 } else { 3 };
    // `vst3-host` offers the result code only as part of the message.
    let message = format!("Plugin does not provide state (getState: {NOT_IMPLEMENTED:#x})");
    matches!(err, vst3_host::Error::Other(text) if *text == message)
}

impl Drop for Vst3HostedInstance {
    fn drop(&mut self) {
        self.close_editor();
    }
}

struct Vst3AudioProcessor {
    plugin: Arc<BlockLock<Vst3Plugin>>,
    layout: AudioBusLayout,
    bus_buffers: BusAudioBuffers,
    has_midi_output: bool,
    output_events: Option<OutputEventConsumer>,
    sample_rate: f64,
    max_block_size: usize,
    last_bpm: f64,
    last_playing: Option<bool>,
    /// 0 before the first block.
    last_beats_per_bar: u32,
    /// Automation values queued by `set_parameter`, applied at the next block start.
    param_queue: ParamChangeQueue,
    /// MIDI of blocks skipped while the main thread used the plugin, delivered first in the next.
    missed_midi: MidiBuffer,
}

impl Vst3AudioProcessor {
    fn resize_buffers_for_frames(bus_buffers: &mut BusAudioBuffers, frames: usize) {
        if bus_buffers.block_size == frames {
            return;
        }
        bus_buffers.block_size = frames;
        for bus in bus_buffers
            .inputs
            .iter_mut()
            .chain(bus_buffers.outputs.iter_mut())
        {
            for ch in &mut bus.channels {
                ch.resize(frames, 0.0);
            }
        }
    }
}

impl AudioProcessor for Vst3AudioProcessor {
    fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        let max_block = max_block_size.max(64);
        let changed = (self.sample_rate - sample_rate).abs() > f64::EPSILON
            || self.max_block_size != max_block;
        self.sample_rate = sample_rate;
        self.max_block_size = max_block;
        if changed {
            let mut plugin = self.plugin.lock();
            let _ = plugin.stop_processing();
            let _ = plugin.reconfigure(sample_rate, max_block);
            if let Ok(layout) = plugin.audio_bus_layout() {
                self.layout = layout;
            }
            let _ = plugin.start_processing();
            self.bus_buffers = BusAudioBuffers::new(&self.layout, max_block, sample_rate);
        }
    }

    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi: &[MidiEvent],
        midi_out: &mut MidiBuffer,
        context: &ProcessContext,
    ) {
        let frames = left.len().min(right.len()).min(self.max_block_size);
        if frames == 0 {
            return;
        }

        let Some(mut plugin) = self.plugin.try_lock_for_block() else {
            keep_midi(&mut self.missed_midi, midi);
            if self.has_midi_output {
                midi_out.mark_replaced();
            }
            return;
        };

        Self::resize_buffers_for_frames(&mut self.bus_buffers, frames);

        // Zero output buses and any auxiliary/unused input channels without redundantly
        // clearing the main stereo input channels we are about to overwrite below.
        for out_bus in &mut self.bus_buffers.outputs {
            for ch in &mut out_bus.channels {
                ch[..frames].fill(0.0);
            }
        }
        if let Some((main, others)) = self.bus_buffers.inputs.split_first_mut() {
            write_input(&mut main.channels, &left[..frames], &right[..frames]);
            for ch in others.iter_mut().flat_map(|bus| &mut bus.channels) {
                ch[..frames].fill(0.0);
            }
        }

        // Transport (only notify plugin host wrapper when values change)
        let clamped_bpm = context.bpm.max(1.0);
        if (self.last_bpm - clamped_bpm).abs() > 1e-6 {
            let _ = plugin.set_tempo(clamped_bpm);
            self.last_bpm = clamped_bpm;
        }
        if self.last_playing != Some(context.is_playing) {
            let _ = plugin.set_playing(context.is_playing);
            self.last_playing = Some(context.is_playing);
        }
        if self.last_beats_per_bar != context.beats_per_bar {
            let _ = plugin.set_time_signature(context.beats_per_bar as i32, 4);
            self.last_beats_per_bar = context.beats_per_bar;
        }
        let _ = plugin.set_transport_position(TransportPosition {
            samples: context.sample_position as i64,
            quarter_notes: context.position_beats(),
        });

        // Host automation (sample-accurate at the block start).
        for &(id, value) in self.param_queue.as_slice() {
            let _ = plugin.set_parameter_at(id, value, 0);
        }
        self.param_queue.clear();

        // MIDI events
        for ev in self.missed_midi.as_slice().iter().chain(midi) {
            let offset = ev.sample_offset.min(frames.saturating_sub(1) as u32) as i32;
            let _ = plugin.send_midi_event_at(to_vst3(ev.kind), offset);
        }
        self.missed_midi.clear();

        let res = plugin.process_bus_audio(&mut self.bus_buffers);
        drop(plugin);

        match res {
            Ok(()) => {
                if let Some(out_bus) = self.bus_buffers.outputs.first() {
                    read_output(&out_bus.channels, &mut left[..frames], &mut right[..frames]);
                }
                if self.has_midi_output {
                    midi_out.mark_replaced();
                }
                if let Some(ref out_events) = self.output_events {
                    let max_offset = frames.saturating_sub(1) as i32;
                    while let Some(ev) = out_events.pop() {
                        let offset = ev.sample_offset.clamp(0, max_offset) as u32;
                        if let Some(kind) = ev.to_midi().and_then(from_vst3) {
                            midi_out.push(MidiEvent { sample_offset: offset, kind });
                        }
                    }
                }
            }
            Err(_) => {
                if !self.bus_buffers.outputs.is_empty() {
                    left[..frames].fill(0.0);
                    right[..frames].fill(0.0);
                }
                if let Some(ref out_events) = self.output_events {
                    while out_events.pop().is_some() {}
                }
            }
        }
    }

    fn reset(&mut self) {
        self.bus_buffers.clear();
    }

    fn set_parameter(&mut self, param_id: u32, normalized: f64) {
        self.param_queue.push(param_id, normalized);
    }
}

fn to_vst3(kind: MidiEventKind) -> Vst3MidiEvent {
    let channel = MidiChannel::from_index(kind.channel() & 0x0F).unwrap_or(MidiChannel::Ch1);
    match kind {
        MidiEventKind::NoteOn { note, velocity, .. } => {
            Vst3MidiEvent::NoteOn { channel, note: note & 0x7F, velocity: velocity & 0x7F }
        }
        MidiEventKind::NoteOff { note, velocity, .. } => {
            Vst3MidiEvent::NoteOff { channel, note: note & 0x7F, velocity: velocity & 0x7F }
        }
        MidiEventKind::ControlChange { controller, value, .. } => Vst3MidiEvent::ControlChange {
            channel,
            controller: controller & 0x7F,
            value: value & 0x7F,
        },
        MidiEventKind::PitchBend { value, .. } => {
            Vst3MidiEvent::PitchBend { channel, value: value & 0x3FFF }
        }
        MidiEventKind::ChannelPressure { value, .. } => {
            Vst3MidiEvent::ChannelAftertouch { channel, pressure: value & 0x7F }
        }
        MidiEventKind::PolyPressure { note, value, .. } => {
            Vst3MidiEvent::PolyAftertouch { channel, note: note & 0x7F, pressure: value & 0x7F }
        }
    }
}

fn from_vst3(event: Vst3MidiEvent) -> Option<MidiEventKind> {
    let index = |channel: MidiChannel| channel.as_index() & 0x0F;
    Some(match event {
        Vst3MidiEvent::NoteOn { channel, note, velocity } if velocity > 0 => {
            MidiEventKind::NoteOn {
                channel: index(channel),
                note: note & 0x7F,
                velocity: velocity & 0x7F,
            }
        }
        Vst3MidiEvent::NoteOn { channel, note, velocity }
        | Vst3MidiEvent::NoteOff { channel, note, velocity } => MidiEventKind::NoteOff {
            channel: index(channel),
            note: note & 0x7F,
            velocity: velocity & 0x7F,
        },
        Vst3MidiEvent::ControlChange { channel, controller, value } => {
            MidiEventKind::ControlChange {
                channel: index(channel),
                controller: controller & 0x7F,
                value: value & 0x7F,
            }
        }
        Vst3MidiEvent::PitchBend { channel, value } => {
            MidiEventKind::PitchBend { channel: index(channel), value: value & 0x3FFF }
        }
        Vst3MidiEvent::ChannelAftertouch { channel, pressure } => {
            MidiEventKind::ChannelPressure { channel: index(channel), value: pressure & 0x7F }
        }
        Vst3MidiEvent::PolyAftertouch { channel, note, pressure } => MidiEventKind::PolyPressure {
            channel: index(channel),
            note: note & 0x7F,
            value: pressure & 0x7F,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_state_is_not_a_failure() {
        let error = |code: i32| {
            let text = format!("Plugin does not provide state (getState: {code:#x})");
            vst3_host::Error::Other(text)
        };
        let not_implemented = if cfg!(windows) { i32::MIN + 0x4001 } else { 3 };
        assert!(has_no_state(&error(not_implemented)));
        assert!(!has_no_state(&error(4)), "an internal error is a failure");
    }

    #[test]
    fn units_become_groups_of_parameters() {
        let unit = |id, parent_id, name: &str| PluginUnit {
            id,
            parent_id,
            name: name.into(),
            ..Default::default()
        };
        let groups = param_groups(&[
            unit(0, -1, "Root"),
            unit(1, 0, "Osc"),
            unit(2, 1, "Shape "),
            unit(3, 77, "Lost"),
            unit(4, 5, "Chicken"),
            unit(5, 4, "Egg"),
        ]);
        assert_eq!(groups.get(&0), None);
        assert_eq!(groups[&1], "Osc");
        assert_eq!(groups[&2], "Osc/Shape");
        assert_eq!(groups[&3], "Lost");
        assert!(groups[&4].ends_with("Egg/Chicken"), "{}", groups[&4]);
    }

    #[test]
    fn midi_survives_the_way_there_and_back() {
        for kind in crate::plugin_io::every_midi_kind() {
            assert_eq!(from_vst3(to_vst3(kind)), Some(kind));
        }
    }
}
