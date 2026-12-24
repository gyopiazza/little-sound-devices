//! Plugin host for every format in [`crate::format::BACKENDS`].

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use daw_core::plugin::{
    PluginDescriptor, PluginFormat, PluginHost, PluginInstance, PluginKind, PluginScanConfig,
};
use daw_core::settings::default_plugin_scan_config;
use parking_lot::RwLock;

use crate::format::{BACKENDS, ScanTarget, ScannedPlugin, backend};
use crate::scan::scan;

/// Errors returned by [`RackPluginHost`].
#[derive(Debug)]
pub enum HostError {
    /// Descriptor id was not found in the host's scanned catalog.
    PluginNotFound(String),
    /// The plugin could not be scanned or started.
    LoadFailed(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PluginNotFound(id) => write!(f, "plugin not found in catalog: {id}"),
            Self::LoadFailed(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for HostError {}

/// Hosts plugins of all supported formats.
///
/// Created with [`Self::with_current_exe`], it scans in a process of its own, so unused or broken
/// plugins never load into the app.
#[derive(Default)]
pub struct RackPluginHost {
    catalog: RwLock<HashMap<String, ScannedPlugin>>,
    scanner_exe: Option<PathBuf>,
}

impl RackPluginHost {
    /// A host that scans in this process. Only for tests and tools.
    pub fn new() -> Self {
        Self::default()
    }

    /// A host that starts the current executable with [`crate::SCAN_FLAG`] to scan.
    pub fn with_current_exe() -> Self {
        Self {
            scanner_exe: std::env::current_exe().ok(),
            ..Self::default()
        }
    }

    fn scan(&self, targets: &[ScanTarget]) -> Vec<crate::scan::ScanResult> {
        let results = scan(self.scanner_exe.as_deref(), targets);
        crate::platform::install_ctrl_c_handler();
        results
    }
}

/// A scan does not find out what VST3 plugins without `moduleinfo.json` are; starting them does.
fn keep_learned_kind(plugin: &mut ScannedPlugin, known: &HashMap<String, ScannedPlugin>) {
    if plugin.unique_id.starts_with("path:")
        && known
            .get(&plugin.descriptor_id())
            .is_some_and(|k| k.kind == PluginKind::Instrument)
    {
        plugin.kind = PluginKind::Instrument;
    }
}

impl PluginHost for RackPluginHost {
    type Instance = Box<dyn PluginInstance>;
    type Error = HostError;

    fn scan_plugins(&self) -> Vec<PluginDescriptor> {
        self.scan_plugins_with_config(&default_plugin_scan_config())
    }

    fn scan_plugins_with_config(&self, config: &PluginScanConfig) -> Vec<PluginDescriptor> {
        let mut targets: Vec<ScanTarget> =
            BACKENDS.iter().flat_map(|b| b.targets(config)).collect();
        targets.extend(config.individual_plugins.iter().filter_map(|path| {
            Some(ScanTarget {
                format: PluginFormat::from_path(path)?,
                path: path.clone(),
            })
        }));
        let found = self.scan(&targets).into_iter().flatten().flatten();

        let mut catalog = self.catalog.write();
        let known = std::mem::take(&mut *catalog);
        for mut plugin in found {
            keep_learned_kind(&mut plugin, &known);
            catalog.entry(plugin.descriptor_id()).or_insert(plugin);
        }
        let mut descriptors: Vec<_> = catalog.values().map(ScannedPlugin::to_descriptor).collect();
        drop(catalog);

        descriptors.sort_by_cached_key(|d| {
            (d.name.to_lowercase(), d.format.badge(), d.id.clone())
        });
        descriptors
    }

    fn scan_single_plugin(&self, path: &Path) -> Result<Vec<PluginDescriptor>, Self::Error> {
        if !path.exists() {
            return Err(HostError::PluginNotFound(path.display().to_string()));
        }
        let format = PluginFormat::from_path(path)
            .ok_or_else(|| HostError::LoadFailed(format!("{} is not a plugin", path.display())))?;
        let target = ScanTarget {
            format,
            path: path.to_path_buf(),
        };
        let found = self
            .scan(&[target])
            .remove(0)
            .map_err(HostError::LoadFailed)?;
        if found.is_empty() {
            return Err(HostError::PluginNotFound(path.display().to_string()));
        }

        let mut catalog = self.catalog.write();
        Ok(found
            .into_iter()
            .map(|mut plugin| {
                keep_learned_kind(&mut plugin, &catalog);
                let descriptor = plugin.to_descriptor();
                catalog.insert(descriptor.id.clone(), plugin);
                descriptor
            })
            .collect())
    }

    /// Only true for plugins that macOS runs in another process: none of their code runs here.
    /// JUCE, which many plugins are built with, takes the thread that starts it for the main
    /// thread, and crashes once the real one sends it events.
    fn starts_in_background(&self, descriptor: &PluginDescriptor) -> bool {
        let catalog = self.catalog.read();
        catalog.get(&descriptor.id).is_some_and(|p| p.out_of_process)
    }

    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Self::Instance, Self::Error> {
        let find = || self.catalog.read().get(&descriptor.id).cloned();
        let plugin = find()
            .or_else(|| {
                let bundle = Path::new(&descriptor.uri);
                self.scan_single_plugin(bundle).ok()?;
                find()
            })
            .ok_or_else(|| HostError::PluginNotFound(descriptor.id.clone()))?;

        let instance = backend(plugin.format)
            .and_then(|b| b.instantiate(descriptor, &plugin, sample_rate, max_block_size))
            .map_err(HostError::LoadFailed)?;
        if instance.descriptor().kind == PluginKind::Instrument
            && let Some(known) = self.catalog.write().get_mut(&descriptor.id)
        {
            known.kind = PluginKind::Instrument;
        }
        Ok(instance)
    }
}
