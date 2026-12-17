//! Ableton-modeled audio clip warping, pitch transposition, gain, and render cache keys.
//!
//! Pure domain logic with zero DSP/UI/OS dependencies:
//! - [`WarpMarker`]: pins an immutable source timestamp (seconds) to a clip-local beat.
//! - [`WarpMode`]: selects how audio is stretched/compressed (`Beats`, `Tones`, `Texture`,
//!   `RePitch`, `Complex`, `ComplexPro`).
//! - [`WarpSettings`]: per-clip warp configuration (toggle, `seg_bpm`, mode, markers).
//! - [`WarpMap`] & [`WarpSegment`]: bijective piecewise-linear mapping between source seconds
//!   and clip-local beats, producing segments for whole-clip or per-segment rendering (and
//!   future Grooves / Quantization / Auto-Warp).
//! - [`RenderCacheKey`]: content-addressed key for sharing rendered playback buffers.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};

/// Bumped whenever offline SRC / time-stretching DSP changes so stale caches are ignored.
pub const RENDER_VERSION: u32 = 1;

/// Minimum spacing between adjacent warp markers (in seconds and in beats) to avoid
/// degenerate zero-length segments or extreme stretch ratios.
pub const MIN_WARP_MARKER_GAP: f64 = 1e-3;

/// Minimum / maximum segment BPM supported by warp segments.
pub const MIN_SEG_BPM: f64 = 20.0;
pub const MAX_SEG_BPM: f64 = 999.0;

/// Minimum / maximum stretch ratio (`output_secs / source_secs`) clamped for DSP stability.
pub const MIN_STRETCH_RATIO: f64 = 0.125;
pub const MAX_STRETCH_RATIO: f64 = 8.0;

/// Minimum / maximum clip pitch transposition in semitones.
pub const MIN_CLIP_TRANSPOSE_SEMITONES: f32 = -48.0;
pub const MAX_CLIP_TRANSPOSE_SEMITONES: f32 = 48.0;

/// Minimum finite clip gain in dB (values below snap to `-inf dB` / linear `0.0`).
pub const MIN_CLIP_GAIN_DB: f32 = -60.0;
/// Maximum clip gain in dB (`+24 dB`, matching Ableton Live's Clip Gain ceiling).
pub const MAX_CLIP_GAIN_DB: f32 = 24.0;
/// Maximum linear clip gain (`10^(24/20) ≈ 15.8489`).
pub const MAX_CLIP_GAIN_LINEAR: f32 = 15.848_932;

/// Default linear clip gain (`1.0` = `0.0 dB`).
#[inline]
pub const fn default_clip_gain() -> f32 {
    1.0
}

/// Sanitize a linear clip gain into `0.0..=MAX_CLIP_GAIN_LINEAR`.
#[inline]
pub fn sanitize_clip_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, MAX_CLIP_GAIN_LINEAR)
    } else {
        1.0
    }
}

/// Convert linear clip gain (`0.0..=MAX_CLIP_GAIN_LINEAR`) to decibels (`-inf..=+24.0`).
#[inline]
pub fn clip_gain_to_db(gain: f32) -> f32 {
    if !gain.is_finite() || gain <= 1e-4 {
        f32::NEG_INFINITY
    } else {
        (20.0 * gain.log10()).clamp(MIN_CLIP_GAIN_DB, MAX_CLIP_GAIN_DB)
    }
}

/// Convert decibels (`-60.0..=+24.0`, with `<= -60.0` snapping to `0.0`) to linear clip gain.
#[inline]
pub fn db_to_clip_gain(db: f32) -> f32 {
    if !db.is_finite() || db <= MIN_CLIP_GAIN_DB {
        0.0
    } else {
        10.0_f32.powf(db.clamp(MIN_CLIP_GAIN_DB, MAX_CLIP_GAIN_DB) / 20.0)
    }
}

/// Format a linear clip gain for UI readouts (e.g. `"+0.0 dB"`, `"-6.0 dB"`, `"-inf"`).
pub fn format_clip_gain_db(gain: f32) -> String {
    let db = clip_gain_to_db(gain);
    if !db.is_finite() {
        "-inf".to_string()
    } else if db.abs() < 0.05 {
        "0.0 dB".to_string()
    } else {
        format!("{db:+.1} dB")
    }
}

/// Sanitize clip pitch transposition into `MIN_CLIP_TRANSPOSE_SEMITONES..=MAX_CLIP_TRANSPOSE_SEMITONES`.
#[inline]
pub fn sanitize_transpose_semitones(st: f32) -> f32 {
    if st.is_finite() {
        st.clamp(MIN_CLIP_TRANSPOSE_SEMITONES, MAX_CLIP_TRANSPOSE_SEMITONES)
    } else {
        0.0
    }
}

/// Format pitch transposition in semitones (e.g. `"0 st"`, `"+7 st"`, `"-12.5 st"`).
pub fn format_transpose_semitones(st: f32) -> String {
    if st.abs() < 0.005 {
        "0 st".to_string()
    } else if (st - st.round()).abs() < 0.01 {
        format!("{:+} st", st.round() as i32)
    } else {
        format!("{st:+.1} st")
    }
}

