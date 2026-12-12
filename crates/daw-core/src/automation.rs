//! Arrangement automation envelopes (Ableton Live-style breakpoint lanes).
//!
//! Every [`AutomationLane`] stores its breakpoints in a **normalized** `0.0..=1.0`
//! value space, so the same evaluation code drives mixer controls (volume, pan,
//! track activator, sends) and hosted plugin parameters. Mapping normalized values
//! back to plain mixer values lives in [`MixerParam::denormalize`]; plugin
//! parameters are passed to the plugin as normalized values and converted by the
//! hosting backend.

use serde::{Deserialize, Serialize};

use crate::model::{DeviceId, Track, TrackId};

/// Maximum linear gain reachable by a track's volume fader (and its automation).
pub const MAX_TRACK_VOLUME: f32 = 1.5;

/// Strength of the exponential curve applied by [`curve_shape`] at `curve = ±1.0`.
const CURVE_STRENGTH: f32 = 6.0;

/// Built-in mixer parameter of a track that can be automated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MixerParam {
    Volume,
    Pan,
    /// Track Activator (on = audible, off = muted).
    Active,
    /// Post-fader send level to the Return track with this id.
    Send(TrackId),
}

impl MixerParam {
    /// How values of this parameter behave on an automation lane.
    #[inline]
    pub const fn value_kind(self) -> AutomationValueKind {
        match self {
            Self::Volume | Self::Send(_) => AutomationValueKind::Continuous,
            Self::Pan => AutomationValueKind::Bipolar,
            Self::Active => AutomationValueKind::Toggle,
        }
    }

    /// Current (non-automated) value of this parameter on `track`, normalized to `0.0..=1.0`.
    pub fn current_normalized(self, track: &Track) -> f32 {
        match self {
            Self::Volume => (track.volume / MAX_TRACK_VOLUME).clamp(0.0, 1.0),
            Self::Pan => ((track.pan + 1.0) * 0.5).clamp(0.0, 1.0),
            Self::Active => {
                if track.muted {
                    0.0
                } else {
                    1.0
                }
            }
            Self::Send(return_id) => track
                .sends
                .iter()
                .find(|s| s.return_id == return_id)
                .map(|s| s.amount.clamp(0.0, 1.0))
                .unwrap_or(0.0),
        }
    }

    /// Map a normalized `0.0..=1.0` lane value to this parameter's plain value
    /// (linear gain, `-1.0..=1.0` pan, `0.0`/`1.0` activator, or linear send amount).
    #[inline]
    pub fn denormalize(self, normalized: f32) -> f32 {
        let v = normalized.clamp(0.0, 1.0);
        match self {
            Self::Volume => v * MAX_TRACK_VOLUME,
            Self::Pan => v * 2.0 - 1.0,
            Self::Active => {
                if v >= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Send(_) => v,
        }
    }
}

/// What an automation lane controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationTarget {
    /// One of the track's built-in mixer controls.
    Mixer(MixerParam),
    /// A parameter of a hosted plugin in the track's device chain.
    Device { device_id: DeviceId, param_id: u32 },
}

impl AutomationTarget {
    #[inline]
    pub fn device_id(self) -> Option<DeviceId> {
        match self {
            Self::Device { device_id, .. } => Some(device_id),
            Self::Mixer(_) => None,
        }
    }
}

/// Value behavior of an automated parameter (drives editing snapping and line drawing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationValueKind {
    /// Continuous unipolar value (line ramps between breakpoints).
    Continuous,
    /// Continuous value centered at `0.5` (e.g. pan); drawn with a center reference line.
    Bipolar,
    /// Two-state on/off value: breakpoints snap to the top or bottom, steps between them.
    Toggle,
    /// Discrete list with `steps + 1` values: breakpoints snap to steps, holds between them.
    Stepped { steps: u32 },
}

impl AutomationValueKind {
    /// Build the value kind from a plugin parameter step count
    /// (`0` = continuous, `1` = two-state toggle, `n` = `n + 1` discrete values).
    #[inline]
    pub const fn from_step_count(step_count: u32, bipolar: bool) -> Self {
        match step_count {
            0 => {
                if bipolar {
                    Self::Bipolar
                } else {
                    Self::Continuous
                }
            }
            1 => Self::Toggle,
            n => Self::Stepped { steps: n },
        }
    }

    /// `true` when values hold between breakpoints instead of ramping.
    #[inline]
    pub const fn is_discrete(self) -> bool {
        matches!(self, Self::Toggle | Self::Stepped { .. })
    }

