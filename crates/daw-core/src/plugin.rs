//! Zero-cost plugin hosting abstractions.
//!
//! `daw-host` implements these traits using `truce-rack` (VST3, CLAP, AU),
//! keeping the rest of the DAW completely independent of the hosting library.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::audio::AudioProcessor;
use crate::automation::AutomationValueKind;
use crate::model::TrackKind;

/// Supported third-party (and future native) plugin formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginFormat {
    Vst3,
    Clap,
    AudioUnit,
    Native,
}

impl PluginFormat {
    #[inline]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Vst3 => "VST3",
            Self::Clap => "CLAP",
            Self::AudioUnit => "AU",
            Self::Native => "NATIVE",
        }
    }
}

impl PluginFormat {
    /// Formats of plugins that come as files, on this operating system.
    pub const INSTALLABLE: &[Self] = if cfg!(target_os = "macos") {
        &[Self::Vst3, Self::Clap, Self::AudioUnit]
    } else {
        &[Self::Vst3, Self::Clap]
    };

    /// Start of the ids of its plugins. Saved in projects, so these never change.
    pub const fn id_prefix(self) -> &'static str {
        match self {
            Self::Vst3 => "vst3",
            Self::Clap => "clap",
            Self::AudioUnit => "au",
            Self::Native => "native",
        }
    }

    /// File name extension of its bundles.
    pub const fn bundle_extension(self) -> Option<&'static str> {
        match self {
            Self::Vst3 => Some("vst3"),
            Self::Clap => Some("clap"),
            Self::AudioUnit => Some("component"),
            Self::Native => None,
        }
    }

    /// Format of the plugin bundle at `path`, going by its name.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        Self::INSTALLABLE.iter().copied().find(|format| {
            format
                .bundle_extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
    }
}

/// Whether a plugin is an instrument (synth/sampler), audio effect, or MIDI effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginKind {
    Instrument,
    Effect,
    /// Turns notes into other notes, like an arpeggiator.
    NoteEffect,
}

impl PluginKind {
    /// Whether the plugin can do anything on a track of `track` kind: instruments and MIDI
    /// effects need notes, which only MIDI tracks have.
    pub const fn fits(self, track: TrackKind) -> bool {
        matches!(self, Self::Effect) || matches!(track, TrackKind::Midi)
    }
}

/// Metadata describing an installed plugin discovered by a `PluginHost`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub format: PluginFormat,
    pub kind: PluginKind,
    /// Format-specific path or identifier used to instantiate the plugin.
    pub uri: String,
}

/// Host-facing description of one automatable plugin parameter.
///
/// Values are expressed in the normalized `0.0..=1.0` space used by automation lanes;
/// each hosting backend converts to the plugin's native range when applying them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginParamInfo {
    /// Stable format-specific parameter id (VST3 `ParamID`, CLAP id, AU address).
    pub id: u32,
    pub name: String,
    /// `/`-separated section the plugin files this parameter under (empty if it reports none).
    #[serde(default)]
    pub group: String,
    pub unit: String,
    /// Discrete step gaps: `0` = continuous, `1` = on/off toggle, `n` = `n + 1` values.
    pub step_count: u32,
    /// Whether the parameter is centered (e.g. pan/balance), so lanes start in the middle.
    pub bipolar: bool,
    pub default_normalized: f64,
    pub value_normalized: f64,
}

impl PluginParamInfo {
    #[inline]
    pub fn value_kind(&self) -> AutomationValueKind {
        AutomationValueKind::from_step_count(self.step_count, self.bipolar)
    }

    /// What the plugin shows for a value, with the unit if the plugin leaves it out.
    pub fn with_unit(&self, text: &str) -> String {
        let (text, unit) = (text.trim(), self.unit.trim());
        if unit.is_empty() || text.ends_with(unit) {
            text.to_string()
        } else {
            format!("{text} {unit}")
        }
    }
}

/// Heuristic for formats that expose no plain range (VST3): treat centered pan/balance
/// style parameters as bipolar.
pub fn looks_bipolar(name: &str, default_normalized: f64) -> bool {
    let lower = name.to_ascii_lowercase();
    (default_normalized - 0.5).abs() < 0.01
        && (lower.contains("pan") || lower.contains("balance") || lower.contains("width"))
}

/// Configuration specifying which plugin directories and individual bundles to scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginScanConfig {
    pub vst3_paths: Vec<PathBuf>,
    pub clap_paths: Vec<PathBuf>,
    pub scan_au_registry: bool,
    pub individual_plugins: Vec<PathBuf>,
}

impl PluginScanConfig {
    /// Folders searched for plugins of `format`. macOS itself keeps track of Audio Units.
    pub fn folders(&self, format: PluginFormat) -> &[PathBuf] {
        match format {
            PluginFormat::Vst3 => &self.vst3_paths,
            PluginFormat::Clap => &self.clap_paths,
            PluginFormat::AudioUnit | PluginFormat::Native => &[],
        }
    }

    /// [`Self::folders`] to change, for formats that have any.
    pub fn folders_mut(&mut self, format: PluginFormat) -> Option<&mut Vec<PathBuf>> {
        match format {
            PluginFormat::Vst3 => Some(&mut self.vst3_paths),
            PluginFormat::Clap => Some(&mut self.clap_paths),
            PluginFormat::AudioUnit | PluginFormat::Native => None,
        }
    }
}

/// Identifies the native window of an open plugin editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EditorWindowId(pub usize);