/// Pins an immutable point in the source audio file (`source_sec`) to a clip-local `beat`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WarpMarker {
    /// Timestamp in the immutable `source` audio buffer (seconds).
    pub source_sec: f64,
    /// Musical position in clip-local beat space (relative to source start).
    pub beat: f64,
}

impl WarpMarker {
    #[inline]
    pub const fn new(source_sec: f64, beat: f64) -> Self {
        Self { source_sec, beat }
    }
}

/// Transient / subdivision preservation unit for [`WarpMode::Beats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BeatsPreserve {
    #[default]
    Transients,
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
}

impl BeatsPreserve {
    pub const ALL: [Self; 5] = [
        Self::Transients,
        Self::Quarter,
        Self::Eighth,
        Self::Sixteenth,
        Self::ThirtySecond,
    ];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Transients => "Transients",
            Self::Quarter => "1/4",
            Self::Eighth => "1/8",
            Self::Sixteenth => "1/16",
            Self::ThirtySecond => "1/32",
        }
    }

    /// Beat length of each slice for grid-based preservation (also used as v1 fallback for
    /// `Transients` until onset detection is added).
    #[inline]
    pub const fn slice_beats(self) -> f64 {
        match self {
            Self::Transients => 0.25, // 1/16 fallback until transient detection lands
            Self::Quarter => 1.0,
            Self::Eighth => 0.5,
            Self::Sixteenth => 0.25,
            Self::ThirtySecond => 0.125,
        }
    }

    #[inline]
    pub const fn next(self) -> Self {
        match self {
            Self::Transients => Self::Quarter,
            Self::Quarter => Self::Eighth,
            Self::Eighth => Self::Sixteenth,
            Self::Sixteenth => Self::ThirtySecond,
            Self::ThirtySecond => Self::Transients,
        }
    }
}

/// Gap-filling loop behavior when stretching slices in [`WarpMode::Beats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BeatsLoopMode {
    /// Play each slice once and decay to silence.
    Off,
    /// Repeat slice forward when stretched.
    Forward,
    /// Bounce forward-backward when stretched (Ableton Live default).
    #[default]
    PingPong,
}

impl BeatsLoopMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Forward, Self::PingPong];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Forward => "Fwd",
            Self::PingPong => "Fwd-Back",
        }
    }

    #[inline]
    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::Forward,
            Self::Forward => Self::PingPong,
            Self::PingPong => Self::Off,
        }
    }
}

/// Ableton-modeled time-stretching algorithm and mode-specific parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WarpMode {
    Beats {
        #[serde(default)]
        preserve: BeatsPreserve,
        #[serde(default)]
        loop_mode: BeatsLoopMode,
        /// Transient decay envelope in `0.0..=1.0` (displayed as `0..=100`).
        #[serde(default = "default_beats_envelope")]
        envelope: f32,
    },
    Tones {
        /// Grain size in milliseconds (`12.0..=100.0`, default `30.0`).
        #[serde(default = "default_tones_grain_ms")]
        grain_size_ms: f32,
    },
    Texture {
        /// Grain size (`2.0..=263.0`, default `65.0`).
        #[serde(default = "default_texture_grain")]
        grain_size: f32,
        /// Randomization / jitter in `0.0..=1.0` (displayed as `0..=100`, default `0.0`).
        #[serde(default)]
        flux: f32,
    },
    RePitch,
    Complex,
    ComplexPro {
        /// Formant preservation in `0.0..=1.0` (displayed as `0..=100`, default `1.0`).
        #[serde(default = "default_complex_pro_formants")]
        formants: f32,
        /// Spectral envelope parameter (`8.0..=256.0`, default `128.0`).
        #[serde(default = "default_complex_pro_envelope")]
        envelope: f32,
    },
}

const fn default_beats_envelope() -> f32 {
    1.0
}
const fn default_tones_grain_ms() -> f32 {
    30.0
}
const fn default_texture_grain() -> f32 {
    65.0
}
const fn default_complex_pro_formants() -> f32 {
    1.0
}
const fn default_complex_pro_envelope() -> f32 {
    128.0
}

impl Default for WarpMode {
    fn default() -> Self {
        Self::Beats {
            preserve: BeatsPreserve::Transients,
            loop_mode: BeatsLoopMode::PingPong,
            envelope: 1.0,
        }
    }
}