    /// Snap a normalized value to this kind's representable values.
    #[inline]
    pub fn quantize(self, value: f32) -> f32 {
        let v = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match self {
            Self::Continuous | Self::Bipolar => v,
            Self::Toggle => {
                if v >= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Stepped { steps } => {
                let n = steps.max(1) as f32;
                (v * n).round() / n
            }
        }
    }
}

/// A single automation breakpoint.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    /// Absolute arrangement position in beats.
    pub beat: f64,
    /// Normalized value `0.0..=1.0`.
    pub value: f32,
    /// Shape of the segment from this point to the next one (`-1.0..=1.0`, `0.0` = linear).
    #[serde(default)]
    pub curve: f32,
}

/// Exponential segment shaping: maps linear progress `t` (`0..=1`) to shaped progress.
/// `curve = 0.0` is linear; positive values ease in (slow start), negative values ease out.
#[inline]
pub fn curve_shape(t: f32, curve: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let a = curve.clamp(-1.0, 1.0) * CURVE_STRENGTH;
    if a.abs() < 1e-3 {
        t
    } else {
        ((a * t).exp() - 1.0) / (a.exp() - 1.0)
    }
}

/// One automation envelope on a track (shown as its own lane in the Arrangement).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationLane {
    pub target: AutomationTarget,
    /// Display name of the automated parameter captured at creation (plugin parameters
    /// keep their name even when the plugin fails to load).
    pub param_name: String,
    pub kind: AutomationValueKind,
    /// Normalized value shown (and left untouched) while the lane has no breakpoints.
    pub default_value: f32,
    /// Breakpoints sorted by `beat` (equal beats allowed for vertical jumps).
    #[serde(default)]
    pub points: Vec<AutomationPoint>,
}

impl AutomationLane {
    pub fn new(
        target: AutomationTarget,
        param_name: impl Into<String>,
        kind: AutomationValueKind,
        default_value: f32,
    ) -> Self {
        Self {
            target,
            param_name: param_name.into(),
            kind,
            default_value: kind.quantize(default_value),
            points: Vec::new(),
        }
    }

    /// `true` when the envelope actively drives its parameter.
    #[inline]
    pub fn is_active(&self) -> bool {
        !self.points.is_empty()
    }

    /// Evaluate the envelope at `beat`. Returns `None` while the lane has no breakpoints.
    ///
    /// Allocation-free and `O(log n)`; safe to call on the real-time audio thread.
    pub fn value_at(&self, beat: f64) -> Option<f32> {
        let pts = &self.points;
        let first = pts.first()?;
        if beat <= first.beat {
            return Some(first.value);
        }
        let last = pts[pts.len() - 1];
        if beat >= last.beat {
            return Some(last.value);
        }
        let i = pts.partition_point(|p| p.beat <= beat);
        let (p0, p1) = (pts[i - 1], pts[i]);
        Some(self.segment_value(p0, p1, beat))
    }

    /// Value of the segment `p0 -> p1` at `beat` (`p0.beat <= beat <= p1.beat`).
    #[inline]
    pub fn segment_value(&self, p0: AutomationPoint, p1: AutomationPoint, beat: f64) -> f32 {
        if self.kind.is_discrete() {
            return p0.value;
        }
        let span = p1.beat - p0.beat;
        if span <= 1e-9 {
            return p1.value;
        }
        let t = ((beat - p0.beat) / span) as f32;
        p0.value + (p1.value - p0.value) * curve_shape(t, p0.curve)
    }

    /// Value shown for the lane at `beat`: the envelope value, or `fallback` without breakpoints.
    #[inline]
    pub fn display_value_at(&self, beat: f64, fallback: f32) -> f32 {
        self.value_at(beat).unwrap_or(fallback)
    }

    /// Insert a breakpoint keeping points sorted (after any existing point at the same beat).
    /// Returns the new point's index.
    pub fn insert_point(&mut self, beat: f64, value: f32) -> usize {
        let beat = beat.max(0.0);
        let idx = self.points.partition_point(|p| p.beat <= beat);
        self.points.insert(
            idx,
            AutomationPoint {
                beat,
                value: self.kind.quantize(value),
                curve: 0.0,
            },
        );
        idx
    }

    /// Move breakpoint `idx`, clamping its beat between its neighbors so ordering is preserved.
    /// Returns `true` if anything changed.
    pub fn move_point(&mut self, idx: usize, beat: f64, value: f32) -> bool {
        let len = self.points.len();
        if idx >= len {
            return false;
        }
        let lo = if idx > 0 {
            self.points[idx - 1].beat
        } else {
            0.0
        };
        let hi = if idx + 1 < len {
            self.points[idx + 1].beat
        } else {
            f64::MAX
        };
        let new_beat = beat.clamp(lo, hi.max(lo));
        let new_value = self.kind.quantize(value);
        let p = &mut self.points[idx];
        let changed = (p.beat - new_beat).abs() > 1e-9 || (p.value - new_value).abs() > 1e-6;
        p.beat = new_beat;
        p.value = new_value;
        changed
    }

