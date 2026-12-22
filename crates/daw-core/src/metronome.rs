//! Metronome preferences shared by the settings file, the UI, and the audio thread.

use serde::{Deserialize, Serialize};

/// Bars of clicks played before the playhead starts moving.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountIn {
    #[default]
    None,
    OneBar,
    TwoBars,
    FourBars,
}

impl CountIn {
    pub const ALL: [Self; 4] = [Self::None, Self::OneBar, Self::TwoBars, Self::FourBars];

    pub fn bars(self) -> u32 {
        match self {
            Self::None => 0,
            Self::OneBar => 1,
            Self::TwoBars => 2,
            Self::FourBars => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::OneBar => "1 Bar",
            Self::TwoBars => "2 Bars",
            Self::FourBars => "4 Bars",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MetronomeConfig {
    pub enabled: bool,
    pub count_in: CountIn,
    pub only_while_recording: bool,
    /// Linear gain, `0.0..=1.0`.
    pub volume: f32,
}

impl MetronomeConfig {
    pub const DEFAULT_VOLUME: f32 = 0.5;

    /// Bars to count before starting the transport, with or without recording.
    pub fn count_in_bars(&self, recording: bool) -> u32 {
        if self.enabled && (recording || !self.only_while_recording) {
            self.count_in.bars()
        } else {
            0
        }
    }
}

impl Default for MetronomeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            count_in: CountIn::None,
            only_while_recording: false,
            volume: Self::DEFAULT_VOLUME,
        }
    }
}