impl WarpMode {
    pub const KIND_LABELS: [&'static str; 6] = [
        "Beats",
        "Tones",
        "Texture",
        "Re-Pitch",
        "Complex",
        "Complex Pro",
    ];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Beats { .. } => "Beats",
            Self::Tones { .. } => "Tones",
            Self::Texture { .. } => "Texture",
            Self::RePitch => "Re-Pitch",
            Self::Complex => "Complex",
            Self::ComplexPro { .. } => "Complex Pro",
        }
    }

    #[inline]
    pub const fn kind_index(self) -> usize {
        match self {
            Self::Beats { .. } => 0,
            Self::Tones { .. } => 1,
            Self::Texture { .. } => 2,
            Self::RePitch => 3,
            Self::Complex => 4,
            Self::ComplexPro { .. } => 5,
        }
    }

    #[inline]
    pub const fn default_for_kind(idx: usize) -> Self {
        match idx {
            0 => Self::Beats {
                preserve: BeatsPreserve::Transients,
                loop_mode: BeatsLoopMode::PingPong,
                envelope: 1.0,
            },
            1 => Self::Tones {
                grain_size_ms: 30.0,
            },
            2 => Self::Texture {
                grain_size: 65.0,
                flux: 0.0,
            },
            3 => Self::RePitch,
            4 => Self::Complex,
            _ => Self::ComplexPro {
                formants: 1.0,
                envelope: 128.0,
            },
        }
    }

    #[inline]
    pub const fn is_repitch(self) -> bool {
        matches!(self, Self::RePitch)
    }

    /// Hash quantized mode parameters for [`RenderCacheKey`].
    pub fn hash_quantized(&self, state: &mut impl Hasher) {
        self.kind_index().hash(state);
        match *self {
            Self::Beats {
                preserve,
                loop_mode,
                envelope,
            } => {
                preserve.hash(state);
                loop_mode.hash(state);
                ((envelope.clamp(0.0, 1.0) * 1000.0).round() as i32).hash(state);
            }
            Self::Tones { grain_size_ms } => {
                ((grain_size_ms.clamp(12.0, 100.0) * 10.0).round() as i32).hash(state);
            }
            Self::Texture { grain_size, flux } => {
                ((grain_size.clamp(2.0, 263.0) * 10.0).round() as i32).hash(state);
                ((flux.clamp(0.0, 1.0) * 1000.0).round() as i32).hash(state);
            }
            Self::RePitch | Self::Complex => {}
            Self::ComplexPro { formants, envelope } => {
                ((formants.clamp(0.0, 1.0) * 1000.0).round() as i32).hash(state);
                ((envelope.clamp(8.0, 256.0) * 10.0).round() as i32).hash(state);
            }
        }
    }
}

/// Per-clip warping state persisted in `.daw` project files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WarpSettings {
    /// Whether warping is active. When `false`, zero time-stretching runs.
    #[serde(default)]
    pub enabled: bool,
    /// Base tempo of the source audio when fewer than 2 markers define a span
    /// (also used to extrapolate before the first / after the last marker).
    #[serde(default = "default_seg_bpm")]
    pub seg_bpm: f64,
    #[serde(default)]
    pub mode: WarpMode,
    /// Strictly increasing in both `source_sec` and `beat`.
    #[serde(default)]
    pub markers: Vec<WarpMarker>,
}

const fn default_seg_bpm() -> f64 {
    120.0
}

impl Default for WarpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            seg_bpm: 120.0,
            mode: WarpMode::default(),
            markers: Vec::new(),
        }
    }
}

impl WarpSettings {
    /// True when warping is disabled and no custom markers/settings need serializing.
    pub fn is_default(&self) -> bool {
        !self.enabled
            && self.markers.is_empty()
            && (self.seg_bpm - 120.0).abs() < 1e-6
            && self.mode == WarpMode::default()
    }

    /// Ensure `seg_bpm` is finite/clamped and `markers` are strictly monotonic within `[0, source_dur]`.
    pub fn sanitize(&mut self, source_dur_secs: f64) {
        if !self.seg_bpm.is_finite() {
            self.seg_bpm = 120.0;
        }
        self.seg_bpm = self.seg_bpm.clamp(MIN_SEG_BPM, MAX_SEG_BPM);

        // Sort by source_sec and drop invalid/non-monotonic entries.
        self.markers.retain(|m| {
            m.source_sec.is_finite()
                && m.beat.is_finite()
                && m.source_sec >= 0.0
                && (source_dur_secs <= 0.0 || m.source_sec <= source_dur_secs + 1e-6)
        });
        self.markers
            .sort_by(|a, b| a.source_sec.total_cmp(&b.source_sec));

        let mut clean: Vec<WarpMarker> = Vec::with_capacity(self.markers.len());
        for m in self.markers.drain(..) {
            if let Some(prev) = clean.last()
                && (m.source_sec <= prev.source_sec + MIN_WARP_MARKER_GAP
                    || m.beat <= prev.beat + MIN_WARP_MARKER_GAP)
            {
                continue;
            }
            clean.push(m);
        }
        self.markers = clean;
    }

