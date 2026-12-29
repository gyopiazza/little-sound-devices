//! Hosts plugins of every format behind `daw_core::PluginHost`, and draws the native overlay.

#[cfg(target_os = "macos")]
mod au_backend;
#[cfg(target_os = "macos")]
mod audio_unit;
mod block_lock;
mod clap_backend;
mod clap_notes;
mod editor;
mod format;
mod host;
pub mod overlay;
pub mod platform;
mod plugin_io;
mod scan;
mod vst3_backend;

pub use host::{HostError, RackPluginHost};
pub use overlay::{
    AutomatedControl, AutomatedLook, DigitStyle, FaderStyle, KnobStyle, LiveOverlay, MeterSlot, MeterSource,
    OverlayLayout, OverlayRect, OverlayStyle, OverlayTick, ScopeSlot,
    PreviewPlayhead,
};
pub use platform::{
    DisplayDriver, PluginWindowEvent, PluginWindowMonitor, install_ctrl_c_handler,
    request_window_display,
};
pub use scan::{SCAN_FLAG, run_scanner_cli};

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

    #[test]
    fn bundled_sonomori_vst3_and_clap_process_cleanly_if_present() {
        use daw_core::PluginInstance as _;
        let bundled = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bundled");
        for file in ["Sonomori.vst3", "Sonomori.clap"] {
            let path = bundled.join(file);
            if !path.exists() {
                continue;
            }
            let host = RackPluginHost::new();
            let descs = host
                .scan_single_plugin(&path)
                .unwrap_or_else(|e| panic!("failed to scan {file}: {e}"));
            assert!(!descs.is_empty(), "expected descriptor from {file}");
            for desc in descs {
                let mut inst = host
                    .instantiate(&desc, 48_000.0, 4096)
                    .unwrap_or_else(|e| panic!("failed to instantiate {file}: {e}"));
                let _ = inst.save_state();
                let mut proc = inst.take_processor().expect("processor");
                let mut left = vec![0.0f32; 512];
                let mut right = vec![0.0f32; 512];
                let mut midi_out = daw_core::MidiBuffer::with_capacity(64);
                proc.process(&mut left, &mut right, &[], &mut midi_out, &Default::default());
            }
        }
    }
}