    /// Remove breakpoint `idx`. Returns `true` if a point was removed.
    pub fn remove_point(&mut self, idx: usize) -> bool {
        if idx < self.points.len() {
            self.points.remove(idx);
            true
        } else {
            false
        }
    }

    /// Set the curve of the segment starting at point `idx` (ignored for discrete lanes).
    pub fn set_curve(&mut self, idx: usize, curve: f32) -> bool {
        if self.kind.is_discrete() || idx + 1 >= self.points.len() {
            return false;
        }
        let c = curve.clamp(-1.0, 1.0);
        let c = if c.abs() < 0.02 { 0.0 } else { c };
        let p = &mut self.points[idx];
        let changed = (p.curve - c).abs() > 1e-6;
        p.curve = c;
        changed
    }

    /// Index of the segment (`points[i] -> points[i + 1]`) containing `beat`.
    pub fn segment_at(&self, beat: f64) -> Option<usize> {
        if self.points.len() < 2 {
            return None;
        }
        let i = self.points.partition_point(|p| p.beat <= beat);
        if i == 0 || i >= self.points.len() {
            None
        } else {
            Some(i - 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(kind: AutomationValueKind) -> AutomationLane {
        AutomationLane::new(AutomationTarget::Mixer(MixerParam::Volume), "Volume", kind, 0.5)
    }

    #[test]
    fn empty_lane_has_no_value_and_flat_ends_hold() {
        let mut l = lane(AutomationValueKind::Continuous);
        assert_eq!(l.value_at(3.0), None);
        assert_eq!(l.display_value_at(3.0, 0.25), 0.25);
        l.insert_point(4.0, 0.2);
        l.insert_point(8.0, 0.6);
        assert_eq!(l.value_at(0.0), Some(0.2));
        assert_eq!(l.value_at(100.0), Some(0.6));
        assert!((l.value_at(6.0).unwrap() - 0.4).abs() < 1e-6);
    }

    #[test]
    fn points_stay_sorted_and_moves_clamp_to_neighbors() {
        let mut l = lane(AutomationValueKind::Continuous);
        l.insert_point(8.0, 1.0);
        l.insert_point(0.0, 0.0);
        let mid = l.insert_point(4.0, 0.5);
        assert_eq!(mid, 1);
        assert!(l.move_point(1, 20.0, 0.7));
        assert_eq!(l.points[1].beat, 8.0);
        l.move_point(1, -3.0, 0.7);
        assert_eq!(l.points[1].beat, 0.0);
        assert!(l.remove_point(0));
        assert_eq!(l.points.len(), 2);
    }

    #[test]
    fn toggle_and_stepped_lanes_quantize_and_hold() {
        let mut t = lane(AutomationValueKind::Toggle);
        t.insert_point(0.0, 0.8);
        t.insert_point(4.0, 0.1);
        assert_eq!(t.points[0].value, 1.0);
        assert_eq!(t.points[1].value, 0.0);
        assert_eq!(t.value_at(3.99), Some(1.0));
        assert_eq!(t.value_at(4.0), Some(0.0));
        assert!(!t.set_curve(0, 0.5));

        let mut s = lane(AutomationValueKind::Stepped { steps: 2 });
        s.insert_point(0.0, 0.3);
        assert_eq!(s.points[0].value, 0.5);
    }

    #[test]
    fn curves_bend_segments_symmetrically() {
        assert!((curve_shape(0.5, 0.0) - 0.5).abs() < 1e-6);
        let up = curve_shape(0.5, 1.0);
        let down = curve_shape(0.5, -1.0);
        assert!(up < 0.5 && down > 0.5);
        assert!((up + down - 1.0).abs() < 1e-5);
        assert_eq!(curve_shape(0.0, 0.7), 0.0);
        assert!((curve_shape(1.0, -0.7) - 1.0).abs() < 1e-6);

        let mut l = lane(AutomationValueKind::Continuous);
        l.insert_point(0.0, 0.0);
        l.insert_point(4.0, 1.0);
        assert!(l.set_curve(0, 0.8));
        assert!(l.value_at(2.0).unwrap() < 0.5);
        assert_eq!(l.segment_at(2.0), Some(0));
        assert_eq!(l.segment_at(5.0), None);
    }

    #[test]
    fn mixer_params_round_trip_normalized_values() {
        assert_eq!(MixerParam::Pan.denormalize(0.5), 0.0);
        assert_eq!(MixerParam::Pan.value_kind(), AutomationValueKind::Bipolar);
        assert_eq!(MixerParam::Active.denormalize(0.49), 0.0);
        assert!((MixerParam::Volume.denormalize(1.0 / MAX_TRACK_VOLUME) - 1.0).abs() < 1e-6);
    }
}
