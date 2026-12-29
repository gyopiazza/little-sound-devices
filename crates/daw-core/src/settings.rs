//! Persistent DAW settings (Audio interface/latency/sample rate + Plugin search paths
//! & individual plugins) with OS-standard defaults across macOS, Windows, and Linux.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::audio::{AudioConfig, MidiConfig};
use crate::device_controls::DeviceControl;
use crate::identity::app_config_dir;
use crate::metronome::MetronomeConfig;
use crate::plugin::{PluginFormat, PluginScanConfig};

/// Standard buffer sizes offered in the Audio Settings UI (in frames).
pub const STANDARD_BUFFER_SIZES: &[u32] = &[64, 128, 256, 512, 1024, 2048];

/// Standard sample rates offered in the Audio Settings UI (in Hz).
pub const STANDARD_SAMPLE_RATES: &[u32] = &[44_100, 48_000, 88_200, 96_000];

/// General application preferences (startup behavior, last project path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneralConfig {
    /// Automatically reopen the most recently opened/saved project on startup.
    #[serde(
        default = "default_load_last_project",
        alias = "load_last_arrangement"
    )]
    pub load_last_project: bool,
    /// Path to the most recently opened or saved `.daw` project file.
    #[serde(default, alias = "last_arrangement_path")]
    pub last_project_path: Option<PathBuf>,
}

fn default_load_last_project() -> bool {
    true
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            load_last_project: true,
            last_project_path: None,
        }
    }
}

/// Whether other programs on this computer (AI agents) may read and edit the open project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlConfig {
    #[serde(default)]
    pub enabled: bool,
}

/// Browser panel: its folders ("Places"), layout, and sample preview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserConfig {
    pub visible: bool,
    /// Panel width in logical pixels.
    pub width: f32,
    /// Folders with samples and MIDI files added by the user.
    pub folders: Vec<PathBuf>,
    /// Play a sample as soon as it is selected.
    pub preview: bool,
    /// Linear gain, `0.0..=1.0`.
    pub preview_volume: f32,
}

impl BrowserConfig {
    pub const DEFAULT_PREVIEW_VOLUME: f32 = 0.7;
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            visible: true,
            width: 280.0,
            folders: Vec::new(),
            preview: true,
            preview_volume: Self::DEFAULT_PREVIEW_VOLUME,
        }
    }
}

/// Devices Panel: its height, and what new devices show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevicesConfig {
    /// How many rows of controls the panel is high.
    pub rows: usize,
    /// The controls that new devices start with, by the id of their plugin.
    pub default_controls: BTreeMap<String, Vec<DeviceControl>>,
}

impl DevicesConfig {
    pub const MAX_ROWS: usize = 3;
}

impl Default for DevicesConfig {
    fn default() -> Self {
        Self { rows: 2, default_controls: BTreeMap::new() }
    }
}

/// Root persistent settings for DAW.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DawSettings {
    #[serde(default)]
    pub general: GeneralConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub midi: MidiConfig,
    #[serde(default = "default_plugin_scan_config")]
    pub plugins: PluginScanConfig,
    #[serde(default)]
    pub control: ControlConfig,
    #[serde(default)]
    pub metronome: MetronomeConfig,
    #[serde(default)]
    pub browser: BrowserConfig,
    #[serde(default)]
    pub devices: DevicesConfig,
    /// Scroll the Arrangement and Clip Detail along with the playhead.
    #[serde(default = "default_follow_playback")]
    pub follow_playback: bool,
}

fn default_follow_playback() -> bool {
    true
}

impl Default for DawSettings {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            audio: AudioConfig::default(),
            midi: MidiConfig::default(),
            plugins: default_plugin_scan_config(),
            control: ControlConfig::default(),
            metronome: MetronomeConfig::default(),
            browser: BrowserConfig::default(),
            devices: DevicesConfig::default(),
            follow_playback: default_follow_playback(),
        }
    }
}

impl DawSettings {
    /// OS-standard config file path (`<config_dir>/daw/settings.json`).
    pub fn default_config_path() -> Option<PathBuf> {
        app_config_dir().map(|d| d.join("settings.json"))
    }

    /// Legacy config path (`<config_dir>/sonomori-daw/settings.json`) used as a read fallback.
    fn legacy_config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("sonomori-daw").join("settings.json"))
    }

    /// Load settings from disk, falling back cleanly to legacy path or OS defaults if absent.
    pub fn load_default() -> Self {
        Self::default_config_path()
            .and_then(|p| Self::load_from(&p).ok())
            .or_else(|| Self::legacy_config_path().and_then(|p| Self::load_from(&p).ok()))
            .unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read settings '{}': {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("failed to parse settings '{}': {e}", path.display()))
    }

    /// Persist settings to the default OS config path.
    pub fn save_default(&self) -> Result<(), String> {
        let path = Self::default_config_path()
            .ok_or_else(|| "could not determine OS config directory".to_string())?;
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create config dir '{}': {e}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize settings: {e}"))?;
        std::fs::write(path, json)
            .map_err(|e| format!("failed to write settings '{}': {e}", path.display()))
    }

    /// Register an individual plugin bundle/file path (deduplicated). Returns `true` if newly added.
    pub fn add_individual_plugin(&mut self, path: PathBuf) -> bool {
        let normalized = std::fs::canonicalize(&path).unwrap_or(path);
        if self
            .plugins
            .individual_plugins
            .iter()
            .any(|p| p == &normalized)
        {
            return false;
        }
        self.plugins.individual_plugins.push(normalized);
        true
    }
}

