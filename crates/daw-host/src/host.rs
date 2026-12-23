//! Cross-format plugin host implementing `daw_core::PluginHost`:
//! - VST3 via `vst3-host`
//! - CLAP via `clack-host`
//! - AudioUnit (macOS) via `truce-rack-au`
//! - Out-of-process discovery (`daw --scan-plugins` / `--scan-single`)

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use daw_core::plugin::{
    PluginDescriptor, PluginFormat, PluginHost, PluginInstance as _, PluginKind, PluginScanConfig,
};
use daw_core::settings::default_plugin_scan_config;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::clap_backend;
use crate::instance::RackPluginInstance;
use crate::vst3_backend;

#[cfg(target_os = "macos")]
use std::sync::Arc;
#[cfg(target_os = "macos")]
use crate::audio_unit::{self, AudioUnitRef};
#[cfg(target_os = "macos")]
use crate::block_lock::BlockLock;
#[cfg(target_os = "macos")]
use truce_rack::au::AuScanner;
#[cfg(target_os = "macos")]
use truce_rack::core::bus::{BusLayout, ChannelConfig};
#[cfg(target_os = "macos")]
use truce_rack::core::info::{PluginCategory, PluginInfo};
#[cfg(target_os = "macos")]
use truce_rack::core::plugin::Plugin as RackPlugin;
#[cfg(target_os = "macos")]
use truce_rack::core::scanner::PluginScanner as _;

