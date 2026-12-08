//! Cross-format plugin host implementing `daw_core::PluginHost`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use daw_core::plugin::{
    PluginDescriptor, PluginFormat, PluginHost, PluginKind, PluginScanConfig,
};
use daw_core::settings::default_plugin_scan_config;
use parking_lot::{Mutex, RwLock};
use truce_rack::clap::ClapScanner;
use truce_rack::core::bus::{BusLayout, ChannelConfig};
use truce_rack::core::info::{PluginCategory, PluginInfo};
use truce_rack::core::plugin::Plugin;
use truce_rack::core::scanner::PluginScanner;
use truce_rack::vst3::Vst3Scanner;

#[cfg(target_os = "macos")]
use truce_rack::au::AuScanner;

use crate::instance::RackPluginInstance;
use crate::processor::{MAX_CHANNELS, RackAudioProcessor};

/// Errors returned by [`RackPluginHost::instantiate`].
#[derive(Debug)]
pub enum HostError {
    /// Descriptor id was not found in the host's scanned catalog.
    PluginNotFound(String),
    /// Plugin format is not supported on this platform.
    UnsupportedFormat(String),
    /// Underlying `truce-rack` load or activation error.
    Rack(truce_rack::core::Error),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PluginNotFound(id) => write!(f, "plugin not found in catalog: {id}"),
            Self::UnsupportedFormat(fmt_name) => write!(f, "unsupported plugin format: {fmt_name}"),
            Self::Rack(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for HostError {}

impl From<truce_rack::core::Error> for HostError {
    fn from(err: truce_rack::core::Error) -> Self {
        Self::Rack(err)
    }
}

/// Multi-format plugin host backed by `truce-rack` (CLAP, VST3, and AU on macOS).
pub struct RackPluginHost {
    catalog: RwLock<HashMap<String, PluginInfo>>,
}

impl RackPluginHost {
    /// Create a new empty plugin host. Call [`PluginHost::scan_plugins`] to
    /// populate the plugin catalog.
    pub fn new() -> Self {
        Self {
            catalog: RwLock::new(HashMap::new()),
        }
    }

    fn descriptor_id(info: &PluginInfo) -> String {
        format!("{}:{}", info.format, info.unique_id)
    }

    fn to_descriptor(info: &PluginInfo) -> PluginDescriptor {
        let format = match info.format {
            "clap" => PluginFormat::Clap,
            "vst3" => PluginFormat::Vst3,
            "au" => PluginFormat::AudioUnit,
            _ => PluginFormat::Native,
        };

        let kind = match info.category {
            PluginCategory::Instrument => PluginKind::Instrument,
            PluginCategory::Effect
            | PluginCategory::NoteEffect
            | PluginCategory::Analyzer
            | PluginCategory::Tool => PluginKind::Effect,
        };

        let uri = if info.path.as_os_str().is_empty() {
            info.unique_id.clone()
        } else {
            info.path.to_string_lossy().into_owned()
        };

        PluginDescriptor {
            id: Self::descriptor_id(info),
            name: info.name.clone(),
            vendor: info.vendor.clone(),
            format,
            kind,
            uri,
        }
    }

    fn select_layout(plugin: &dyn Plugin<f32>, kind: PluginKind) -> BusLayout {
        let supported = plugin.supported_layouts();

        let fits_limits = |layout: &BusLayout| {
            layout.total_input_channels() as usize <= MAX_CHANNELS
                && layout.total_output_channels() as usize <= MAX_CHANNELS
        };

        // Prefer a stereo output layout matching the plugin kind.
        let preferred = supported.iter().find(|layout| {
            if !fits_limits(layout) {
                return false;
            }
            let stereo_out = layout
                .outputs
                .first()
                .is_some_and(|b| b.channels == ChannelConfig::Stereo);
            if !stereo_out {
                return false;
            }
            match kind {
                PluginKind::Instrument => layout.inputs.is_empty(),
                PluginKind::Effect => layout
                    .inputs
                    .first()
                    .is_some_and(|b| b.channels == ChannelConfig::Stereo),
            }
        });

        if let Some(layout) = preferred {
            return layout.clone();
        }

        // Fallback to any stereo-out layout within channel limits.
        if let Some(layout) = supported.iter().find(|layout| {
            fits_limits(layout)
                && layout
                    .outputs
                    .first()
                    .is_some_and(|b| b.channels == ChannelConfig::Stereo)
        }) {
            return layout.clone();
        }

        // Final fallback: first supported layout, or stereo default.
        supported
            .iter()
            .find(|l| fits_limits(l))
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
        let mut discovered = Vec::new();
        let mut seen_ids = HashSet::new();

        let mut push_unique = |infos: Vec<PluginInfo>| {
            for info in infos {
                let id = Self::descriptor_id(&info);
                if seen_ids.insert(id) {
                    discovered.push(info);
                }
            }
        };

        // 1. Scan configured CLAP directories
        let clap = ClapScanner::new();
        for dir in &config.clap_paths {
            if dir.exists() {
                if let Ok(plugins) = clap.scan_path(dir) {
                    push_unique(plugins);
                }
            }
        }

        // 2. Scan configured VST3 directories
        let vst3 = Vst3Scanner::new();
        for dir in &config.vst3_paths {
            if dir.exists() {
                if let Ok(plugins) = vst3.scan_path(dir) {
                    push_unique(plugins);
                }
            }
        }

        // 3. Scan AudioUnit registry on macOS if enabled
        #[cfg(target_os = "macos")]
        if config.scan_au_registry {
            if let Ok(au_plugins) = AuScanner::new().scan() {
                push_unique(au_plugins);
            }
        }

        // 4. Scan individually added plugin files/bundles
        for plugin_path in &config.individual_plugins {
            if let Ok(infos) = scan_single_bundle_infos(plugin_path) {
                push_unique(infos);
            }
        }

        // Re-assert SIGINT handler in case any dlopen'd plugin altered signal disposition.
        crate::platform::install_ctrl_c_handler();

        let mut catalog = self.catalog.write();
        catalog.clear();

        let mut descriptors = Vec::with_capacity(discovered.len());
        for info in discovered {
            let desc = Self::to_descriptor(&info);
            catalog.insert(desc.id.clone(), info);
            descriptors.push(desc);
        }
        drop(catalog);

        descriptors.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.format.badge().cmp(b.format.badge()))
                .then_with(|| a.id.cmp(&b.id))
        });

