//! CLAP hosting backend backed by `clack-host` + `clack-extensions`.
//!
//! Provides a spec-compliant `clap_host`, multi-port audio buffer setup,
//! MIDI + transport events, state save/load, and native GUI embedding.

use std::ffi::{CStr, CString, c_void};
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};

#[cfg(target_os = "macos")]
use block2::RcBlock;
use clack_extensions::audio_ports::{AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::gui::{GuiApiType, GuiConfiguration, GuiSize, HostGui, HostGuiImpl, PluginGui, Window as ClapWindow};
use clack_extensions::note_ports::PluginNotePorts;
use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags, PluginParams};
use clack_extensions::state::PluginState;
use clack_host::events::event_types::{
    MidiEvent as ClapMidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent, TransportEvent,
    TransportFlags,
};
use clack_host::events::spaces::CoreEventSpace;
use clack_host::events::{EventFlags, EventHeader, Match, Pckn};
use clack_host::prelude::*;
use clack_host::utils::{BeatTime, SecondsTime};
use daw_core::audio::{AudioProcessor, MidiBuffer, MidiEvent, MidiEventKind, ParamChangeQueue};
use daw_core::plugin::{
    EditorWindowId, PluginDescriptor, PluginInstance as DawPluginInstance, PluginParamInfo,
};
#[cfg(target_os = "macos")]
use dispatch2::{
    _dispatch_source_type_data_add, DispatchObject as _, DispatchQueue, DispatchRetained,
    DispatchSource,
};
use parking_lot::Mutex;

use crate::editor::{NativeEditorWindow, ResizeHandler};
use crate::host::ScannedPluginRecord;

/// Longest parameter display text requested from a plugin, in bytes.
const PARAM_TEXT_CAPACITY: usize = 256;

type SharedInstance = Arc<Mutex<PluginInstance<DawClapHost>>>;

struct DawClapHost;
struct DawClapShared(Arc<MainThreadCallback>);
struct DawClapMainThread;
struct DawClapAudioProcessor;

impl SharedHandler<'_> for DawClapShared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {
        self.0.request();
    }
}

/// Plugins may rely on this extension being there, and crash without it (`nice-plug` does).
impl HostGuiImpl for DawClapShared {
    fn resize_hints_changed(&self) {}

    /// The plugin now resizes its view, and `NativeEditorWindow` follows that.
    fn request_resize(&self, _new_size: GuiSize) -> Result<(), HostError> {
        Ok(())
    }

    fn request_show(&self) -> Result<(), HostError> {
        Err(HostError::Message("the user opens plugin windows"))
    }

    fn request_hide(&self) -> Result<(), HostError> {
        Err(HostError::Message("the user closes plugin windows"))
    }

    fn closed(&self, _was_destroyed: bool) {}
}

/// Lets a plugin ask from any thread to be called on the main thread. Plugins also ask while they
/// process audio, so asking must not allocate.
struct MainThreadCallback {
    /// Set once the plugin exists; it may ask before.
    instance: Arc<OnceLock<WeakInstance>>,
    // Editors are not available elsewhere yet, and neither is the main queue.
    #[cfg(target_os = "macos")]
    wake: DispatchRetained<DispatchSource>,
}

struct WeakInstance(Weak<Mutex<PluginInstance<DawClapHost>>>);

// SAFETY: only upgraded on the main thread, in `WeakInstance::call`.
unsafe impl Send for WeakInstance {}
unsafe impl Sync for WeakInstance {}

impl MainThreadCallback {
    #[cfg(target_os = "macos")]
    fn new() -> Self {
        let instance = Arc::new(OnceLock::<WeakInstance>::new());
        let handler = {
            let instance = Arc::clone(&instance);
            RcBlock::new(move || {
                if let Some(instance) = instance.get() {
                    instance.call();
                }
            })
        };
        // SAFETY: sources of this type take neither a handle nor a mask. The source keeps a copy
        // of the handler, which only runs on the main thread and may be sent there.
        let wake = unsafe {
            let wake = DispatchSource::new(
                (&raw const _dispatch_source_type_data_add).cast_mut(),
                0,
                0,
                Some(DispatchQueue::main()),
            );
            wake.set_event_handler_with_block(RcBlock::as_ptr(&handler));
            wake
        };
        wake.activate();
        Self { instance, wake }
    }