    /// Insert a new marker at `(source_sec, beat)` maintaining strict monotonicity.
    /// Returns the inserted marker's index, or `None` if it collides with an existing marker.
    pub fn insert_marker(&mut self, source_sec: f64, beat: f64, source_dur_secs: f64) -> Option<usize> {
        if !source_sec.is_finite() || !beat.is_finite() || source_dur_secs <= 0.0 {
            return None;
        }
        let s = source_sec.clamp(0.0, source_dur_secs);
        let idx = self
            .markers
            .partition_point(|m| m.source_sec < s);

        if idx > 0 {
            let prev = self.markers[idx - 1];
            if s <= prev.source_sec + MIN_WARP_MARKER_GAP || beat <= prev.beat + MIN_WARP_MARKER_GAP {
                return None;
            }
        }
        if idx < self.markers.len() {
            let next = self.markers[idx];
            if s >= next.source_sec - MIN_WARP_MARKER_GAP || beat >= next.beat - MIN_WARP_MARKER_GAP {
                return None;
            }
        }
        self.markers.insert(idx, WarpMarker::new(s, beat));
        Some(idx)
    }

    /// Move marker `idx`'s beat position while keeping `source_sec` fixed (stretches adjacent segments).
    /// Clamped between neighboring markers so monotonicity is preserved.
    pub fn move_marker_beat(&mut self, idx: usize, new_beat: f64, _source_dur_secs: f64) -> bool {
        if idx >= self.markers.len() || !new_beat.is_finite() {
            return false;
        }
        let min_b = if idx > 0 {
            self.markers[idx - 1].beat + MIN_WARP_MARKER_GAP
        } else {
            -1e6
        };
        let max_b = if idx + 1 < self.markers.len() {
            self.markers[idx + 1].beat - MIN_WARP_MARKER_GAP
        } else {
            1e6
        };
        if min_b >= max_b {
            return false;
        }
        let clamped = new_beat.clamp(min_b, max_b);
        if (self.markers[idx].beat - clamped).abs() < 1e-9 {
            return false;
        }
        self.markers[idx].beat = clamped;
        true
    }

    /// Shift marker `idx`'s `source_sec` while keeping `beat` fixed (Shift-drag in Ableton Live).
    pub fn move_marker_source(&mut self, idx: usize, new_source_sec: f64, source_dur_secs: f64) -> bool {
        if idx >= self.markers.len() || !new_source_sec.is_finite() || source_dur_secs <= 0.0 {
            return false;
        }
        let min_s = if idx > 0 {
            self.markers[idx - 1].source_sec + MIN_WARP_MARKER_GAP
        } else {
            0.0
        };
        let max_s = if idx + 1 < self.markers.len() {
            self.markers[idx + 1].source_sec - MIN_WARP_MARKER_GAP
        } else {
            source_dur_secs
        };
        if min_s >= max_s {
            return false;
        }
        let clamped = new_source_sec.clamp(min_s, max_s);
        if (self.markers[idx].source_sec - clamped).abs() < 1e-9 {
            return false;
        }
        self.markers[idx].source_sec = clamped;
        true
    }

    /// Remove marker at `idx`.
    pub fn remove_marker(&mut self, idx: usize) -> Option<WarpMarker> {
        if idx < self.markers.len() {
            Some(self.markers.remove(idx))
        } else {
            None
        }
    }

    /// Scale all marker beats and `seg_bpm` by `factor` (e.g. `0.5` for `÷2`, `2.0` for `×2`).
    pub fn scale_tempo(&mut self, factor: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let new_bpm = (self.seg_bpm * factor).clamp(MIN_SEG_BPM, MAX_SEG_BPM);
        let actual_factor = new_bpm / self.seg_bpm.max(1e-6);
        self.seg_bpm = new_bpm;
        for m in &mut self.markers {
            m.beat *= actual_factor;
        }
    }

    /// Set `seg_bpm` directly, scaling marker beats proportionally if markers exist
    /// (or updating a single segment when `selected_marker` is provided).
    pub fn set_seg_bpm(&mut self, new_bpm: f64) {
        if !new_bpm.is_finite() {
            return;
        }
        let clamped = new_bpm.clamp(MIN_SEG_BPM, MAX_SEG_BPM);
        let factor = clamped / self.seg_bpm.max(1e-6);
        self.seg_bpm = clamped;
        for m in &mut self.markers {
            m.beat *= factor;
        }
    }

    /// Compute the extrapolated `start_beat` at `source_sec = 0.0` without allocating.
    /// Safe to call on the real-time audio thread; matches `WarpMap::from_settings(self, dur).start_beat()`.
    pub fn start_beat(&self, source_dur_secs: f64) -> f64 {
        let dur = source_dur_secs.max(0.0);
        if dur <= 1e-9 {
            return 0.0;
        }
        let base_bps = self.seg_bpm.clamp(MIN_SEG_BPM, MAX_SEG_BPM) / 60.0;
        let mut first: Option<WarpMarker> = None;
        let mut second: Option<WarpMarker> = None;
        for &m in &self.markers {
            if !m.source_sec.is_finite()
                || !m.beat.is_finite()
                || m.source_sec < 0.0
                || m.source_sec > dur + 1e-6
            {
                continue;
            }
            let s = m.source_sec.clamp(0.0, dur);
            let b = m.beat;
            match first {
                None => first = Some(WarpMarker::new(s, b)),
                Some(prev) => {
                    if s <= prev.source_sec + MIN_WARP_MARKER_GAP
                        || b <= prev.beat + MIN_WARP_MARKER_GAP
                    {
                        continue;
                    }
                    second = Some(WarpMarker::new(s, b));
                    break;
                }
            }
        }
        match (first, second) {
            (None, _) => 0.0,
            (Some(m0), None) => {
                if m0.source_sec > MIN_WARP_MARKER_GAP {
                    m0.beat - m0.source_sec * base_bps
                } else {
                    m0.beat
                }
            }
            (Some(m0), Some(m1)) => {
                if m0.source_sec > MIN_WARP_MARKER_GAP {
                    let first_bps = ((m1.beat - m0.beat)
                        / (m1.source_sec - m0.source_sec).max(1e-9))
                    .clamp(MIN_SEG_BPM / 60.0, MAX_SEG_BPM / 60.0);
                    m0.beat - m0.source_sec * first_bps
                } else {
                    m0.beat
                }
            }
        }
    }
}

