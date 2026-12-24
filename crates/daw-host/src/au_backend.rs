//! Audio Units (macOS), hosted with `truce-rack-au`.

use std::path::Path;
use std::sync::Arc;

use daw_core::audio::{AudioProcessor, MidiBuffer, MidiEvent, MidiEventKind, ParamChangeQueue};
use daw_core::plugin::{
    EditorWindowId, PluginDescriptor, PluginFormat, PluginInstance, PluginKind, PluginParamInfo,
    PluginScanConfig,
};
use truce_rack::au::AuScanner;
use truce_rack::core::buffer::{AudioBuffer, BusRange};
use truce_rack::core::bus::{BusLayout, ChannelConfig};
use truce_rack::core::editor::WindowHandle;
use truce_rack::core::events::{Event, EventBody, EventList, MidiData};
use truce_rack::core::info::{ParameterFlags, PluginCategory, PluginInfo};
use truce_rack::core::plugin::{Plugin, ProcessContext, ProcessStatus};
use truce_rack::core::scanner::PluginScanner as _;
use truce_rack::core::transport::TransportInfo;

use crate::audio_unit::{self, AudioUnitRef};
use crate::block_lock::{BlockLock, MISSED_MIDI, keep_midi};
use crate::editor::NativeEditorWindow;
use crate::format::{FormatBackend, ScanTarget, ScannedPlugin};

/// Stands for all Audio Units that macOS knows of. It keeps that list itself; reading it does not
/// load any plugin.
const INSTALLED: &str = "Audio Units";

pub(crate) struct AudioUnits;

impl FormatBackend for AudioUnits {
    fn format(&self) -> PluginFormat {
        PluginFormat::AudioUnit
    }

    fn targets(&self, config: &PluginScanConfig) -> Vec<ScanTarget> {
        let installed = config.scan_au_registry.then(|| ScanTarget {
            format: self.format(),
            path: INSTALLED.into(),
        });
        installed.into_iter().collect()
    }

