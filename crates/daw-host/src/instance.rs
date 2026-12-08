//! Live hosted plugin instance implementing `daw_core::PluginInstance`.

use daw_core::audio::AudioProcessor;
use daw_core::plugin::{PluginDescriptor, PluginInstance};

use crate::editor::{NativeEditorWindow, open_native_window};
use crate::processor::{RackAudioProcessor, SharedPlugin};

/// Handle to an instantiated third-party plugin.
///
/// Holds UI-thread control (editor window lifecycle) while the real-time
/// [`RackAudioProcessor`] can be taken once and moved onto the audio thread.
pub struct RackPluginInstance {
    descriptor: PluginDescriptor,
    plugin: SharedPlugin,
    processor: Option<Box<dyn AudioProcessor>>,
    editor_window: Option<NativeEditorWindow>,
}

impl RackPluginInstance {
    pub(crate) fn new(
        descriptor: PluginDescriptor,
        plugin: SharedPlugin,
        processor: RackAudioProcessor,
    ) -> Self {
        Self {
            descriptor,
            plugin,
            processor: Some(Box::new(processor)),
            editor_window: None,
        }
    }
}

impl PluginInstance for RackPluginInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn open_editor(&mut self) -> Result<(), String> {
        // If a window already exists and is still visible, just bring it to front.
        if let Some(window) = self.editor_window.as_ref() {
            if window.is_visible() {
                window.focus();
                return Ok(());
            }
            // User closed the native window via the OS close button; clean up first.
            self.close_editor();
        }

        let mut plugin = self.plugin.lock();
        let editor = plugin
            .editor()
            .ok_or_else(|| format!("plugin '{}' does not expose a GUI editor", self.descriptor.name))?;

        let window = open_native_window(&self.descriptor.name, editor)?;
        self.editor_window = Some(window);
        Ok(())
    }

    fn close_editor(&mut self) {
        if self.editor_window.is_none() {
            return;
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

    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>> {
        self.processor.take()
    }

    fn save_state(&self) -> Result<Vec<u8>, String> {
        let plugin = self.plugin.lock();
        plugin.save_state().map_err(|e| e.to_string())
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut plugin = self.plugin.lock();
        plugin.load_state(bytes).map_err(|e| e.to_string())
    }
}

impl Drop for RackPluginInstance {
    fn drop(&mut self) {
        self.close_editor();
    }
}