/// Errors returned by [`RackPluginHost`].
#[derive(Debug)]
pub enum HostError {
    /// Descriptor id was not found in the host's scanned catalog.
    PluginNotFound(String),
    /// Plugin format is not supported on this platform.
    UnsupportedFormat(String),
    /// Underlying plugin load or activation error.
    LoadFailed(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PluginNotFound(id) => write!(f, "plugin not found in catalog: {id}"),
            Self::UnsupportedFormat(fmt_name) => write!(f, "unsupported plugin format: {fmt_name}"),
            Self::LoadFailed(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for HostError {}

/// Serializable plugin discovery record shared between the out-of-process scanner
/// helper and [`RackPluginHost`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ScannedPluginRecord {
    pub name: String,
    pub vendor: String,
    pub version: u32,
    pub category: String,
    pub path: PathBuf,
    pub unique_id: String,
    pub format: String,
    pub has_editor: bool,
    pub accepts_midi: bool,
    /// macOS runs the plugin in a process of its own.
    #[serde(default)]
    pub out_of_process: bool,
}

const INSTRUMENT: &str = "instrument";

impl ScannedPluginRecord {
    /// A scan does not find out what VST3 plugins without `moduleinfo.json` are; loading them
    /// does.
    fn keep_learned_kind(&mut self, known: &HashMap<String, Self>) {
        let is_known = |rec: &Self| rec.category == INSTRUMENT;
        if self.unique_id.starts_with("path:")
            && known.get(&self.descriptor_id()).is_some_and(is_known)
        {
            self.category = INSTRUMENT.to_string();
        }
    }

    fn descriptor_id(&self) -> String {
        format!("{}:{}", self.format, self.unique_id)
    }

    fn to_descriptor(&self) -> PluginDescriptor {
        let format = match self.format.as_str() {
            "clap" => PluginFormat::Clap,
            "vst3" => PluginFormat::Vst3,
            "au" => PluginFormat::AudioUnit,
            _ => PluginFormat::Native,
        };
        let kind = match self.category.as_str() {
            "instrument" => PluginKind::Instrument,
            "note_effect" => PluginKind::NoteEffect,
            _ => PluginKind::Effect,
        };
        let uri = if self.path.as_os_str().is_empty() {
            self.unique_id.clone()
        } else {
            self.path.to_string_lossy().into_owned()
        };
        PluginDescriptor {
            id: self.descriptor_id(),
            name: self.name.clone(),
            vendor: self.vendor.clone(),
            format,
            kind,
            uri,
        }
    }

    /// Every registered Audio Unit.
    #[cfg(target_os = "macos")]
    fn scan_au() -> Result<Vec<Self>, HostError> {
        let found = AuScanner::new()
            .scan()
            .map_err(|e| HostError::LoadFailed(e.to_string()))?;
        let foreign = audio_unit::foreign_components();
        Ok(found
            .iter()
            .map(|info| Self {
                out_of_process: foreign.contains(&info.unique_id),
                ..Self::from_au_info(info)
            })
            .collect())
    }

    #[cfg(target_os = "macos")]
    fn from_au_info(info: &PluginInfo) -> Self {
        let category = match info.category {
            PluginCategory::Effect => "effect",
            PluginCategory::Instrument => "instrument",
            PluginCategory::NoteEffect => "note_effect",
            PluginCategory::Analyzer => "analyzer",
            PluginCategory::Tool => "tool",
        };
        Self {
            name: info.name.clone(),
            vendor: info.vendor.clone(),
            version: info.version,
            category: category.to_string(),
            path: info.path.clone(),
            unique_id: info.unique_id.clone(),
            format: info.format.to_string(),
            has_editor: info.has_editor,
            accepts_midi: info.accepts_midi,
            out_of_process: false,
        }
    }

    #[cfg(target_os = "macos")]
    fn to_au_info(&self) -> PluginInfo {
        let category = match self.category.as_str() {
            "instrument" => PluginCategory::Instrument,
            "note_effect" => PluginCategory::NoteEffect,
            "analyzer" => PluginCategory::Analyzer,
            "tool" => PluginCategory::Tool,
            _ => PluginCategory::Effect,
        };
        PluginInfo {
            name: self.name.clone(),
            vendor: self.vendor.clone(),
            version: self.version,
            category,
            path: self.path.clone(),
            unique_id: self.unique_id.clone(),
            format: "au",
            has_editor: self.has_editor,
            accepts_midi: self.accepts_midi,
        }
    }
}

/// Multi-format plugin host (VST3 via `vst3-host`, CLAP via `clack-host`, AU via `truce-rack-au`).
///
/// When configured with `scanner_exe` (via [`Self::with_current_exe`] or [`Self::with_scanner_exe`]),
/// plugin discovery runs in a short-lived out-of-process child so unused plugin binaries never
/// `dlopen` into the main DAW process.
pub struct RackPluginHost {
    catalog: RwLock<HashMap<String, ScannedPluginRecord>>,
    scanner_exe: Option<PathBuf>,
}

impl RackPluginHost {
    pub fn new() -> Self {
        Self {
            catalog: RwLock::new(HashMap::new()),
            scanner_exe: None,
        }
    }

    /// Create a plugin host that delegates plugin scanning to the current executable
    /// invoked with `--scan-plugins` / `--scan-single`.
    pub fn with_current_exe() -> Self {
        Self {
            catalog: RwLock::new(HashMap::new()),
            scanner_exe: std::env::current_exe().ok(),
        }
    }

    pub fn with_scanner_exe(exe: PathBuf) -> Self {
        Self {
            catalog: RwLock::new(HashMap::new()),
            scanner_exe: Some(exe),
        }
    }

    #[cfg(target_os = "macos")]
    fn select_au_layout(plugin: &dyn RackPlugin<f32>, kind: PluginKind) -> BusLayout {
        use crate::processor::MAX_CHANNELS;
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
}

impl Default for RackPluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost for RackPluginHost {
    type Instance = RackPluginInstance;
    type Error = HostError;

    fn scan_plugins(&self) -> Vec<PluginDescriptor> {
        self.scan_plugins_with_config(&default_plugin_scan_config())
    }

    fn scan_plugins_with_config(&self, config: &PluginScanConfig) -> Vec<PluginDescriptor> {
        let discovered = if let Some(ref exe) = self.scanner_exe {
            match run_out_of_process_scan(exe, config) {
                Ok(records) => records,
                Err(err) => {
                    eprintln!(
                        "[daw-host] out-of-process plugin scan failed ({err}); falling back in-process"
                    );
                    scan_plugins_in_process_records(config)
                }
            }
        } else {
            scan_plugins_in_process_records(config)
        };

        crate::platform::install_ctrl_c_handler();

        let mut catalog = self.catalog.write();
        let known = std::mem::take(&mut *catalog);

        let mut descriptors = Vec::with_capacity(discovered.len());
        for mut rec in discovered {
            rec.keep_learned_kind(&known);
            let desc = rec.to_descriptor();
            catalog.insert(desc.id.clone(), rec);
            descriptors.push(desc);
        }
        drop(catalog);

        descriptors.sort_by(|a, b| {
            a.name
                .chars()
                .flat_map(char::to_lowercase)
                .cmp(b.name.chars().flat_map(char::to_lowercase))
                .then_with(|| a.format.badge().cmp(b.format.badge()))
                .then_with(|| a.id.cmp(&b.id))
        });

        descriptors
    }

    fn scan_single_plugin(&self, path: &Path) -> Result<Vec<PluginDescriptor>, Self::Error> {
        let records = if let Some(ref exe) = self.scanner_exe {
            match run_out_of_process_scan_single(exe, path) {
                Ok(recs) => recs,
                Err(_) => scan_single_bundle_records(path)?,
            }
        } else {
            scan_single_bundle_records(path)?
        };
        crate::platform::install_ctrl_c_handler();

        let mut catalog = self.catalog.write();
        let mut descriptors = Vec::with_capacity(records.len());
        for mut rec in records {
            rec.keep_learned_kind(&catalog);
            let desc = rec.to_descriptor();
            catalog.insert(desc.id.clone(), rec);
            descriptors.push(desc);
        }
        Ok(descriptors)
    }

    /// Only true for plugins that macOS runs in another process: none of their code runs here.
    /// JUCE, which many plugins are built with, takes the thread that starts it for the main
    /// thread, and crashes once the real one sends it events.
    fn starts_in_background(&self, descriptor: &PluginDescriptor) -> bool {
        let catalog = self.catalog.read();
        catalog.get(&descriptor.id).is_some_and(|r| r.out_of_process)
    }

    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Self::Instance, Self::Error> {
        let mut rec_opt = self.catalog.read().get(&descriptor.id).cloned();

        if rec_opt.is_none() && !descriptor.uri.is_empty() {
            let uri_path = PathBuf::from(&descriptor.uri);
            if uri_path.exists() {
                let _ = self.scan_single_plugin(&uri_path);
                rec_opt = self.catalog.read().get(&descriptor.id).cloned();
            }
        }

        let rec = rec_opt.ok_or_else(|| HostError::PluginNotFound(descriptor.id.clone()))?;

        match rec.format.as_str() {
            "vst3" => {
                let inst = vst3_backend::instantiate(
                    descriptor,
                    &rec.path,
                    &rec.unique_id,
                    sample_rate,
                    max_block_size,
                )
                .map_err(HostError::LoadFailed)?;
                if inst.descriptor().kind == PluginKind::Instrument
                    && let Some(rec) = self.catalog.write().get_mut(&descriptor.id)
                {
                    rec.category = INSTRUMENT.to_string();
                }
                Ok(RackPluginInstance::from_vst3(inst))
            }
            "clap" => {
                let inst = clap_backend::instantiate(
                    descriptor,
                    &rec.path,
                    &rec.unique_id,
                    sample_rate,
                    max_block_size,
                )
                .map_err(HostError::LoadFailed)?;
                Ok(RackPluginInstance::from_clap(inst))
            }
            #[cfg(target_os = "macos")]
            "au" => {
                use crate::instance::AuHostedInstance;
                use crate::processor::AuAudioProcessor;

                let info = rec.to_au_info();
                let plugin = AuScanner::new()
                    .load(&info)
                    .map_err(|e| HostError::LoadFailed(e.to_string()))?;
                let unit = AudioUnitRef::of(&plugin);
                let mut plugin: Box<dyn RackPlugin<f32>> = Box::new(plugin);
                let layout = Self::select_au_layout(plugin.as_ref(), descriptor.kind);
                plugin
                    .activate(layout.clone(), sample_rate, max_block_size)
                    .map_err(|e| HostError::LoadFailed(e.to_string()))?;

                let shared = Arc::new(BlockLock::new(plugin));
                let processor = AuAudioProcessor::new(
                    Arc::clone(&shared),
                    layout,
                    sample_rate,
                    max_block_size,
                );
                Ok(RackPluginInstance::from_au(AuHostedInstance::new(
                    descriptor.clone(),
                    shared,
                    unit,
                    processor,
                )))
            }
            other => Err(HostError::UnsupportedFormat(other.to_string())),
        }
    }
}

fn scan_single_bundle_records(path: &Path) -> Result<Vec<ScannedPluginRecord>, HostError> {
    if !path.exists() {
        return Err(HostError::PluginNotFound(path.display().to_string()));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "vst3" => {
            let recs = vst3_backend::scan_bundle(path);
            if recs.is_empty() {
                return Err(HostError::PluginNotFound(path.display().to_string()));
            }
            Ok(recs)
        }
        "clap" => {
            let recs = clap_backend::scan_bundle(path);
            if recs.is_empty() {
                return Err(HostError::PluginNotFound(path.display().to_string()));
            }
            Ok(recs)
        }
        #[cfg(target_os = "macos")]
        "component" => {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let canonical_target =
                std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            let matched: Vec<ScannedPluginRecord> = ScannedPluginRecord::scan_au()?
                .into_iter()
                .filter(|info| {
                    let path_match = !info.path.as_os_str().is_empty()
                        && (info.path == path
                            || info.path == canonical_target
                            || std::fs::canonicalize(&info.path)
                                .is_ok_and(|c| c == canonical_target));
                    path_match
                        || (!stem.is_empty() && info.name.to_ascii_lowercase().contains(&stem))
                })
                .collect();
            if matched.is_empty() {
                return Err(HostError::PluginNotFound(format!(
                    "{} (make sure this AudioUnit is registered with macOS)",
                    path.display()
                )));
            }
            Ok(matched)
        }
        other => Err(HostError::UnsupportedFormat(other.to_string())),
    }
}

fn scan_plugins_in_process_records(config: &PluginScanConfig) -> Vec<ScannedPluginRecord> {
    let mut discovered = Vec::new();
    let mut seen_ids = HashSet::new();

    let mut push_unique = |records: Vec<ScannedPluginRecord>| {
        for rec in records {
            let id = rec.descriptor_id();
            if seen_ids.insert(id) {
                discovered.push(rec);
            }
        }
    };

    for dir in &config.clap_paths {
        if dir.exists() {
            push_unique(clap_backend::scan_dir(dir));
        }
    }

    for dir in &config.vst3_paths {
        if dir.exists() {
            push_unique(vst3_backend::scan_dir(dir));
        }
    }

    #[cfg(target_os = "macos")]
    if config.scan_au_registry {
        if let Ok(records) = ScannedPluginRecord::scan_au() {
            push_unique(records);
        }
    }

    for plugin_path in &config.individual_plugins {
        if let Ok(recs) = scan_single_bundle_records(plugin_path) {
            push_unique(recs);
        }
    }

    discovered
}

fn run_out_of_process_scan(
    exe: &Path,
    config: &PluginScanConfig,
) -> Result<Vec<ScannedPluginRecord>, String> {
    let payload = serde_json::to_vec(config).map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .arg("--scan-plugins")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn scanner helper: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&payload)
            .map_err(|e| format!("failed to write scan config: {e}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed to wait for scanner helper: {e}"))?;
    if !output.status.success() {
        return Err(format!("scanner helper exited with {}", output.status));
    }

    serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("invalid scanner helper output: {e}"))
}

fn run_out_of_process_scan_single(
    exe: &Path,
    path: &Path,
) -> Result<Vec<ScannedPluginRecord>, String> {
    let output = Command::new(exe)
        .arg("--scan-single")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("failed to spawn scanner helper: {e}"))?;
    if !output.status.success() {
        return Err(format!("scanner helper exited with {}", output.status));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("invalid scanner helper output: {e}"))
}

/// Entrypoint for the out-of-process scanner mode (`daw --scan-plugins` / `daw --scan-single <path>`).
pub fn run_scanner_cli(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--scan-plugins") => {
            let mut buf = Vec::new();
            let config: PluginScanConfig =
                if std::io::stdin().read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                    serde_json::from_slice(&buf).unwrap_or_else(|_| default_plugin_scan_config())
                } else {
                    default_plugin_scan_config()
                };
            let records = scan_plugins_in_process_records(&config);
            if let Ok(json) = serde_json::to_vec(&records) {
                let _ = std::io::stdout().write_all(&json);
                let _ = std::io::stdout().flush();
                0
            } else {
                1
            }
        }
        Some("--scan-single") => {
            let Some(path) = args.get(1) else {
                return 2;
            };
            match scan_single_bundle_records(Path::new(path)) {
                Ok(records) => {
                    if let Ok(json) = serde_json::to_vec(&records) {
                        let _ = std::io::stdout().write_all(&json);
                        let _ = std::io::stdout().flush();
                        0
                    } else {
                        1
                    }
                }
                Err(_) => 1,
            }
        }
        _ => 2,
    }
}