/// Handle to a live hosted plugin split into UI-thread control (editor, parameters)
/// and an audio-thread-safe `AudioProcessor`.
pub trait PluginInstance: Send {
    fn descriptor(&self) -> &PluginDescriptor;

    /// Open (or focus) the plugin's native GUI window on the main/UI thread.
    fn open_editor(&mut self) -> Result<(), String>;

    /// Close the plugin's native GUI window if currently open.
    fn close_editor(&mut self);

    /// Whether the plugin's native GUI window is currently open.
    fn is_editor_open(&self) -> bool;

    /// Native window of the open editor, if the platform exposes one.
    fn editor_window(&self) -> Option<EditorWindowId> {
        None
    }

    /// Take the real-time `AudioProcessor` to move onto the audio thread.
    /// Can only be taken once per loaded instance.
    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>>;

    /// Serialize the plugin's current internal parameter/patch state (if supported).
    fn save_state(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }

    /// Restore previously serialized internal parameter/patch state (if supported).
    fn load_state(&mut self, _bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }

    /// List the plugin's user-facing automatable parameters with their current values
    /// (main/UI thread only; hidden and read-only parameters are omitted).
    fn parameters(&self) -> Vec<PluginParamInfo> {
        Vec::new()
    }

    /// Ids of the parameters the plugin itself wants at hand, the most important first. Empty if it
    /// does not say. May have ids that [`Self::parameters`] leaves out.
    fn suggested_parameters(&self) -> Vec<u32> {
        Vec::new()
    }

    /// Set several parameters to normalized `(id, value)` pairs from the main/UI thread. The new
    /// values are readable through [`Self::parameters`] as soon as this returns.
    fn set_parameters(&mut self, _values: &[(u32, f64)]) -> Result<(), String> {
        Err("this plugin does not support setting parameters".to_string())
    }

    /// Show a value in the open editor that the audio thread is about to set, while the user drags
    /// a control. For plugins whose editor does not follow what the audio thread sets.
    fn show_parameter(&mut self, _id: u32, _normalized: f64) {}

    /// Show in the open editor what the audio thread has set these parameters to. Likewise.
    fn show_automation(&mut self, _ids: &[u32]) {}

    /// The plugin's own display text for a normalized value (e.g. `"440 Hz"`, `"Sine"`).
    fn parameter_text(&self, _id: u32, _normalized: f64) -> Option<String> {
        None
    }

    /// [`Self::parameter_text`] of several `(id, value)` pairs at once, without disturbing a plugin
    /// that is playing.
    fn parameter_texts(&self, values: &[(u32, f64)]) -> Vec<Option<String>> {
        values.iter().map(|&(id, value)| self.parameter_text(id, value)).collect()
    }
}

impl<T: PluginInstance + ?Sized> PluginInstance for Box<T> {
    fn descriptor(&self) -> &PluginDescriptor {
        (**self).descriptor()
    }

    fn open_editor(&mut self) -> Result<(), String> {
        (**self).open_editor()
    }

    fn close_editor(&mut self) {
        (**self).close_editor();
    }

    fn is_editor_open(&self) -> bool {
        (**self).is_editor_open()
    }

    fn editor_window(&self) -> Option<EditorWindowId> {
        (**self).editor_window()
    }

    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>> {
        (**self).take_processor()
    }

    fn save_state(&self) -> Result<Vec<u8>, String> {
        (**self).save_state()
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        (**self).load_state(bytes)
    }

    fn parameters(&self) -> Vec<PluginParamInfo> {
        (**self).parameters()
    }

    fn suggested_parameters(&self) -> Vec<u32> {
        (**self).suggested_parameters()
    }

    fn set_parameters(&mut self, values: &[(u32, f64)]) -> Result<(), String> {
        (**self).set_parameters(values)
    }

    fn parameter_text(&self, id: u32, normalized: f64) -> Option<String> {
        (**self).parameter_text(id, normalized)
    }

    fn parameter_texts(&self, values: &[(u32, f64)]) -> Vec<Option<String>> {
        (**self).parameter_texts(values)
    }

    fn show_parameter(&mut self, id: u32, normalized: f64) {
        (**self).show_parameter(id, normalized);
    }

    fn show_automation(&mut self, ids: &[u32]) {
        (**self).show_automation(ids);
    }
}

/// Swappable plugin host abstraction (scanning + instantiation).
pub trait PluginHost {
    type Instance: PluginInstance;
    type Error: std::fmt::Display;

    /// Scan system directories for installed plugins (VST3, CLAP, AU).
    fn scan_plugins(&self) -> Vec<PluginDescriptor>;

    /// Scan plugins using custom format directories and individually added plugin paths.
    fn scan_plugins_with_config(&self, _config: &PluginScanConfig) -> Vec<PluginDescriptor> {
        self.scan_plugins()
    }

    /// Scan a single plugin bundle/file (`.vst3`, `.clap`, `.component`), register it
    /// in the host catalog, and return its discovered descriptor(s).
    fn scan_single_plugin(&self, _path: &Path) -> Result<Vec<PluginDescriptor>, Self::Error> {
        Ok(Vec::new())
    }

    /// Whether [`Self::instantiate`] may run on a background thread for this plugin. Most
    /// plugins crash sooner or later unless they are started on the main thread.
    fn starts_in_background(&self, _descriptor: &PluginDescriptor) -> bool {
        false
    }

    /// Instantiate a plugin from its descriptor, prepared for the given audio config.
    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Self::Instance, Self::Error>;
}

/// A plugin host that the threads of the app can share.
pub trait DawHost: PluginHost + Send + Sync + 'static {}

impl<T: PluginHost + Send + Sync + 'static> DawHost for T {}