    #[cfg(not(target_os = "macos"))]
    fn new() -> Self {
        Self {
            instance: Arc::default(),
        }
    }

    fn request(&self) {
        // Requests made before the main thread gets to them count as one.
        #[cfg(target_os = "macos")]
        self.wake.merge_data(1);
    }
}

#[cfg(target_os = "macos")]
impl Drop for MainThreadCallback {
    fn drop(&mut self) {
        self.wake.cancel();
    }
}

#[cfg(target_os = "macos")]
impl WeakInstance {
    fn call(&self) {
        let Some(instance) = self.0.upgrade() else {
            return;
        };
        // Taken if the plugin shows a dialog in the middle of another call. It gets its turn
        // with its next request.
        if let Some(mut instance) = instance.try_lock() {
            instance.call_on_main_thread_callback();
        };
    }
}

impl MainThreadHandler<'_> for DawClapMainThread {}
impl AudioProcessorHandler<'_> for DawClapAudioProcessor {}

impl HostHandlers for DawClapHost {
    type Shared<'a> = DawClapShared;
    type MainThread<'a> = DawClapMainThread;
    type AudioProcessor<'a> = DawClapAudioProcessor;

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &Self::Shared<'_>) {
        builder.register::<HostGui>();
    }
}

/// Scan a directory for `.clap` bundles/files and return serializable plugin records.
pub(crate) fn scan_dir(dir: &Path) -> Vec<ScannedPluginRecord> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_clap = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
        if is_clap {
            out.extend(scan_bundle(&path));
        }
    }
    out
}

/// Scan a single `.clap` bundle/file and return all exported plugin descriptors.
pub(crate) fn scan_bundle(path: &Path) -> Vec<ScannedPluginRecord> {
    let Ok(entry) = (unsafe { PluginEntry::load(path) }) else {
        return Vec::new();
    };
    let Some(factory) = entry.get_plugin_factory() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for desc in factory.plugin_descriptors() {
        let Some(id) = desc.id().and_then(|c| c.to_str().ok()) else {
            continue;
        };
        let name = desc
            .name()
            .and_then(|c| c.to_str().ok())
            .unwrap_or(id)
            .to_string();
        let vendor = desc
            .vendor()
            .and_then(|c| c.to_str().ok())
            .unwrap_or("")
            .to_string();

        let is_instrument = desc
            .features()
            .any(|f| f.to_str().is_ok_and(|s| s == "instrument"));
        let is_note_effect = desc
            .features()
            .any(|f| f.to_str().is_ok_and(|s| s == "note-effect"));

        out.push(ScannedPluginRecord {
            name,
            vendor,
            version: 0,
            category: if is_instrument {
                "instrument".to_string()
            } else if is_note_effect {
                "note_effect".to_string()
            } else {
                "effect".to_string()
            },
            path: path.to_path_buf(),
            unique_id: id.to_string(),
            format: "clap".to_string(),
            has_editor: true,
            accepts_midi: is_instrument || is_note_effect,
            out_of_process: false,
        });
    }
    out
}