/// A single constant-ratio span between two adjacent warp anchor points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WarpSegment {
    pub source_start_sec: f64,
    pub source_end_sec: f64,
    pub beat_start: f64,
    pub beat_end: f64,
    /// Output frame range in the rendered `playback` buffer at `(engine_sr, project_bpm)`.
    pub output_start_frame: usize,
    pub output_end_frame: usize,
    /// Effective tempo of this segment in beats per minute.
    pub seg_bpm: f64,
    /// `output_secs / source_secs` (`> 1.0` = slower/stretched, `< 1.0` = faster/compressed).
    pub stretch_ratio: f64,
}

impl WarpSegment {
    #[inline]
    pub fn source_dur_secs(&self) -> f64 {
        (self.source_end_sec - self.source_start_sec).max(0.0)
    }

    #[inline]
    pub fn beat_dur(&self) -> f64 {
        (self.beat_end - self.beat_start).max(0.0)
    }

    #[inline]
    pub fn output_frames(&self) -> usize {
        self.output_end_frame.saturating_sub(self.output_start_frame)
    }
}

/// Bijective piecewise-linear mapping between immutable `source` seconds and clip-local beats.
#[derive(Debug, Clone)]
pub struct WarpMap {
    /// Normalized anchor points covering `[0.0, source_dur_secs]`, strictly increasing in both axes.
    anchors: Vec<WarpMarker>,
    source_dur_secs: f64,
}

impl WarpMap {
    /// Build a complete `WarpMap` covering `[0.0, source_dur_secs]` from [`WarpSettings`].
    pub fn from_settings(settings: &WarpSettings, source_dur_secs: f64) -> Self {
        let dur = source_dur_secs.max(0.0);
        let base_bpm = settings.seg_bpm.clamp(MIN_SEG_BPM, MAX_SEG_BPM);
        let base_bps = base_bpm / 60.0;

        if dur <= 1e-9 {
            return Self {
                anchors: vec![WarpMarker::new(0.0, 0.0)],
                source_dur_secs: 0.0,
            };
        }

        // Filter valid strictly increasing markers inside [0, dur].
        let mut inner: Vec<WarpMarker> = Vec::with_capacity(settings.markers.len());
        for &m in &settings.markers {
            if !m.source_sec.is_finite()
                || !m.beat.is_finite()
                || m.source_sec < 0.0
                || m.source_sec > dur + 1e-6
            {
                continue;
            }
            let s = m.source_sec.clamp(0.0, dur);
            let b = m.beat;
            if let Some(prev) = inner.last()
                && (s <= prev.source_sec + MIN_WARP_MARKER_GAP
                    || b <= prev.beat + MIN_WARP_MARKER_GAP)
            {
                continue;
            }
            inner.push(WarpMarker::new(s, b));
        }

        // Ableton Live extrapolation rules:
        // - 0 markers: single segment across [0, dur] at `seg_bpm`.
        // - 1 marker (s0, b0): single tempo `seg_bpm` anchored through (s0, b0).
        // - >= 2 markers: piecewise-linear between consecutive markers; spans before the first
        //   marker and after the last marker extrapolate using the adjacent segment's BPM.
        let mut anchors = Vec::with_capacity(inner.len() + 2);
        match inner.as_slice() {
            [] => {
                anchors.push(WarpMarker::new(0.0, 0.0));
                anchors.push(WarpMarker::new(dur, dur * base_bps));
            }
            &[m0] => {
                if m0.source_sec > MIN_WARP_MARKER_GAP {
                    anchors.push(WarpMarker::new(0.0, m0.beat - m0.source_sec * base_bps));
                }
                anchors.push(m0);
                if m0.source_sec < dur - MIN_WARP_MARKER_GAP {
                    anchors.push(WarpMarker::new(
                        dur,
                        m0.beat + (dur - m0.source_sec) * base_bps,
                    ));
                }
            }
            slice => {
                let first = slice[0];
                let second = slice[1];
                if first.source_sec > MIN_WARP_MARKER_GAP {
                    let first_bps = ((second.beat - first.beat)
                        / (second.source_sec - first.source_sec).max(1e-9))
                    .clamp(MIN_SEG_BPM / 60.0, MAX_SEG_BPM / 60.0);
                    anchors.push(WarpMarker::new(0.0, first.beat - first.source_sec * first_bps));
                }
                anchors.extend_from_slice(slice);
                let prev = slice[slice.len() - 2];
                let last = slice[slice.len() - 1];
                if last.source_sec < dur - MIN_WARP_MARKER_GAP {
                    let last_bps = ((last.beat - prev.beat)
                        / (last.source_sec - prev.source_sec).max(1e-9))
                    .clamp(MIN_SEG_BPM / 60.0, MAX_SEG_BPM / 60.0);
                    anchors.push(WarpMarker::new(
                        dur,
                        last.beat + (dur - last.source_sec) * last_bps,
                    ));
                }
            }
        }

        Self {
            anchors,
            source_dur_secs: dur,
        }
    }