    fn scan(&self, path: &Path) -> Result<Vec<ScannedPlugin>, String> {
        let installed = scan_installed()?;
        if path == Path::new(INSTALLED) {
            return Ok(installed);
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let bundle = canonical(path);
        let matched: Vec<_> = installed
            .into_iter()
            .filter(|p| {
                (!p.path.as_os_str().is_empty() && canonical(&p.path) == bundle)
                    || (!stem.is_empty() && p.name.to_ascii_lowercase().contains(&stem))
            })
            .collect();
        if matched.is_empty() {
            return Err(format!(
                "{} is not registered with macOS as an Audio Unit",
                path.display()
            ));
        }
        Ok(matched)
    }

    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        plugin: &ScannedPlugin,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Box<dyn PluginInstance>, String> {
        // The scanner finds the plugin by its id alone.
        let info = PluginInfo {
            name: plugin.name.clone(),
            vendor: plugin.vendor.clone(),
            version: 0,
            category: match plugin.kind {
                PluginKind::Instrument => PluginCategory::Instrument,
                PluginKind::NoteEffect => PluginCategory::NoteEffect,
                PluginKind::Effect => PluginCategory::Effect,
            },
            path: plugin.path.clone(),
            unique_id: plugin.unique_id.clone(),
            format: "au",
            has_editor: false,
            accepts_midi: plugin.kind != PluginKind::Effect,
        };
        let unit = AuScanner::new().load(&info).map_err(|e| e.to_string())?;
        let unit_ref = AudioUnitRef::of(&unit);
        let mut unit: Box<dyn Plugin<f32>> = Box::new(unit);
        let layout = select_layout(unit.as_ref(), descriptor.kind);
        unit.activate(layout.clone(), sample_rate, max_block_size)
            .map_err(|e| e.to_string())?;

        let shared = Arc::new(BlockLock::new(unit));
        let processor =
            AuAudioProcessor::new(Arc::clone(&shared), layout, sample_rate, max_block_size);
        Ok(Box::new(AuHostedInstance {
            descriptor: descriptor.clone(),
            plugin: shared,
            unit: unit_ref,
            processor: Some(Box::new(processor)),
            editor_window: None,
        }))
    }
}

fn scan_installed() -> Result<Vec<ScannedPlugin>, String> {
    let found = AuScanner::new().scan().map_err(|e| e.to_string())?;
    let foreign = audio_unit::foreign_components();
    Ok(found
        .into_iter()
        .map(|info| ScannedPlugin {
            format: PluginFormat::AudioUnit,
            kind: match info.category {
                PluginCategory::Instrument => PluginKind::Instrument,
                PluginCategory::NoteEffect => PluginKind::NoteEffect,
                PluginCategory::Effect | PluginCategory::Analyzer | PluginCategory::Tool => {
                    PluginKind::Effect
                }
            },
            out_of_process: foreign.contains(&info.unique_id),
            name: info.name,
            vendor: info.vendor,
            path: info.path,
            unique_id: info.unique_id,
        })
        .collect())
}

fn select_layout(plugin: &dyn Plugin<f32>, kind: PluginKind) -> BusLayout {
    let supported = plugin.supported_layouts();
    let fits = |l: &BusLayout| {
        l.total_input_channels() as usize <= MAX_CHANNELS
            && l.total_output_channels() as usize <= MAX_CHANNELS
    };
    let preferred = supported.iter().find(|l| {
        if !fits(l) {
            return false;
        }
        let stereo_out = l
            .outputs
            .first()
            .is_some_and(|b| b.channels == ChannelConfig::Stereo);
        if !stereo_out {
            return false;
        }
        match kind {
            PluginKind::Instrument => l.inputs.is_empty(),
            PluginKind::Effect | PluginKind::NoteEffect => l
                .inputs
                .first()
                .is_some_and(|b| b.channels == ChannelConfig::Stereo),
        }
    });
    if let Some(layout) = preferred {
        return layout.clone();
    }
    supported
        .iter()
        .find(|l| {
            fits(l)
                && l.outputs
                    .first()
                    .is_some_and(|b| b.channels == ChannelConfig::Stereo)
        })
        .or_else(|| supported.iter().find(|l| fits(l)))
        .or_else(|| supported.first())
        .cloned()
        .unwrap_or_else(BusLayout::stereo)
}

struct AuHostedInstance {
    descriptor: PluginDescriptor,
    plugin: SharedPlugin,
    /// The unit inside `plugin`, valid for as long as that lives.
    unit: AudioUnitRef,
    processor: Option<Box<dyn AudioProcessor>>,
    editor_window: Option<NativeEditorWindow>,
}

impl PluginInstance for AuHostedInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn open_editor(&mut self) -> Result<(), String> {
        // Also after the user closed it: a plugin in another process shows its interface in the
        // first view it is asked for, and leaves any later one empty.
        if let Some(window) = &self.editor_window {
            window.focus();
            return Ok(());
        }

        let name = &self.descriptor.name;
        let own_view = match self.plugin.lock().editor() {
            Some(editor) => NativeEditorWindow::open_with_view(name, None, |raw_view, scale| {
                editor
                    .open(WindowHandle::NSView(raw_view), scale)
                    .map_err(|err| format!("{name} could not open its window: {err}"))?;
                editor.show();
                // `editor.size()` counts parts that are clipped, so let the view speak for itself.
                Ok(None)
            }),
            None => Err(format!("{name} has no window of its own")),
        };
        let window = own_view.or_else(|err| {
            let view = audio_unit::parameter_view(self.unit).ok_or(err)?;
            NativeEditorWindow::open_scrolling(name, view)
        })?;
        self.editor_window = Some(window);
        Ok(())
    }

