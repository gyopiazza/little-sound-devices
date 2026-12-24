//! What the host needs from a plugin format. Adding a format means one [`FormatBackend`] here.

use std::path::{Path, PathBuf};

use daw_core::plugin::{
    PluginDescriptor, PluginFormat, PluginInstance, PluginKind, PluginScanConfig,
};
use serde::{Deserialize, Serialize};

/// Where to look for plugins: a bundle, or for Audio Units possibly the list macOS keeps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScanTarget {
    pub format: PluginFormat,
    pub path: PathBuf,
}

/// A plugin found by a scan, with all that is needed to start it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ScannedPlugin {
    pub format: PluginFormat,
    /// Identifies the plugin within its format.
    pub unique_id: String,
    pub name: String,
    pub vendor: String,
    pub kind: PluginKind,
    /// The bundle, or empty if only the system knows it.
    pub path: PathBuf,
    /// macOS runs the plugin in a process of its own.
    #[serde(default)]
    pub out_of_process: bool,
}

impl ScannedPlugin {
    /// Id of the plugin among those of all formats. Saved in projects.
    pub fn descriptor_id(&self) -> String {
        format!("{}:{}", self.format.id_prefix(), self.unique_id)
    }

    pub fn to_descriptor(&self) -> PluginDescriptor {
        PluginDescriptor {
            id: self.descriptor_id(),
            name: self.name.clone(),
            vendor: self.vendor.clone(),
            format: self.format,
            kind: self.kind,
            uri: if self.path.as_os_str().is_empty() {
                self.unique_id.clone()
            } else {
                self.path.to_string_lossy().into_owned()
            },
        }
    }
}

pub(crate) trait FormatBackend: Sync {
    fn format(&self) -> PluginFormat;

    /// Everything to scan for this format. Must not run any plugin code.
    fn targets(&self, config: &PluginScanConfig) -> Vec<ScanTarget> {
        let format = self.format();
        config
            .folders(format)
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
            .filter(|path| PluginFormat::from_path(path) == Some(format))
            .map(|path| ScanTarget { format, path })
            .collect()
    }

    /// The plugins in one target. May run plugin code, so this belongs in the scanner process.
    fn scan(&self, path: &Path) -> Result<Vec<ScannedPlugin>, String>;

    /// Start a plugin, ready for this sample rate and block size.
    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        plugin: &ScannedPlugin,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Box<dyn PluginInstance>, String>;
}

pub(crate) static BACKENDS: &[&dyn FormatBackend] = &[
    &crate::clap_backend::Clap,
    &crate::vst3_backend::Vst3,
    #[cfg(target_os = "macos")]
    &crate::au_backend::AudioUnits,
];

pub(crate) fn backend(format: PluginFormat) -> Result<&'static dyn FormatBackend, String> {
    BACKENDS
        .iter()
        .copied()
        .find(|b| b.format() == format)
        .ok_or_else(|| format!("{} plugins are not supported here", format.badge()))
}