    #[inline]
    pub fn anchors(&self) -> &[WarpMarker] {
        &self.anchors
    }

    #[inline]
    pub fn source_dur_secs(&self) -> f64 {
        self.source_dur_secs
    }

    #[inline]
    pub fn start_beat(&self) -> f64 {
        self.anchors.first().map_or(0.0, |m| m.beat)
    }

    #[inline]
    pub fn end_beat(&self) -> f64 {
        self.anchors.last().map_or(0.0, |m| m.beat)
    }

    #[inline]
    pub fn total_beats(&self) -> f64 {
        (self.end_beat() - self.start_beat()).max(0.0)
    }

    /// Convert a `source` timestamp (seconds) into clip-local beats in `O(log M)`.
    pub fn source_sec_to_beat(&self, sec: f64) -> f64 {
        if self.anchors.len() < 2 {
            return self.start_beat();
        }
        let idx = self
            .anchors
            .partition_point(|m| m.source_sec < sec)
            .clamp(1, self.anchors.len() - 1);
        let a = self.anchors[idx - 1];
        let b = self.anchors[idx];
        let ds = (b.source_sec - a.source_sec).max(1e-9);
        let t = (sec - a.source_sec) / ds;
        a.beat + t * (b.beat - a.beat)
    }

    /// Convert a clip-local beat position into a `source` timestamp (seconds) in `O(log M)`.
    pub fn beat_to_source_sec(&self, beat: f64) -> f64 {
        if self.anchors.len() < 2 {
            return 0.0;
        }
        let idx = self
            .anchors
            .partition_point(|m| m.beat < beat)
            .clamp(1, self.anchors.len() - 1);
        let a = self.anchors[idx - 1];
        let b = self.anchors[idx];
        let db = (b.beat - a.beat).max(1e-9);
        let t = (beat - a.beat) / db;
        (a.source_sec + t * (b.source_sec - a.source_sec)).clamp(0.0, self.source_dur_secs)
    }

    /// Build the ordered list of constant-ratio [`WarpSegment`]s for rendering at `(engine_sr, project_bpm)`.
    pub fn segments(&self, engine_sr: u32, project_bpm: f64) -> Vec<WarpSegment> {
        if self.anchors.len() < 2 || engine_sr == 0 || project_bpm <= 0.0 {
            return Vec::new();
        }
        let sr = engine_sr as f64;
        let secs_per_beat = 60.0 / project_bpm;
        let mut out = Vec::with_capacity(self.anchors.len() - 1);
        let mut cursor_frame = 0usize;
        let mut cursor_out_secs = 0.0f64;

        for pair in self.anchors.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let src_dur = (b.source_sec - a.source_sec).max(1e-9);
            let beat_dur = (b.beat - a.beat).max(1e-9);
            let seg_bpm = (beat_dur / src_dur * 60.0).clamp(MIN_SEG_BPM, MAX_SEG_BPM);
            let raw_ratio = (beat_dur * secs_per_beat) / src_dur;
            let stretch_ratio = raw_ratio.clamp(MIN_STRETCH_RATIO, MAX_STRETCH_RATIO);
            cursor_out_secs += src_dur * stretch_ratio;
            let target_end_frame = (cursor_out_secs * sr)
                .round()
                .max(cursor_frame as f64) as usize;

            out.push(WarpSegment {
                source_start_sec: a.source_sec,
                source_end_sec: b.source_sec,
                beat_start: a.beat,
                beat_end: b.beat,
                output_start_frame: cursor_frame,
                output_end_frame: target_end_frame,
                seg_bpm,
                stretch_ratio,
            });
            cursor_frame = target_end_frame;
        }
        out
    }

    /// Future-extensibility seam for Grooves: subdivides the map along `grid_beats` and
    /// applies a non-destructive beat-offset curve `offset_fn(beat) -> delta_beats`.
    pub fn segments_with_groove(
        &self,
        engine_sr: u32,
        project_bpm: f64,
        grid_beats: f64,
        offset_fn: impl Fn(f64) -> f64,
    ) -> Vec<WarpSegment> {
        if self.anchors.len() < 2 || grid_beats <= 1e-4 {
            return self.segments(engine_sr, project_bpm);
        }
        let mut grooved = WarpSettings {
            enabled: true,
            seg_bpm: project_bpm,
            mode: WarpMode::Complex,
            markers: Vec::new(),
        };
        let b0 = self.start_beat();
        let b1 = self.end_beat();
        let mut b = b0;
        while b < b1 - 1e-6 {
            let s = self.beat_to_source_sec(b);
            grooved.markers.push(WarpMarker::new(s, b + offset_fn(b)));
            b += grid_beats;
        }
        grooved
            .markers
            .push(WarpMarker::new(self.source_dur_secs, b1 + offset_fn(b1)));
        grooved.sanitize(self.source_dur_secs);
        Self::from_settings(&grooved, self.source_dur_secs).segments(engine_sr, project_bpm)
    }
}