/// Instantiate a CLAP plugin via `clack-host`, activate it for `(sample_rate, max_block_size)`,
/// and split into a main-thread instance + real-time `AudioProcessor`.
pub(crate) fn instantiate(
    descriptor: &PluginDescriptor,
    path: &Path,
    plugin_id: &str,
    sample_rate: f64,
    max_block_size: usize,
) -> Result<ClapHostedInstance, String> {
    let entry = unsafe { PluginEntry::load(path) }
        .map_err(|e| format!("failed to load CLAP entry '{}': {e}", path.display()))?;

    let host_info = HostInfo::new(daw_core::APP_NAME, "Little Sound Devices", "", "0.1.0")
        .map_err(|e| format!("failed to construct CLAP HostInfo: {e}"))?;

    let id_cstr = CString::new(plugin_id)
        .map_err(|e| format!("invalid CLAP plugin id '{plugin_id}': {e}"))?;

    let callback = Arc::new(MainThreadCallback::new());
    let shared = DawClapShared(Arc::clone(&callback));
    let mut instance = PluginInstance::<DawClapHost>::new(
        |_| shared,
        |_| DawClapMainThread,
        &entry,
        &id_cstr,
        &host_info,
    )
    .map_err(|e| format!("failed to instantiate CLAP '{}': {e}", descriptor.name))?;

    // Query audio port channel counts so multi-bus plugins (like Sonomori's 0-in / 5-out)
    // and pure note-effect plugins (0-in / 0-out) receive exact port/channel layouts.
    let (in_port_channels, out_port_channels) = query_audio_ports(&mut instance);
    let has_note_output = query_has_note_output(&mut instance);
    // Plain ranges for converting normalized automation values on the audio thread.
    let param_ranges: Vec<ClapParamRange> = {
        let mut ranges: Vec<ClapParamRange> = query_params(&mut instance)
            .into_iter()
            .map(|p| p.range)
            .collect();
        ranges.sort_by_key(|r| r.id);
        ranges
    };

    let max_block = max_block_size.max(64);
    let config = PluginAudioConfiguration {
        sample_rate,
        min_frames_count: 1,
        max_frames_count: max_block as u32,
    };

    let stopped = instance
        .activate(|_, _| DawClapAudioProcessor, config)
        .map_err(|e| format!("failed to activate CLAP '{}': {e}", descriptor.name))?;

    let started = stopped
        .start_processing()
        .map_err(|e| format!("failed to start CLAP processing '{}': {e}", descriptor.name))?;

    let audio_proc: Arc<Mutex<Option<PluginAudioProcessor<DawClapHost>>>> =
        Arc::new(Mutex::new(Some(PluginAudioProcessor::from(started))));

    let processor = ClapAudioProcessor::new(
        Arc::clone(&audio_proc),
        in_port_channels,
        out_port_channels,
        has_note_output,
        param_ranges.clone(),
        sample_rate,
        max_block,
    );

    let instance: SharedInstance = Arc::new(Mutex::new(instance));
    let _ = callback
        .instance
        .set(WeakInstance(Arc::downgrade(&instance)));

    Ok(ClapHostedInstance {
        descriptor: descriptor.clone(),
        _entry: entry,
        instance,
        audio_proc,
        processor: Some(Box::new(processor)),
        param_ranges,
        editor_window: None,
        gui_created: false,
    })
}

/// Plain value range of a CLAP parameter (sorted by `id` for RT binary search).
#[derive(Debug, Clone, Copy)]
struct ClapParamRange {
    id: u32,
    min: f64,
    max: f64,
    stepped: bool,
}