        descriptors
    }

    fn scan_single_plugin(&self, path: &Path) -> Result<Vec<PluginDescriptor>, Self::Error> {
        let infos = scan_single_bundle_infos(path)?;
        crate::platform::install_ctrl_c_handler();

        let mut catalog = self.catalog.write();
        let mut descriptors = Vec::with_capacity(infos.len());
        for info in infos {
            let desc = Self::to_descriptor(&info);
            catalog.insert(desc.id.clone(), info);
            descriptors.push(desc);
        }
        Ok(descriptors)
    }

    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Self::Instance, Self::Error> {
        let mut info_opt = self.catalog.read().get(&descriptor.id).cloned();

        // Fallback: if loading a saved project or dropped plugin whose ID isn't yet
        // in the catalog, try scanning its URI path directly.
        if info_opt.is_none() && !descriptor.uri.is_empty() {
            let uri_path = PathBuf::from(&descriptor.uri);
            if uri_path.exists() {
                let _ = self.scan_single_plugin(&uri_path);
                info_opt = self.catalog.read().get(&descriptor.id).cloned();
            }
        }

        let info = info_opt.ok_or_else(|| HostError::PluginNotFound(descriptor.id.clone()))?;

        let mut plugin: Box<dyn Plugin<f32>> = match info.format {
            "clap" => Box::new(ClapScanner::new().load(&info)?),
            "vst3" => Box::new(Vst3Scanner::new().load(&info)?),
            #[cfg(target_os = "macos")]
            "au" => Box::new(AuScanner::new().load(&info)?),
            other => return Err(HostError::UnsupportedFormat(other.to_string())),
        };

        let layout = Self::select_layout(plugin.as_ref(), descriptor.kind);
        plugin.activate(layout.clone(), sample_rate, max_block_size)?;

        let shared = Arc::new(Mutex::new(plugin));
        let processor = RackAudioProcessor::new(
            Arc::clone(&shared),
            layout,
            sample_rate,
            max_block_size,
        );

        Ok(RackPluginInstance::new(descriptor.clone(), shared, processor))
    }
}

/// Scan a single `.clap`, `.vst3`, or `.component` (AU) bundle/file path.
fn scan_single_bundle_infos(path: &Path) -> Result<Vec<PluginInfo>, HostError> {
    if !path.exists() {
        return Err(HostError::PluginNotFound(path.display().to_string()));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let canonical_target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let target_file_name = path.file_name().map(|n| n.to_os_string());

    let matches_target = |info_path: &Path| -> bool {
        let canon = std::fs::canonicalize(info_path).unwrap_or_else(|_| info_path.to_path_buf());
        if canon == canonical_target {
            return true;
        }
        if let Some(ref tf) = target_file_name {
            if info_path.file_name().is_some_and(|n| n == tf.as_os_str()) {
                return true;
            }
        }
        false
    };

    match ext.as_str() {
        "clap" => {
            let parent = path
                .parent()
                .ok_or_else(|| HostError::PluginNotFound(path.display().to_string()))?;
            let all = ClapScanner::new().scan_path(parent)?;
            let matched: Vec<PluginInfo> = all
                .into_iter()
                .filter(|info| matches_target(&info.path))
                .collect();
            if matched.is_empty() {
                return Err(HostError::PluginNotFound(path.display().to_string()));
            }
            Ok(matched)
        }
        "vst3" => {
            let parent = path
                .parent()
                .ok_or_else(|| HostError::PluginNotFound(path.display().to_string()))?;
            let all = Vst3Scanner::new().scan_path(parent)?;
            let matched: Vec<PluginInfo> = all
                .into_iter()
                .filter(|info| matches_target(&info.path))
                .collect();
            if matched.is_empty() {
                return Err(HostError::PluginNotFound(path.display().to_string()));
            }
            Ok(matched)
        }
        #[cfg(target_os = "macos")]
        "component" => {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let all = AuScanner::new().scan()?;
            let matched: Vec<PluginInfo> = all
                .into_iter()
                .filter(|info| {
                    (!info.path.as_os_str().is_empty() && matches_target(&info.path))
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