    fn close_editor(&mut self) {
        if self.editor_window.is_none() {
            return;
        }
        if let Some(window) = &self.editor_window {
            window.release_view();
        }
        {
            let mut plugin = self.plugin.lock();
            if let Some(editor) = plugin.editor()
                && editor.is_open()
            {
                editor.close();
            }
        }
        if let Some(window) = self.editor_window.take() {
            window.close();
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
        let plugin = self.plugin.lock_between_blocks();
        plugin.save_state().map_err(|e| e.to_string())
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut plugin = self.plugin.lock();
        plugin.load_state(bytes).map_err(|e| e.to_string())
    }

    fn parameters(&self) -> Vec<PluginParamInfo> {
        let plugin = self.plugin.lock_between_blocks();
        au_parameters(plugin.as_ref())
    }

    fn set_parameters(&mut self, values: &[(u32, f64)]) -> Result<(), String> {
        let mut plugin = self.plugin.lock_between_blocks();
        au_set_parameters(plugin.as_mut(), values)
    }

    fn parameter_text(&self, id: u32, normalized: f64) -> Option<String> {
        au_parameter_text(self.plugin.lock().as_ref(), id, normalized)
    }
}

impl Drop for AuHostedInstance {
    fn drop(&mut self) {
        self.close_editor();
    }
}

/// Maximum total input or output channels supported without heap allocation
/// on the audio thread.
const MAX_CHANNELS: usize = 16;

/// Shared handle to a live `truce-rack` plugin instance.
type SharedPlugin = Arc<BlockLock<Box<dyn Plugin<f32>>>>;

/// Zero-allocation, non-blocking `daw_core::AudioProcessor` backed by a
/// `truce-rack` plugin.
///
/// Uses `try_lock()` on the shared plugin mutex so the audio thread never
/// blocks if the UI thread is momentarily opening or closing the plugin editor.
/// During contention, stereo audio passes through unmodified and MIDI is kept for the next block.
struct AuAudioProcessor {
    plugin: SharedPlugin,
    layout: BusLayout,
    sample_rate: f64,
    max_block_size: usize,
    in_bus_ranges: Vec<BusRange>,
    out_bus_ranges: Vec<BusRange>,
    total_in_channels: usize,
    total_out_channels: usize,
    /// Flat planar input scratch buffer: `total_in_channels * max_block_size`.
    in_buf: Vec<f32>,
    /// Flat planar output scratch buffer: `total_out_channels * max_block_size`.
    out_buf: Vec<f32>,
    /// Pre-allocated input event list (32 inline events, no heap alloc).
    in_events: EventList,
    /// Pre-allocated output event sink passed in `ProcessContext`.
    out_events: EventList,
    /// Parameter id -> (index, native range), sorted by id for RT binary search.
    param_ranges: Vec<AuParamRange>,
    /// Automation values queued by `set_parameter`, applied at the next block start.
    param_queue: ParamChangeQueue,
    /// MIDI of blocks skipped during contention, delivered first in the next one.
    missed_midi: MidiBuffer,
}

/// Native value range of a `truce-rack` parameter.
#[derive(Debug, Clone, Copy)]
struct AuParamRange {
    id: u32,
    index: usize,
    min: f64,
    max: f64,
    stepped: bool,
}

impl AuParamRange {
    #[inline]
    fn to_plain(self, normalized: f64) -> f64 {
        let v = self.min + normalized.clamp(0.0, 1.0) * (self.max - self.min);
        if self.stepped { v.round() } else { v }
    }