/// Content-addressed render cache key. Changing any render-affecting input produces a new key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RenderCacheKey {
    pub source_hash: u64,
    pub engine_sr: u32,
    pub warp_enabled: bool,
    pub warp_hash: u64,
    /// Project BPM quantized to 0.01 BPM (0 when `warp_enabled == false`).
    pub project_bpm_q: i64,
    /// Pitch transposition quantized to 1 cent (`0.01` semitones).
    pub transpose_cents: i32,
    pub render_version: u32,
}

impl RenderCacheKey {
    pub fn build(
        source_hash: u64,
        engine_sr: u32,
        warp: &WarpSettings,
        project_bpm: f64,
        transpose_semitones: f32,
    ) -> Self {
        let mut hasher = DefaultHasher::new();
        if warp.enabled {
            warp.mode.hash_quantized(&mut hasher);
            ((warp.seg_bpm * 100.0).round() as i64).hash(&mut hasher);
            warp.markers.len().hash(&mut hasher);
            for m in &warp.markers {
                ((m.source_sec * 100_000.0).round() as i64).hash(&mut hasher);
                ((m.beat * 100_000.0).round() as i64).hash(&mut hasher);
            }
        }
        let effective_transpose = if warp.enabled && warp.mode.is_repitch() {
            0
        } else {
            (sanitize_transpose_semitones(transpose_semitones) * 100.0).round() as i32
        };
        Self {
            source_hash,
            engine_sr,
            warp_enabled: warp.enabled,
            warp_hash: hasher.finish(),
            project_bpm_q: if warp.enabled {
                (project_bpm * 100.0).round() as i64
            } else {
                0
            },
            transpose_cents: effective_transpose,
            render_version: RENDER_VERSION,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warp_map_zero_markers_uses_seg_bpm() {
        let settings = WarpSettings {
            enabled: true,
            seg_bpm: 120.0,
            ..Default::default()
        };
        let map = WarpMap::from_settings(&settings, 2.0);
        assert!((map.total_beats() - 4.0).abs() < 1e-6);
        assert!((map.source_sec_to_beat(1.0) - 2.0).abs() < 1e-6);
        assert!((map.beat_to_source_sec(3.0) - 1.5).abs() < 1e-6);

        // Render at 60 BPM => 2x slower => 4 seconds = 192_000 frames at 48k.
        let segs = map.segments(48_000, 60.0);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].output_frames(), 192_000);
        assert!((segs[0].stretch_ratio - 2.0).abs() < 1e-6);
    }

    #[test]
    fn warp_map_piecewise_markers_roundtrip_and_segments() {
        let mut settings = WarpSettings {
            enabled: true,
            seg_bpm: 120.0,
            ..Default::default()
        };
        assert_eq!(settings.insert_marker(0.0, 0.0, 4.0), Some(0));
        assert_eq!(settings.insert_marker(1.5, 4.0, 4.0), Some(1));
        assert_eq!(settings.insert_marker(4.0, 8.0, 4.0), Some(2));

        let map = WarpMap::from_settings(&settings, 4.0);
        assert!((map.source_sec_to_beat(0.75) - 2.0).abs() < 1e-6);
        assert!((map.beat_to_source_sec(6.0) - 2.75).abs() < 1e-6);

        let segs = map.segments(48_000, 120.0);
        assert_eq!(segs.len(), 2);
        // Seg 0: 1.5s source -> 4 beats at 120 BPM = 2.0s output (ratio 4/3).
        assert_eq!(segs[0].output_frames(), 96_000);
        assert!((segs[0].stretch_ratio - (2.0 / 1.5)).abs() < 1e-6);
        // Seg 1: 2.5s source -> 4 beats at 120 BPM = 2.0s output (ratio 0.8).
        assert_eq!(segs[1].output_frames(), 96_000);
        assert!((segs[1].stretch_ratio - 0.8).abs() < 1e-6);
    }

    #[test]
    fn marker_move_clamps_to_neighbors() {
        let mut settings = WarpSettings {
            enabled: true,
            seg_bpm: 120.0,
            markers: vec![
                WarpMarker::new(0.0, 0.0),
                WarpMarker::new(1.0, 2.0),
                WarpMarker::new(2.0, 4.0),
            ],
            ..Default::default()
        };
        assert!(settings.move_marker_beat(1, 10.0, 2.0));
        assert!(settings.markers[1].beat < 4.0);
        assert!(settings.markers[1].beat > 3.99);
    }

