//! Zero-cost plugin hosting abstractions.
//!
//! `daw-host` implements these traits using `truce-rack` (VST3, CLAP, AU),
//! keeping the rest of the DAW completely independent of the hosting library.

use crate::audio::AudioProcessor;

/// Supported third-party (and future native) plugin formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

/// Whether a plugin is an instrument (synth/sampler) or audio effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginKind {
    Instrument,
    Effect,
}

/// Metadata describing an installed plugin discovered by a `PluginHost`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDescriptor {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub format: PluginFormat,
    pub kind: PluginKind,
    /// Format-specific path or identifier used to instantiate the plugin.
    pub uri: String,
}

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

    /// Take the real-time `AudioProcessor` to move onto the audio thread.
    /// Can only be taken once per loaded instance.
    fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>>;
}

/// Swappable plugin host abstraction (scanning + instantiation).
pub trait PluginHost {
    type Instance: PluginInstance;
    type Error: std::fmt::Display;

    /// Scan system directories for installed plugins (VST3, CLAP, AU).
    fn scan_plugins(&self) -> Vec<PluginDescriptor>;

    /// Instantiate a plugin from its descriptor, prepared for the given audio config.
    fn instantiate(
        &self,
        descriptor: &PluginDescriptor,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<Self::Instance, Self::Error>;
}
