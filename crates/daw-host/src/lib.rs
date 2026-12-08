//! Cross-format plugin host (VST3, CLAP, AU) backed by `truce-rack`.

mod editor;
mod host;
mod instance;
pub mod platform;
mod processor;

pub use host::{HostError, RackPluginHost, run_scanner_cli};
pub use instance::RackPluginInstance;
pub use platform::{SpacebarMonitor, install_ctrl_c_handler};
pub use processor::RackAudioProcessor;

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::plugin::{PluginDescriptor, PluginFormat, PluginHost, PluginKind};

    #[test]
    fn host_new_and_scan_plugins_does_not_panic() {
        let host = RackPluginHost::new();
        let plugins = host.scan_plugins();

        // Verify results are sorted alphabetically by lowercase name.
        for window in plugins.windows(2) {
            assert!(
                window[0].name.to_lowercase() <= window[1].name.to_lowercase(),
                "plugins not sorted: '{}' > '{}'",
                window[0].name,
                window[1].name
            );
        }

        // Every descriptor must have a non-empty id in `format:unique_id` form.
        for desc in &plugins {
            assert!(
                desc.id.contains(':'),
                "descriptor id missing format prefix: {}",
                desc.id
            );
        }
    }

    #[test]
    fn instantiate_unknown_plugin_returns_not_found() {
        let host = RackPluginHost::new();
        let fake = PluginDescriptor {
            id: "clap:com.example.nonexistent".into(),
            name: "Nonexistent".into(),
            vendor: "Example".into(),
            format: PluginFormat::Clap,
            kind: PluginKind::Effect,
            uri: String::new(),
        };

        let err = host
            .instantiate(&fake, 48_000.0, 512)
            .err()
            .expect("expected PluginNotFound error");
        assert!(matches!(err, HostError::PluginNotFound(_)));
    }
}