    #[test]
    fn extrapolation_matches_ableton_spec_for_one_and_multi_markers() {
        // 1 marker (1.0, 1.0) on a 2.0s clip at seg_bpm = 120: single tempo 120 BPM anchored at (1.0, 1.0).
        let s1 = WarpSettings {
            enabled: true,
            seg_bpm: 120.0,
            markers: vec![WarpMarker::new(1.0, 1.0)],
            ..Default::default()
        };
        let map1 = WarpMap::from_settings(&s1, 2.0);
        assert!((map1.start_beat() - (-1.0)).abs() < 1e-6);
        assert!((s1.start_beat(2.0) - map1.start_beat()).abs() < 1e-9);
        assert!((map1.end_beat() - 3.0).abs() < 1e-6);
        assert!((map1.total_beats() - 4.0).abs() < 1e-6);
        for seg in map1.segments(48_000, 120.0) {
            assert!((seg.seg_bpm - 120.0).abs() < 1e-6);
            assert!((seg.stretch_ratio - 1.0).abs() < 1e-6);
        }

        // 1 marker right at end (2.0, 0.0) on 2.0s clip at 120 BPM: extrapolates start to (0.0, -4.0).
        let s_end = WarpSettings {
            enabled: true,
            seg_bpm: 120.0,
            markers: vec![WarpMarker::new(2.0, 0.0)],
            ..Default::default()
        };
        let map_end = WarpMap::from_settings(&s_end, 2.0);
        assert_eq!(map_end.anchors().len(), 2);
        assert!((map_end.start_beat() - (-4.0)).abs() < 1e-6);
        assert!((s_end.start_beat(2.0) - map_end.start_beat()).abs() < 1e-9);
        assert!((map_end.total_beats() - 4.0).abs() < 1e-6);

        // >= 2 markers (0.5, 2.0), (1.5, 3.0) => inner segment is 60 BPM (1 bps);
        // leading and trailing spans extrapolate at adjacent 60 BPM.
        let s2 = WarpSettings {
            enabled: true,
            seg_bpm: 120.0,
            markers: vec![WarpMarker::new(0.5, 2.0), WarpMarker::new(1.5, 3.0)],
            ..Default::default()
        };
        let map2 = WarpMap::from_settings(&s2, 2.0);
        assert!((map2.start_beat() - 1.5).abs() < 1e-6);
        assert!((s2.start_beat(2.0) - map2.start_beat()).abs() < 1e-9);
        assert!((map2.end_beat() - 3.5).abs() < 1e-6);
        for seg in map2.segments(48_000, 120.0) {
            assert!((seg.seg_bpm - 60.0).abs() < 1e-6);
        }
    }

    #[test]
    fn segments_enforce_stretch_ratio_clamp_on_output_frames() {
        let s_hi = WarpSettings {
            enabled: true,
            seg_bpm: 720.0,
            ..Default::default()
        };
        let segs_hi = WarpMap::from_settings(&s_hi, 0.5).segments(48_000, 60.0);
        assert_eq!(segs_hi.len(), 1);
        assert!((segs_hi[0].stretch_ratio - MAX_STRETCH_RATIO).abs() < 1e-6);
        // 0.5s * 8.0 * 48_000 = 192_000 frames (clamped from 12x = 288_000)
        assert_eq!(segs_hi[0].output_frames(), 192_000);

        let s_lo = WarpSettings {
            enabled: true,
            seg_bpm: 20.0,
            ..Default::default()
        };
        let segs_lo = WarpMap::from_settings(&s_lo, 0.5).segments(48_000, 320.0);
        assert_eq!(segs_lo.len(), 1);
        assert!((segs_lo[0].stretch_ratio - MIN_STRETCH_RATIO).abs() < 1e-6);
        // 0.5s * 0.125 * 48_000 = 3_000 frames (clamped from 0.0625x = 1_500)
        assert_eq!(segs_lo[0].output_frames(), 3_000);
    }

    #[test]
    fn gain_db_roundtrip() {
        assert!((clip_gain_to_db(1.0) - 0.0).abs() < 1e-5);
        assert!((db_to_clip_gain(0.0) - 1.0).abs() < 1e-5);
        assert!((db_to_clip_gain(6.0) - 1.995_262).abs() < 1e-3);
        assert_eq!(db_to_clip_gain(-60.0), 0.0);
        assert!(clip_gain_to_db(0.0).is_infinite());
    }

    #[test]
    fn cache_key_ignores_project_bpm_when_unwarped() {
        let w = WarpSettings::default();
        let k1 = RenderCacheKey::build(42, 48_000, &w, 120.0, 0.0);
        let k2 = RenderCacheKey::build(42, 48_000, &w, 140.0, 0.0);
        assert_eq!(k1, k2);
    }
}
