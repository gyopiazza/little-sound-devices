//! Unified hosted plugin instance implementing `daw_core::PluginInstance`
//! across VST3 (`vst3-host`), CLAP (`clack-host`), and macOS AudioUnit (`truce-rack-au`).

use daw_core::audio::AudioProcessor;
use daw_core::plugin::{EditorWindowId, PluginDescriptor, PluginInstance, PluginParamInfo};

use crate::clap_backend::ClapHostedInstance;
use crate::vst3_backend::Vst3HostedInstance;

#[cfg(target_os = "macos")]
use crate::audio_unit::{self, AudioUnitRef};
#[cfg(target_os = "macos")]
use crate::editor::NativeEditorWindow;
#[cfg(target_os = "macos")]
use crate::processor::{AuAudioProcessor, SharedPlugin};
#[cfg(target_os = "macos")]
use truce_rack::core::editor::WindowHandle;

/// Handle to an instantiated third-party plugin (VST3, CLAP, or macOS AU).
pub struct RackPluginInstance(InstanceInner);

enum InstanceInner {
    Vst3(Vst3HostedInstance),
    Clap(ClapHostedInstance),
    #[cfg(target_os = "macos")]
    Au(AuHostedInstance),
}

impl RackPluginInstance {
    pub(crate) fn from_vst3(inst: Vst3HostedInstance) -> Self {
        Self(InstanceInner::Vst3(inst))
    }

    pub(crate) fn from_clap(inst: ClapHostedInstance) -> Self {
        Self(InstanceInner::Clap(inst))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn from_au(inst: AuHostedInstance) -> Self {
        Self(InstanceInner::Au(inst))
    }
}

impl PluginInstance for RackPluginInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        match &self.0 {
            InstanceInner::Vst3(i) => i.descriptor(),
            InstanceInner::Clap(i) => i.descriptor(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.descriptor(),
        }
    }

    fn open_editor(&mut self) -> Result<(), String> {
        match &mut self.0 {
            InstanceInner::Vst3(i) => i.open_editor(),
            InstanceInner::Clap(i) => i.open_editor(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.open_editor(),
        }
    }

    fn close_editor(&mut self) {
        match &mut self.0 {
            InstanceInner::Vst3(i) => i.close_editor(),
            InstanceInner::Clap(i) => i.close_editor(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.close_editor(),
        }
    }

    fn is_editor_open(&self) -> bool {
        match &self.0 {
            InstanceInner::Vst3(i) => i.is_editor_open(),
            InstanceInner::Clap(i) => i.is_editor_open(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.is_editor_open(),
        }
    }

    fn editor_window(&self) -> Option<EditorWindowId> {
        match &self.0 {
            InstanceInner::Vst3(i) => i.editor_window(),
            InstanceInner::Clap(i) => i.editor_window(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.editor_window(),
        }
    }

    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>> {
        match &mut self.0 {
            InstanceInner::Vst3(i) => i.take_processor(),
            InstanceInner::Clap(i) => i.take_processor(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.take_processor(),
        }
    }

    fn save_state(&self) -> Result<Vec<u8>, String> {
        match &self.0 {
            InstanceInner::Vst3(i) => i.save_state(),
            InstanceInner::Clap(i) => i.save_state(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.save_state(),
        }
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        match &mut self.0 {
            InstanceInner::Vst3(i) => i.load_state(bytes),
            InstanceInner::Clap(i) => i.load_state(bytes),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.load_state(bytes),
        }
    }

    fn parameters(&self) -> Vec<PluginParamInfo> {
        match &self.0 {
            InstanceInner::Vst3(i) => i.parameters(),
            InstanceInner::Clap(i) => i.parameters(),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.parameters(),
        }
    }

    fn set_parameters(&mut self, values: &[(u32, f64)]) -> Result<(), String> {
        match &mut self.0 {
            InstanceInner::Vst3(i) => i.set_parameters(values),
            InstanceInner::Clap(i) => i.set_parameters(values),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.set_parameters(values),
        }
    }

    fn parameter_text(&self, id: u32, normalized: f64) -> Option<String> {
        match &self.0 {
            InstanceInner::Vst3(i) => i.parameter_text(id, normalized),
            InstanceInner::Clap(i) => i.parameter_text(id, normalized),
            #[cfg(target_os = "macos")]
            InstanceInner::Au(i) => i.parameter_text(id, normalized),
        }
    }
}

#[cfg(target_os = "macos")]
pub struct AuHostedInstance {
    descriptor: PluginDescriptor,
    plugin: SharedPlugin,
    /// The unit inside `plugin`, valid for as long as that lives.
    unit: AudioUnitRef,
    processor: Option<Box<dyn AudioProcessor>>,
    editor_window: Option<NativeEditorWindow>,
}

#[cfg(target_os = "macos")]
impl AuHostedInstance {
    pub(crate) fn new(
        descriptor: PluginDescriptor,
        plugin: SharedPlugin,
        unit: AudioUnitRef,
        processor: AuAudioProcessor,
    ) -> Self {
        Self {
            descriptor,
            plugin,
            unit,
            processor: Some(Box::new(processor)),
            editor_window: None,
        }
    }
}

#[cfg(target_os = "macos")]
impl PluginInstance for AuHostedInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn open_editor(&mut self) -> Result<(), String> {
        // Also after the user closed it: a plugin in another process shows its interface in the
        // first view it is asked for, and leaves any later one empty.
        if let Some(window) = &self.editor_window {
            window.focus();
            return Ok(());
        }

        let name = &self.descriptor.name;
        let own_view = match self.plugin.lock().editor() {
            Some(editor) => NativeEditorWindow::open_with_view(name, None, |raw_view, scale| {
                editor
                    .open(WindowHandle::NSView(raw_view), scale)
                    .map_err(|err| format!("{name} could not open its window: {err}"))?;
                editor.show();
                // `editor.size()` counts parts that are clipped, so let the view speak for itself.
                Ok(None)
            }),
            None => Err(format!("{name} has no window of its own")),
        };
        let window = own_view.or_else(|err| {
            let view = audio_unit::parameter_view(self.unit).ok_or(err)?;
            NativeEditorWindow::open_scrolling(name, view)
        })?;
        self.editor_window = Some(window);
        Ok(())
    }

    fn close_editor(&mut self) {
        if self.editor_window.is_none() {
            return;
        }
        if let Some(window) = &self.editor_window {
            window.release_view();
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

    fn editor_window(&self) -> Option<EditorWindowId> {
        self.editor_window.as_ref().map(NativeEditorWindow::id)
    }

    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>> {
        self.processor.take()
    }

    fn save_state(&self) -> Result<Vec<u8>, String> {
        let plugin = self.plugin.lock_between_blocks();
        plugin.save_state().map_err(|e| e.to_string())
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut plugin = self.plugin.lock();
        plugin.load_state(bytes).map_err(|e| e.to_string())
    }

    fn parameters(&self) -> Vec<PluginParamInfo> {
        let plugin = self.plugin.lock_between_blocks();
        crate::processor::au_parameters(plugin.as_ref())
    }

    fn set_parameters(&mut self, values: &[(u32, f64)]) -> Result<(), String> {
        let mut plugin = self.plugin.lock_between_blocks();
        crate::processor::au_set_parameters(plugin.as_mut(), values)
    }

    fn parameter_text(&self, id: u32, normalized: f64) -> Option<String> {
        crate::processor::au_parameter_text(self.plugin.lock().as_ref(), id, normalized)
    }
}

#[cfg(target_os = "macos")]
impl Drop for AuHostedInstance {
    fn drop(&mut self) {
        self.close_editor();
    }
}