impl ClapParamRange {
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

struct ClapParamQuery {
    range: ClapParamRange,
    info: Option<PluginParamInfo>,
}

/// Enumerate the plugin's parameters (main thread). `info` is `None` for hidden/read-only ones.
fn query_params(instance: &mut PluginInstance<DawClapHost>) -> Vec<ClapParamQuery> {
    let handle = instance.plugin_handle();
    let Some(ext) = handle.get_extension::<PluginParams>() else {
        return Vec::new();
    };
    let count = ext.count(&handle);
    let mut out = Vec::with_capacity(count as usize);
    let mut buf = ParamInfoBuffer::new();
    for i in 0..count {
        let Some(p) = ext.get_info(&handle, i, &mut buf) else {
            continue;
        };
        let id = p.id.get();
        let stepped = p.flags.contains(ParamInfoFlags::IS_STEPPED);
        let range = ClapParamRange {
            id,
            min: p.min_value,
            max: p.max_value,
            stepped,
        };
        let user_facing = !p.flags.intersects(ParamInfoFlags::IS_HIDDEN | ParamInfoFlags::IS_READONLY)
            && p.flags.contains(ParamInfoFlags::IS_AUTOMATABLE);
        let info = user_facing.then(|| {
            let name = String::from_utf8_lossy(p.name).trim().to_string();
            let default_value = p.default_value;
            let span = (p.max_value - p.min_value).abs();
            PluginParamInfo {
                id,
                name,
                group: String::from_utf8_lossy(p.module).trim_matches('/').to_string(),
                unit: String::new(),
                step_count: if stepped { span.round() as u32 } else { 0 },
                bipolar: !stepped
                    && p.min_value < 0.0
                    && p.max_value > 0.0
                    && (p.min_value + p.max_value).abs() <= span * 0.01,
                default_normalized: range.to_normalized(default_value),
                value_normalized: range.to_normalized(default_value),
            }
        });
        out.push(ClapParamQuery { range, info });
    }
    for q in &mut out {
        if let Some(info) = q.info.as_mut() {
            if let Some(v) = ClapId::from_raw(info.id).and_then(|cid| ext.get_value(&handle, cid)) {
                info.value_normalized = q.range.to_normalized(v);
            }
        }
    }
    out
}

fn query_audio_ports(instance: &mut PluginInstance<DawClapHost>) -> (Vec<usize>, Vec<usize>) {
    let mut handle = instance.plugin_handle();
    if let Some(ext) = handle.get_extension::<PluginAudioPorts>() {
        let mut buf = AudioPortInfoBuffer::new();
        let in_count = ext.count(&mut handle, true);
        let mut ins = Vec::with_capacity(in_count as usize);
        for i in 0..in_count {
            let ch = ext
                .get(&mut handle, i, true, &mut buf)
                .map(|p| p.channel_count as usize)
                .unwrap_or(2);
            ins.push(ch);
        }
        let out_count = ext.count(&mut handle, false);
        let mut outs = Vec::with_capacity(out_count as usize);
        for i in 0..out_count {
            let ch = ext
                .get(&mut handle, i, false, &mut buf)
                .map(|p| p.channel_count as usize)
                .unwrap_or(2);
            outs.push(ch);
        }
        (ins, outs)
    } else {
        (vec![2], vec![2])
    }
}

fn query_has_note_output(instance: &mut PluginInstance<DawClapHost>) -> bool {
    let mut handle = instance.plugin_handle();
    handle
        .get_extension::<PluginNotePorts>()
        .is_some_and(|ext| ext.count(&mut handle, false) > 0)
}

pub(crate) struct ClapHostedInstance {
    descriptor: PluginDescriptor,
    /// Shared with the plugin window, and used on the main thread only.
    instance: SharedInstance,
    audio_proc: Arc<Mutex<Option<PluginAudioProcessor<DawClapHost>>>>,
    processor: Option<Box<dyn AudioProcessor>>,
    param_ranges: Vec<ClapParamRange>,
    editor_window: Option<NativeEditorWindow>,
    gui_created: bool,
    // Keep the loaded dynamic library alive until after `instance` is dropped!
    _entry: PluginEntry,
}

// SAFETY: `DawPluginInstance` methods (`open_editor`, `close_editor`, `save_state`,
// `load_state`, `Drop`) are called exclusively on the main/UI thread.
unsafe impl Send for ClapHostedInstance {}

impl DawPluginInstance for ClapHostedInstance {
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

        let mut inst_guard = self.instance.lock();
        let mut handle = inst_guard.plugin_handle();
        let gui = handle.get_extension::<PluginGui>().ok_or_else(|| {
            format!("{} has no window of its own", self.descriptor.name)
        })?;

        #[cfg(target_os = "macos")]
        let api_type = GuiApiType::COCOA;
        #[cfg(target_os = "windows")]
        let api_type = GuiApiType::WIN32;
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        let api_type = GuiApiType::X11;

        let config = GuiConfiguration {
            api_type,
            is_floating: false,
        };
        if !gui.is_api_supported(&mut handle, config) {
            return Err(format!(
                "{} cannot show its window inside another app",
                self.descriptor.name
            ));
        }

        gui.create(&mut handle, config)
            .map_err(|e| format!("failed to create CLAP GUI: {e}"))?;
        self.gui_created = true;

        let on_resize = gui.can_resize(&mut handle).then(|| {
            let instance = Arc::clone(&self.instance);
            Box::new(move |width: u32, height: u32| {
                // Already locked further up if the plugin itself caused this.
                let mut instance = instance.try_lock()?;
                let mut handle = instance.plugin_handle();
                let gui = handle.get_extension::<PluginGui>()?;
                let size = gui.adjust_size(&mut handle, GuiSize { width, height })?;
                gui.set_size(&mut handle, size).ok()?;
                Some((size.width, size.height))
            }) as ResizeHandler
        });

