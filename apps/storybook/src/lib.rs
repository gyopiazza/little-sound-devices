//! Internal Storybook plugin for visually testing all `ui::kit` components,
//! variants, design tokens, and skins in standalone or DAW host windows.

pub mod icons;
pub mod tokens_lab;
pub mod ui;

use std::num::NonZeroU32;
use std::sync::Arc;

use nice_plug::prelude::*;
use ::ui::core::shell::{EditorState, PluginEditor, Repaint};

pub const WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(1120.0, 760.0);
pub const MIN_WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(820.0, 560.0);
const RESIZE_HINT: ResizeHint = ResizeHint::resizable().with_min_logical_size(MIN_WINDOW_SIZE);

#[derive(Params, Default)]
pub struct StorybookParams {}

pub struct Storybook {
    params: Arc<StorybookParams>,
    editor_state: Arc<EditorState>,
    repaint: Repaint,
}

impl Default for Storybook {
    fn default() -> Self {
        Self {
            params: Arc::new(StorybookParams::default()),
            editor_state: ui::new_state(WINDOW_SIZE),
            repaint: ui::new_repaint(),
        }
    }
}

impl Plugin for Storybook {
    const NAME: &'static str = "UI Storybook";
    const VENDOR: &'static str = "Little Sound Devices";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        aux_input_ports: &[],
        aux_output_ports: &[],
        names: PortNames::const_default(),
    }];

    type Editor = PluginEditor;
    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        ui::open(
            self.editor_state.clone(),
            self.repaint.clone(),
            Self::NAME,
            RESIZE_HINT,
        )
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        _context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        for channel_samples in buffer.iter_samples() {
            for sample in channel_samples {
                *sample = 0.0;
            }
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for Storybook {
    const CLAP_ID: &'static str = "com.littlesounddevices.storybook";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Internal visual testing tool for ui::kit components and skins");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::Utility, ClapFeature::Stereo];
}

impl Vst3Plugin for Storybook {
    const VST3_CLASS_ID: [u8; 16] = *b"LSDUIStorybook01";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Tools];
}

nice_export_clap!(Storybook);
nice_export_vst3!(Storybook);