/// Build the standard plugin search paths for the current operating system.
pub fn default_plugin_scan_config() -> PluginScanConfig {
    PluginScanConfig {
        vst3_paths: default_vst3_paths(),
        clap_paths: default_clap_paths(),
        scan_au_registry: cfg!(target_os = "macos"),
        individual_plugins: Vec::new(),
    }
}

/// Standard VST3 installation directories for the current OS.
pub fn default_vst3_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            out.push(home.join("Library/Audio/Plug-Ins/VST3"));
        }
        out.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            out.push(PathBuf::from(local).join("Programs\\Common\\VST3"));
        }
        if let Some(common) = std::env::var_os("CommonProgramFiles") {
            out.push(PathBuf::from(common).join("VST3"));
        }
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(home) = dirs::home_dir() {
            out.push(home.join(".vst3"));
        }
        out.push(PathBuf::from("/usr/lib/vst3"));
        out.push(PathBuf::from("/usr/local/lib/vst3"));
    }
    out
}

/// Standard CLAP installation directories for the current OS.
pub fn default_clap_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            out.push(home.join("Library/Audio/Plug-Ins/CLAP"));
        }
        out.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            out.push(PathBuf::from(local).join("Programs\\Common\\CLAP"));
        }
        if let Some(common) = std::env::var_os("CommonProgramFiles") {
            out.push(PathBuf::from(common).join("CLAP"));
        }
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(home) = dirs::home_dir() {
            out.push(home.join(".clap"));
        }
        out.push(PathBuf::from("/usr/lib/clap"));
        out.push(PathBuf::from("/usr/local/lib/clap"));
    }
    out
}

/// Returns `true` if `path` looks like a supported plugin bundle or binary (`.vst3`, `.clap`, `.component`).
pub fn is_plugin_path(path: &Path) -> bool {
    PluginFormat::from_path(path).is_some()
}

/// Compute single-buffer audio latency in milliseconds.
#[inline]
pub fn latency_ms(buffer_frames: u32, sample_rate: u32) -> f64 {
    if sample_rate == 0 {
        0.0
    } else {
        (buffer_frames as f64 / sample_rate as f64) * 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_and_dedup_individual_plugins() {
        let mut s = DawSettings::default();
        assert!(!s.plugins.vst3_paths.is_empty());
        assert!(!s.plugins.clap_paths.is_empty());

        let fake_plugin = PathBuf::from("/tmp/nonexistent-test-synth.vst3");
        assert!(s.add_individual_plugin(fake_plugin.clone()));
        assert!(!s.add_individual_plugin(fake_plugin.clone()));
        assert_eq!(s.plugins.individual_plugins.len(), 1);

        let json = serde_json::to_string_pretty(&s).unwrap();
        let parsed: DawSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, parsed);
    }

    #[test]
    fn latency_calculation_is_accurate() {
        let ms = latency_ms(256, 48_000);
        assert!((ms - 5.3333).abs() < 0.01);
    }

    #[test]
    fn general_settings_default_load_last_project_true() {
        let defaults = DawSettings::default();
        assert!(defaults.general.load_last_project);
        assert!(defaults.general.last_project_path.is_none());

        // Legacy settings JSON without `general` field still defaults to true.
        let parsed: DawSettings = serde_json::from_str("{}").unwrap();
        assert!(parsed.general.load_last_project);
        assert!(parsed.general.last_project_path.is_none());
        assert!(!parsed.control.enabled, "agent control must be opt-in");
        assert_eq!(parsed.metronome, MetronomeConfig::default());
        assert_eq!(parsed.browser, BrowserConfig::default());
        assert_eq!(parsed.devices, DevicesConfig::default());
        assert!(parsed.follow_playback);

        // Legacy field names (`load_last_arrangement`, `last_arrangement_path`, `device_name`)
        // remain readable via serde aliases.
        let legacy_json = r#"{
            "general": {
                "load_last_arrangement": false,
                "last_arrangement_path": "/tmp/demo.daw"
            },
            "audio": {
                "device_name": "Built-in Output"
            }
        }"#;
        let legacy: DawSettings = serde_json::from_str(legacy_json).unwrap();
        assert!(!legacy.general.load_last_project);
        assert_eq!(
            legacy.general.last_project_path,
            Some(PathBuf::from("/tmp/demo.daw"))
        );
        assert_eq!(
            legacy.audio.output_device_name.as_deref(),
            Some("Built-in Output")
        );
    }
}