        let window = NativeEditorWindow::open_with_view(
            &self.descriptor.name,
            on_resize,
            |raw_view: *mut c_void, _scale| {
                // Not meant for macOS, where sizes are the same on every display.
                #[cfg(not(target_os = "macos"))]
                let _ = gui.set_scale(&mut handle, _scale);
                let clap_win = build_clap_window(raw_view)?;
                unsafe { gui.set_parent(&mut handle, clap_win) }
                    .map_err(|e| format!("CLAP set_parent failed: {e}"))?;
                let _ = gui.show(&mut handle);
                let final_size = gui.get_size(&mut handle).map(|s| (s.width, s.height));
                Ok(final_size)
            },
        );

        match window {
            Ok(win) => {
                self.editor_window = Some(win);
                Ok(())
            }
            Err(err) => {
                gui.destroy(&mut handle);
                self.gui_created = false;
                Err(err)
            }
        }
    }

    fn close_editor(&mut self) {
        if let Some(win) = &self.editor_window {
            win.release_view();
        }
        if self.gui_created {
            let mut inst_guard = self.instance.lock();
            let mut handle = inst_guard.plugin_handle();
            if let Some(gui) = handle.get_extension::<PluginGui>() {
                let _ = gui.hide(&mut handle);
                gui.destroy(&mut handle);
            }
            self.gui_created = false;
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
        let mut inst_guard = self.instance.lock();
        let mut handle = inst_guard.plugin_handle();
        let Some(state) = handle.get_extension::<PluginState>() else {
            return Ok(Vec::new());
        };
        let mut bytes = Vec::new();
        state
            .save(&mut handle, &mut bytes)
            .map_err(|e| format!("CLAP save_state failed: {e}"))?;
        Ok(bytes)
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut inst_guard = self.instance.lock();
        let mut handle = inst_guard.plugin_handle();
        let Some(state) = handle.get_extension::<PluginState>() else {
            return Ok(());
        };
        let mut cursor = Cursor::new(bytes);
        state
            .load(&mut handle, &mut cursor)
            .map_err(|e| format!("CLAP load_state failed: {e}"))
    }

    fn parameters(&self) -> Vec<PluginParamInfo> {
        let mut inst_guard = self.instance.lock();
        query_params(&mut inst_guard)
            .into_iter()
            .filter_map(|q| q.info)
            .collect()
    }

    fn set_parameters(&mut self, values: &[(u32, f64)]) -> Result<(), String> {
        let mut events = EventBuffer::with_capacity(values.len());
        for &(id, value) in values {
            let range = self.param_range(id).ok_or("unknown parameter")?;
            let cid = ClapId::from_raw(id).ok_or("invalid parameter id")?;
            let plain = range.to_plain(value);
            events.push(&ParamValueEvent::new(0, cid, Pckn::match_all(), plain));
        }
        let params = self
            .instance
            .lock()
            .plugin_handle()
            .get_extension::<PluginParams>()
            .ok_or("the plugin exposes no parameters")?;

        // Holding the processor lock makes this thread the plugin's audio thread for the call,
        // as `flush` requires while the plugin is active.
        let mut guard = self.audio_proc.lock();
        let processor = guard.as_mut().ok_or("the plugin is not active")?;
        params.flush_active(
            &mut processor.plugin_handle(),
            &InputEvents::from_buffer(&events),
            &mut OutputEvents::from_buffer(&mut EventBuffer::new()),
        );
        Ok(())
    }

    fn parameter_text(&self, id: u32, normalized: f64) -> Option<String> {
        let plain = self.param_range(id)?.to_plain(normalized);
        let cid = ClapId::from_raw(id)?;
        let mut inst_guard = self.instance.lock();
        let handle = inst_guard.plugin_handle();
        let params = handle.get_extension::<PluginParams>()?;
        let mut buf = [0u8; PARAM_TEXT_CAPACITY];
        let text = params.value_to_text(&handle, cid, plain, &mut buf).ok()?;
        Some(String::from_utf8_lossy(text).into_owned())
    }
}

impl ClapHostedInstance {
    fn param_range(&self, id: u32) -> Option<ClapParamRange> {
        let pos = self.param_ranges.binary_search_by_key(&id, |r| r.id).ok()?;
        Some(self.param_ranges[pos])
    }
}

impl Drop for ClapHostedInstance {
    fn drop(&mut self) {
        self.close_editor();
        if let Some(proc) = self.audio_proc.lock().take() {
            let stopped = match proc {
                PluginAudioProcessor::Started(s) => s.stop_processing(),
                PluginAudioProcessor::Stopped(s) => s,
            };
            self.instance.lock().deactivate(stopped);
        }
    }
}

#[cfg(target_os = "macos")]
fn build_clap_window(raw_view: *mut c_void) -> Result<ClapWindow<'static, 'static>, String> {
    if raw_view.is_null() {
        return Err("null NSView pointer".to_string());
    }
    Ok(unsafe { ClapWindow::from_cocoa_nsview(raw_view) })
}

#[cfg(not(target_os = "macos"))]
fn build_clap_window(_raw_view: *mut c_void) -> Result<ClapWindow<'static, 'static>, String> {
    Err("CLAP native window embedding not implemented on this OS".into())
}

struct ClapAudioProcessor {
    audio_proc: Arc<Mutex<Option<PluginAudioProcessor<DawClapHost>>>>,
    in_buffers: Vec<Vec<Vec<f32>>>,
    out_buffers: Vec<Vec<Vec<f32>>>,
    in_ports: AudioPorts,
    out_ports: AudioPorts,
    has_note_output: bool,
    in_events: EventBuffer,
    out_events: EventBuffer,
    sample_rate: f64,
    max_block_size: usize,
    steady_time: u64,
    param_ranges: Vec<ClapParamRange>,
    param_queue: ParamChangeQueue,
}

impl ClapAudioProcessor {
    fn new(
        audio_proc: Arc<Mutex<Option<PluginAudioProcessor<DawClapHost>>>>,
        in_port_channels: Vec<usize>,
        out_port_channels: Vec<usize>,
        has_note_output: bool,
        param_ranges: Vec<ClapParamRange>,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Self {
        let max_block = max_block_size.max(64);
        let in_total_ch: usize = in_port_channels.iter().sum();
        let out_total_ch: usize = out_port_channels.iter().sum();

        let in_buffers = in_port_channels
            .iter()
            .map(|&ch| vec![vec![0.0f32; max_block]; ch])
            .collect();
        let out_buffers = out_port_channels
            .iter()
            .map(|&ch| vec![vec![0.0f32; max_block]; ch])
            .collect();

        Self {
            audio_proc,
            in_ports: AudioPorts::with_capacity(in_total_ch, in_port_channels.len()),
            out_ports: AudioPorts::with_capacity(out_total_ch, out_port_channels.len()),
            in_buffers,
            out_buffers,
            has_note_output,
            in_events: EventBuffer::with_capacity(256),
            out_events: EventBuffer::with_capacity(256),
            sample_rate,
            max_block_size: max_block,
            steady_time: 0,
            param_ranges,
            param_queue: ParamChangeQueue::new(),
        }
    }
}

impl AudioProcessor for ClapAudioProcessor {
    fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        let max_block = max_block_size.max(64);
        self.sample_rate = sample_rate;
        self.max_block_size = max_block;
        for port in self.in_buffers.iter_mut().chain(self.out_buffers.iter_mut()) {
            for ch in port.iter_mut() {
                ch.resize(max_block, 0.0);
                ch.fill(0.0);
            }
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

        let Some(mut guard) = self.audio_proc.try_lock() else {
            return;
        };
        let Some(proc) = guard.as_mut() else {
            return;
        };
        let Ok(started) = proc.as_started_mut() else {
            return;
        };

        // Populate main input port if present
        if let Some(in_port) = self.in_buffers.first_mut() {
            if in_port.len() >= 2 {
                in_port[0][..frames].copy_from_slice(&left[..frames]);
                in_port[1][..frames].copy_from_slice(&right[..frames]);
            } else if in_port.len() == 1 {
                for i in 0..frames {
                    in_port[0][i] = 0.5 * (left[i] + right[i]);
                }
            }
        }

        // Zero output ports
        for port in &mut self.out_buffers {
            for ch in port.iter_mut() {
                ch[..frames].fill(0.0);
            }
        }

        // Host automation first (time 0), then MIDI events (events must be time-ordered).
        self.in_events.clear();
        self.out_events.clear();
        for &(id, value) in self.param_queue.as_slice() {
            let Ok(pos) = self.param_ranges.binary_search_by_key(&id, |r| r.id) else {
                continue;
            };
            let Some(cid) = ClapId::from_raw(id) else {
                continue;
            };
            if self.in_events.len() >= 256 {
                break;
            }
            let plain = self.param_ranges[pos].to_plain(value);
            self.in_events
                .push(&ParamValueEvent::new(0, cid, Pckn::match_all(), plain));
        }
        self.param_queue.clear();
        for ev in midi {
            if self.in_events.len() >= 256 {
                break;
            }
            let offset = ev.sample_offset.min(frames.saturating_sub(1) as u32);
            match ev.kind {
                MidiEventKind::NoteOn {
                    channel,
                    note,
                    velocity,
                } => {
                    let note_ev = NoteOnEvent::new(
                        offset,
                        Pckn::new(
                            0u16,
                            (channel & 0x0F) as u16,
                            (note & 0x7F) as u16,
                            Match::All,
                        ),
                        (velocity & 0x7F) as f64 / 127.0,
                    );
                    self.in_events.push(&note_ev);
                }
                MidiEventKind::NoteOff {
                    channel,
                    note,
                    velocity,
                } => {
                    let note_ev = NoteOffEvent::new(
                        offset,
                        Pckn::new(
                            0u16,
                            (channel & 0x0F) as u16,
                            (note & 0x7F) as u16,
                            Match::All,
                        ),
                        (velocity & 0x7F) as f64 / 127.0,
                    );
                    self.in_events.push(&note_ev);
                }
                MidiEventKind::ControlChange {
                    channel,
                    controller,
                    value,
                } => {
                    let cc_ev = ClapMidiEvent::new(
                        offset,
                        0,
                        [0xB0 | (channel & 0x0F), controller & 0x7F, value & 0x7F],
                    );
                    self.in_events.push(&cc_ev);
                }
            }
        }

        let secs = if self.sample_rate > 0.0 {
            sample_position as f64 / self.sample_rate
        } else {
            0.0
        };
        let beats = secs * (bpm.max(1.0) / 60.0);
        let mut flags = TransportFlags::HAS_TEMPO
            | TransportFlags::HAS_BEATS_TIMELINE
            | TransportFlags::HAS_SECONDS_TIMELINE
            | TransportFlags::HAS_TIME_SIGNATURE;
        if is_playing {
            flags |= TransportFlags::IS_PLAYING;
        }
        let transport = TransportEvent {
            header: EventHeader::new_core(0, EventFlags::empty()),
            flags,
            song_pos_beats: BeatTime::from_float(beats),
            song_pos_seconds: SecondsTime::from_float(secs),
            tempo: bpm.max(1.0),
            tempo_inc: 0.0,
            loop_start_beats: BeatTime::from_float(0.0),
            loop_end_beats: BeatTime::from_float(0.0),
            loop_start_seconds: SecondsTime::from_float(0.0),
            loop_end_seconds: SecondsTime::from_float(0.0),
            bar_start: BeatTime::from_float((beats / 4.0).floor() * 4.0),
            bar_number: (beats / 4.0).floor() as i32,
            time_signature_numerator: 4,
            time_signature_denominator: 4,
        };

        let in_audio = if self.in_buffers.is_empty() && self.out_buffers.is_empty() {
            // SAFETY: `&[]` has zero ports so no channel pointers are ever dereferenced,
            // while setting `frames_count` to `Some(frames)` ensures pure 0-in/0-out CLAP
            // note-effect plugins receive `clap_process.frames_count == frames` instead of 0.
            unsafe { InputAudioBuffers::from_raw_buffers(&[], frames as u32) }
        } else {
            self.in_ports
                .with_input_buffers(self.in_buffers.iter_mut().map(|port| AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_input_only(
                        port.iter_mut()
                            .map(|ch| InputChannel::variable(&mut ch[..frames])),
                    ),
                }))
        };
        let mut out_audio = self.out_ports.with_output_buffers(
            self.out_buffers.iter_mut().map(|port| {
                AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_output_only(
                        port.iter_mut().map(|ch| &mut ch[..frames]),
                    ),
                }
            }),
        );