    #[inline]
    fn to_normalized(self, plain: f64) -> f64 {
        let span = self.max - self.min;
        if span.abs() < f64::EPSILON {
            0.0
        } else {
            ((plain - self.min) / span).clamp(0.0, 1.0)
        }
    }
}

fn au_param_ranges(plugin: &dyn Plugin<f32>) -> Vec<AuParamRange> {
    let mut out: Vec<AuParamRange> = (0..plugin.parameter_count())
        .filter_map(|index| {
            let info = plugin.parameter_info(index).ok()?;
            Some(AuParamRange {
                id: info.id,
                index,
                min: info.min,
                max: info.max,
                stepped: info.step_count > 1,
            })
        })
        .collect();
    out.sort_by_key(|r| r.id);
    out
}

/// User-facing automatable parameters of a `truce-rack` plugin (main thread).
fn au_parameters(plugin: &dyn Plugin<f32>) -> Vec<PluginParamInfo> {
    (0..plugin.parameter_count())
        .filter_map(|index| {
            let info = plugin.parameter_info(index).ok()?;
            if info
                .flags
                .intersects(ParameterFlags::HIDDEN | ParameterFlags::READ_ONLY)
            {
                return None;
            }
            let range = AuParamRange {
                id: info.id,
                index,
                min: info.min,
                max: info.max,
                stepped: info.step_count > 1,
            };
            let value = plugin.parameter_value(index).unwrap_or(info.default);
            let span = (info.max - info.min).abs();
            Some(PluginParamInfo {
                id: info.id,
                name: info.name,
                group: String::new(),
                unit: info.unit,
                // truce-rack counts distinct values; automation counts gaps between them.
                step_count: info.step_count.saturating_sub(1),
                bipolar: info.step_count <= 1
                    && info.min < 0.0
                    && info.max > 0.0
                    && (info.min + info.max).abs() <= span * 0.01,
                default_normalized: range.to_normalized(info.default),
                value_normalized: range.to_normalized(value),
            })
        })
        .collect()
}

/// Set parameters from the main thread (AudioUnit parameters are thread-safe to set).
fn au_set_parameters(
    plugin: &mut dyn Plugin<f32>,
    values: &[(u32, f64)],
) -> Result<(), String> {
    let ranges = au_param_ranges(plugin);
    for &(id, value) in values {
        let range = ranges
            .binary_search_by_key(&id, |r| r.id)
            .map(|pos| ranges[pos])
            .map_err(|_| format!("unknown parameter {id}"))?;
        plugin
            .set_parameter(range.index, range.to_plain(value))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn au_parameter_text(
    plugin: &dyn Plugin<f32>,
    id: u32,
    normalized: f64,
) -> Option<String> {
    let range = au_param_ranges(plugin).into_iter().find(|r| r.id == id)?;
    let plain = range.to_plain(normalized);
    // Most AudioUnits leave formatting to the host.
    plugin
        .parameter_value_string(range.index, plain)
        .ok()
        .or_else(|| {
            let unit = plugin.parameter_info(range.index).ok()?.unit;
            Some(format!("{plain:.2} {unit}").trim_end().to_string())
        })
}

impl AuAudioProcessor {
    fn new(
        plugin: SharedPlugin,
        layout: BusLayout,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Self {
        let param_ranges = au_param_ranges(plugin.lock().as_ref());
        let (in_bus_ranges, total_in_channels) = build_bus_ranges(&layout.inputs);
        let (out_bus_ranges, total_out_channels) = build_bus_ranges(&layout.outputs);
        let max_block = max_block_size.max(1);

        Self {
            plugin,
            layout,
            sample_rate,
            max_block_size: max_block,
            in_bus_ranges,
            out_bus_ranges,
            total_in_channels,
            total_out_channels,
            in_buf: vec![0.0; total_in_channels * max_block],
            out_buf: vec![0.0; total_out_channels * max_block],
            in_events: EventList::new(),
            out_events: EventList::new(),
            param_ranges,
            param_queue: ParamChangeQueue::new(),
            missed_midi: MidiBuffer::with_capacity(MISSED_MIDI),
        }
    }
}

fn build_bus_ranges(buses: &[truce_rack::core::bus::Bus]) -> (Vec<BusRange>, usize) {
    let mut ranges = Vec::with_capacity(buses.len());
    let mut offset = 0usize;
    for bus in buses {
        let count = bus.channels.count() as usize;
        ranges.push(BusRange::new(offset, count));
        offset += count;
    }
    (ranges, offset)
}

impl AudioProcessor for AuAudioProcessor {
    fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        let max_block = max_block_size.max(1);
        let config_changed = (self.sample_rate - sample_rate).abs() > f64::EPSILON
            || self.max_block_size != max_block;

        self.sample_rate = sample_rate;
        self.max_block_size = max_block;
        self.in_buf.resize(self.total_in_channels * max_block, 0.0);
        self.in_buf.fill(0.0);
        self.out_buf
            .resize(self.total_out_channels * max_block, 0.0);
        self.out_buf.fill(0.0);
        self.in_events.clear();
        self.out_events.clear();

        if config_changed {
            let mut plugin = self.plugin.lock();
            if plugin.is_active() {
                plugin.deactivate();
            }
            let _ = plugin.activate(self.layout.clone(), sample_rate, max_block);
        }
    }

    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi: &[MidiEvent],
        midi_out: &mut MidiBuffer,
        bpm: f64,
        is_playing: bool,
        sample_position: u64,
    ) {
        let frames = left.len().min(right.len()).min(self.max_block_size);
        if frames == 0 {
            return;
        }

        // Guard against unsupported huge channel counts without allocating.
        if self.total_in_channels > MAX_CHANNELS || self.total_out_channels > MAX_CHANNELS {
            return;
        }

        // Non-blocking lock: if the UI thread is briefly opening/closing the
        // editor, pass audio through cleanly without stalling the audio thread.
        let Some(mut plugin) = self.plugin.try_lock_for_block() else {
            keep_midi(&mut self.missed_midi, midi);
            return;
        };

        // Host automation at the block start (AU parameters are thread-safe to set here).
        for &(id, value) in self.param_queue.as_slice() {
            if let Ok(pos) = self.param_ranges.binary_search_by_key(&id, |r| r.id) {
                let range = self.param_ranges[pos];
                let _ = plugin.set_parameter(range.index, range.to_plain(value));
            }
        }
        self.param_queue.clear();

        let stride = self.max_block_size;

        // Populate planar input scratch buffers from stereo input slices.
        if self.total_in_channels >= 2 {
            self.in_buf[..frames].copy_from_slice(&left[..frames]);
            self.in_buf[stride..stride + frames].copy_from_slice(&right[..frames]);
        } else if self.total_in_channels == 1 {
            let mono_in = &mut self.in_buf[..frames];
            for i in 0..frames {
                mono_in[i] = 0.5 * (left[i] + right[i]);
            }
        }

        // Build stack-allocated input slice array (zero heap allocations).
        let mut in_slices: [&[f32]; MAX_CHANNELS] = [&[]; MAX_CHANNELS];
        for (slot, chunk) in in_slices
            .iter_mut()
            .take(self.total_in_channels)
            .zip(self.in_buf.chunks_exact(stride))
        {
            *slot = &chunk[..frames];
        }

        // Build stack-allocated output slice array and zero output scratch.
        let mut out_slices: [&mut [f32]; MAX_CHANNELS] = std::array::from_fn(|_| &mut [][..]);
        for (slot, chunk) in out_slices
            .iter_mut()
            .take(self.total_out_channels)
            .zip(self.out_buf.chunks_exact_mut(stride))
        {
            let slice = &mut chunk[..frames];
            slice.fill(0.0);
            *slot = slice;
        }

        // Convert incoming MIDI events into the pre-allocated EventList.
        self.in_events.clear();
        self.out_events.clear();
        for ev in self.missed_midi.as_slice().iter().chain(midi) {
            let data = match ev.kind {
                MidiEventKind::NoteOn {
                    channel,
                    note,
                    velocity,
                } => MidiData::NoteOn {
                    channel: channel & 0x0F,
                    note: note & 0x7F,
                    velocity: velocity & 0x7F,
                },
                MidiEventKind::NoteOff {
                    channel,
                    note,
                    velocity,
                } => MidiData::NoteOff {
                    channel: channel & 0x0F,
                    note: note & 0x7F,
                    velocity: velocity & 0x7F,
                },
                MidiEventKind::ControlChange {
                    channel,
                    controller,
                    value,
                } => MidiData::ControlChange {
                    channel: channel & 0x0F,
                    controller: controller & 0x7F,
                    value: value & 0x7F,
                },
            };
            // Cap at inline SmallVec capacity (32) so the RT audio thread never spills to the heap.
            if self.in_events.len() >= 32 {
                break;
            }
            self.in_events.push(Event {
                sample_offset: ev.sample_offset.min(frames.saturating_sub(1) as u32),
                body: EventBody::Midi(data),
            });
        }

        self.missed_midi.clear();

        let song_position_beats = if self.sample_rate > 0.0 && bpm > 0.0 {
            Some((sample_position as f64 / self.sample_rate) * (bpm / 60.0))
        } else {
            None
        };
        let bar_start_beats = song_position_beats.map(|beats| (beats / 4.0).floor() * 4.0);

        let transport = TransportInfo {
            tempo_bpm: Some(bpm),
            time_signature: Some((4, 4)),
            song_position_beats,
            song_position_samples: Some(sample_position as i64),
            bar_start_beats,
            playing: is_playing,
            recording: false,
            loop_active: false,
        };

        let mut buffer = AudioBuffer::new(
            &in_slices[..self.total_in_channels],
            &mut out_slices[..self.total_out_channels],
            frames,
            &self.in_bus_ranges,
            &self.out_bus_ranges,
        );

        let mut context = ProcessContext {
            sample_rate: self.sample_rate,
            max_block_size: self.max_block_size,
            transport: Some(transport),
            output_events: &mut self.out_events,
        };

        let result = plugin.process(&mut buffer, &self.in_events, &mut context);
        drop(plugin);

        match result {
            Ok(ProcessStatus::Error) | Err(_) => {
                // On hard plugin error, silence output to protect speakers.
                left[..frames].fill(0.0);
                right[..frames].fill(0.0);
            }
            Ok(_) => {
                if self.total_out_channels >= 2 {
                    left[..frames].copy_from_slice(&self.out_buf[..frames]);
                    right[..frames].copy_from_slice(&self.out_buf[stride..stride + frames]);
                } else if self.total_out_channels == 1 {
                    let mono_out = &self.out_buf[..frames];
                    left[..frames].copy_from_slice(mono_out);
                    right[..frames].copy_from_slice(mono_out);
                }
                // NOTE: `truce-rack-au` does not yet wire `kAudioUnitProperty_MIDIOutputCallback`
                // into `context.output_events`, so `self.out_events` is empty for AU MIDI effects.
                // Do not unconditionally call `midi_out.mark_replaced()` here or AU `aumi`
                // plugins would swallow all incoming MIDI. If `self.out_events` does contain
                // events (e.g. once upstream adds callback support), `midi_out.push(...)` marks
                // the buffer replaced automatically.
                for ev in self.out_events.iter() {
                    let offset = ev.sample_offset.min(frames.saturating_sub(1) as u32);
                    if let EventBody::Midi(data) = ev.body {
                        let kind = match data {
                            MidiData::NoteOn {
                                channel,
                                note,
                                velocity,
                            } => Some(MidiEventKind::NoteOn {
                                channel: channel & 0x0F,
                                note: note & 0x7F,
                                velocity: velocity & 0x7F,
                            }),
                            MidiData::NoteOff {
                                channel,
                                note,
                                velocity,
                            } => Some(MidiEventKind::NoteOff {
                                channel: channel & 0x0F,
                                note: note & 0x7F,
                                velocity: velocity & 0x7F,
                            }),
                            MidiData::ControlChange {
                                channel,
                                controller,
                                value,
                            } => Some(MidiEventKind::ControlChange {
                                channel: channel & 0x0F,
                                controller: controller & 0x7F,
                                value: value & 0x7F,
                            }),
                            _ => None,
                        };
                        if let Some(kind) = kind {
                            midi_out.push(MidiEvent {
                                sample_offset: offset,
                                kind,
                            });
                        }
                    }
                }
            }
        }
    }

    fn set_parameter(&mut self, param_id: u32, normalized: f64) {
        self.param_queue.push(param_id, normalized);
    }

    fn reset(&mut self) {
        self.in_buf.fill(0.0);
        self.out_buf.fill(0.0);
        self.in_events.clear();
        self.out_events.clear();
    }
}