        let in_ev = InputEvents::from_buffer(&self.in_events);
        let mut out_ev = OutputEvents::from_buffer(&mut self.out_events);

        let result = started.process(
            &in_audio,
            &mut out_audio,
            &in_ev,
            &mut out_ev,
            Some(self.steady_time),
            Some(&transport),
        );
        self.steady_time += frames as u64;
        drop(guard);

        match result {
            Ok(_) => {
                if let Some(out_port) = self.out_buffers.first() {
                    if out_port.len() >= 2 {
                        left[..frames].copy_from_slice(&out_port[0][..frames]);
                        right[..frames].copy_from_slice(&out_port[1][..frames]);
                    } else if out_port.len() == 1 {
                        left[..frames].copy_from_slice(&out_port[0][..frames]);
                        right[..frames].copy_from_slice(&out_port[0][..frames]);
                    }
                }
                if self.has_note_output {
                    midi_out.mark_replaced();
                }
                for ev in self.out_events.iter() {
                    let offset = ev.header().time().min(frames.saturating_sub(1) as u32);
                    match ev.as_core_event() {
                        Some(CoreEventSpace::NoteOn(e)) => {
                            let ch = match e.channel() {
                                Match::Specific(c) => (c & 0x0F) as u8,
                                Match::All => 0,
                            };
                            if let Match::Specific(key) = e.key() {
                                let vel = (e.velocity().clamp(0.0, 1.0) * 127.0).round() as u8;
                                midi_out.push(MidiEvent {
                                    sample_offset: offset,
                                    kind: MidiEventKind::NoteOn {
                                        channel: ch,
                                        note: (key & 0x7F) as u8,
                                        velocity: vel.max(1),
                                    },
                                });
                            }
                        }
                        Some(CoreEventSpace::NoteOff(e)) => {
                            let ch = match e.channel() {
                                Match::Specific(c) => (c & 0x0F) as u8,
                                Match::All => 0,
                            };
                            if let Match::Specific(key) = e.key() {
                                let vel = (e.velocity().clamp(0.0, 1.0) * 127.0).round() as u8;
                                midi_out.push(MidiEvent {
                                    sample_offset: offset,
                                    kind: MidiEventKind::NoteOff {
                                        channel: ch,
                                        note: (key & 0x7F) as u8,
                                        velocity: vel,
                                    },
                                });
                            }
                        }
                        Some(CoreEventSpace::Midi(e)) => {
                            let bytes = e.data();
                            let status = bytes[0] & 0xF0;
                            let ch = bytes[0] & 0x0F;
                            let d1 = bytes[1] & 0x7F;
                            let d2 = bytes[2] & 0x7F;
                            let kind = match status {
                                0x90 if d2 > 0 => Some(MidiEventKind::NoteOn {
                                    channel: ch,
                                    note: d1,
                                    velocity: d2,
                                }),
                                0x80 | 0x90 => Some(MidiEventKind::NoteOff {
                                    channel: ch,
                                    note: d1,
                                    velocity: d2,
                                }),
                                0xB0 => Some(MidiEventKind::ControlChange {
                                    channel: ch,
                                    controller: d1,
                                    value: d2,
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
                        _ => {}
                    }
                }
            }
            Err(_) => {
                if !self.out_buffers.is_empty() {
                    left[..frames].fill(0.0);
                    right[..frames].fill(0.0);
                }
            }
        }
    }

    fn set_parameter(&mut self, param_id: u32, normalized: f64) {
        self.param_queue.push(param_id, normalized);
    }

    fn reset(&mut self) {
        self.in_events.clear();
        self.out_events.clear();
        for port in self.in_buffers.iter_mut().chain(self.out_buffers.iter_mut()) {
            for ch in port.iter_mut() {
                ch.fill(0.0);
            }
        }
    }
}

#[allow(dead_code)]
fn _keep_cstr_import(_: &CStr) {}
