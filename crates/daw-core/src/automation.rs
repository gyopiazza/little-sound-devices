//! Arrangement automation lanes (timed, normalized value curves).
//!
//! Every [`AutomationLane`] stores its [`AutomationPoint`]s in a **normalized**
//! `0.0..=1.0` value space, so the same evaluation code drives mixer controls
//! (volume, pan, track mute, sends) and hosted device parameters. Mapping
//! normalized values back to plain mixer values lives in [`MixerParam::denormalize`];
//! device parameters are passed to the plugin as normalized values and converted by
//! the hosting backend.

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
    /// Track mute (`1.0` = muted, `0.0` = audible), i.e. the automated mute button.
    Mute,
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
            Self::Mute => AutomationValueKind::Toggle,
        }
    }

    /// Current (non-automated) value of this parameter on `track`, normalized to `0.0..=1.0`.
    pub fn current_normalized(self, track: &Track) -> f32 {
        self.normalize(match self {
            Self::Volume => track.volume,
            Self::Pan => track.pan,
            Self::Mute => f32::from(track.muted),
            Self::Send(return_id) => track
                .sends
                .iter()
                .find(|s| s.return_id == return_id)
                .map_or(0.0, |s| s.amount),
        })
    }

    /// Map this parameter's plain value to a normalized lane value (see [`Self::denormalize`]).
    #[inline]
    pub fn normalize(self, plain: f32) -> f32 {
        match self {
            Self::Volume => plain / MAX_TRACK_VOLUME,
            Self::Pan => (plain + 1.0) * 0.5,
            Self::Mute | Self::Send(_) => plain,
        }
        .clamp(0.0, 1.0)
    }

    /// Map a normalized `0.0..=1.0` lane value to this parameter's plain value
    /// (linear gain, `-1.0..=1.0` pan, `0.0`/`1.0` mute (`1.0` = muted), or linear send amount).
    #[inline]
    pub fn denormalize(self, normalized: f32) -> f32 {
        let v = normalized.clamp(0.0, 1.0);
        match self {
            Self::Volume => v * MAX_TRACK_VOLUME,
            Self::Pan => v * 2.0 - 1.0,
            Self::Mute => {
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

/// A single automation point.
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

/// One automation lane on a track in the Arrangement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationLane {
    pub target: AutomationTarget,
    /// Display name of the automated parameter captured at creation (plugin parameters
    /// keep their name even when the plugin fails to load).
    pub param_name: String,
    pub kind: AutomationValueKind,
    /// Normalized value shown (and left untouched) while the lane has no points.
    pub default_value: f32,
    /// Points sorted by `beat` (equal beats allowed for vertical jumps).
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

    /// Insert a breakpoint at `beat` without changing the envelope's shape (curved segments
    /// are split exactly). No-op on empty lanes or when a point already sits at `beat`.
    pub fn split_at(&mut self, beat: f64) {
        let beat = beat.max(0.0);
        if self.points.is_empty() || self.points.iter().any(|p| (p.beat - beat).abs() < BEAT_EPS)
        {
            return;
        }
        let i = self.points.partition_point(|p| p.beat < beat);
        let value = self.value_at(beat).unwrap_or(self.default_value);
        let mut curve = 0.0;
        if i > 0 && i < self.points.len() && !self.kind.is_discrete() {
            // A slice of an exponential curve is the same curve with a scaled exponent.
            let (p0, p1) = (self.points[i - 1], self.points[i]);
            let t = ((beat - p0.beat) / (p1.beat - p0.beat).max(BEAT_EPS)) as f32;
            self.points[i - 1].curve = p0.curve * t;
            curve = p0.curve * (1.0 - t);
        }
        self.points.insert(
            i,
            AutomationPoint {
                beat,
                value,
                curve,
            },
        );
    }

    /// Copy of the envelope over `[start, end)` with beats relative to `start`, including
    /// breakpoints at both edges. Empty when the lane has no breakpoints.
    pub fn extract_range(&self, start: f64, end: f64) -> Vec<AutomationPoint> {
        let (s, e) = (start.min(end).max(0.0), start.max(end).max(0.0));
        if self.points.is_empty() || e - s < BEAT_EPS {
            return Vec::new();
        }
        let mut lane = self.clone();
        lane.split_at(s);
        lane.split_at(e);
        let pts = &lane.points;
        // Right-hand value at `s` (last point there), left-hand value at `e` (first point there).
        let from = pts.partition_point(|p| p.beat < s - BEAT_EPS);
        let from = from
            + pts[from..]
                .iter()
                .take_while(|p| p.beat < s + BEAT_EPS)
                .count()
                .saturating_sub(1);
        let to = pts.partition_point(|p| p.beat < e - BEAT_EPS);
        let mut out: Vec<AutomationPoint> = pts[from..=to.min(pts.len() - 1)]
            .iter()
            .map(|p| AutomationPoint {
                beat: (p.beat - s).max(0.0),
                ..*p
            })
            .collect();
        if let Some(last) = out.last_mut() {
            last.curve = 0.0;
        }
        out
    }

    /// Remove the envelope inside `[start, end]`, leaving values outside the range untouched
    /// (the gap becomes a straight line between the edge values).
    pub fn clear_range(&mut self, start: f64, end: f64) -> bool {
        self.replace_range(start, end - start, &[])
    }

    /// Replace the envelope over `[at, at + len]` with `segment` (beats relative to `at`).
    ///
    /// Breakpoints outside the range are kept. When the segment brings its own edge point,
    /// no extra breakpoint is added at that edge (unless the lane already had a real point
    /// there), so pasting never stacks two points on the same beat: the outside line runs
    /// straight into the pasted section. Returns `true` if the lane changed.
    pub fn replace_range(&mut self, at: f64, len: f64, segment: &[AutomationPoint]) -> bool {
        let s = at.max(0.0);
        let e = s + len.max(0.0);
        if segment.is_empty() && (self.points.is_empty() || e - s < BEAT_EPS) {
            return false;
        }
        let before = self.points.clone();
        let real_point_at = |b: f64| before.iter().any(|p| (p.beat - b).abs() < BEAT_EPS);
        let keep_s = segment.first().is_none_or(|p| p.beat >= BEAT_EPS) || real_point_at(s);
        let keep_e = segment
            .last()
            .is_none_or(|p| (p.beat - (e - s)).abs() >= BEAT_EPS)
            || real_point_at(e);
        self.split_at(s);
        self.split_at(e);
        let pts = std::mem::take(&mut self.points);
        let mut out = Vec::with_capacity(pts.len() + segment.len() + 2);
        // Left side, including the left-hand value at `s`.
        let mut at_s = None;
        for p in pts.iter().copied() {
            if p.beat < s - BEAT_EPS {
                out.push(p);
            } else if p.beat < s + BEAT_EPS && at_s.is_none() {
                at_s = Some(p);
            }
        }
        match at_s {
            Some(mut p) if keep_s => {
                p.curve = 0.0;
                out.push(p);
            }
            _ => {
                // The split was dropped: the previous point keeps its original curve.
                if let (Some(last), Some(orig)) = (
                    out.last_mut(),
                    before.iter().rev().find(|p| p.beat < s - BEAT_EPS),
                ) {
                    last.curve = orig.curve;
                }
            }
        }
        for p in segment {
            let beat = s + p.beat.clamp(0.0, e - s);
            out.push(AutomationPoint {
                beat,
                value: self.kind.quantize(p.value),
                curve: if self.kind.is_discrete() {
                    0.0
                } else {
                    p.curve.clamp(-1.0, 1.0)
                },
            });
        }
        // Right side, starting with the right-hand value at `e`.
        let at_e = pts
            .iter()
            .rposition(|p| (p.beat - e).abs() < BEAT_EPS && e - s >= BEAT_EPS);
        if let Some(i) = at_e.filter(|_| keep_e) {
            out.push(pts[i]);
        }
        out.extend(pts.iter().copied().filter(|p| p.beat >= e + BEAT_EPS));
        self.points = out;
        self.tidy();
        self.points != before
    }

    /// [`Self::replace_range`] for newly drawn rather than pasted points: an existing breakpoint
    /// on an edge gives way to a new one there, instead of staying as a vertical jump.
    pub fn overwrite_range(&mut self, at: f64, len: f64, segment: &[AutomationPoint]) -> bool {
        let before = self.points.clone();
        let (s, e) = (at.max(0.0), at.max(0.0) + len.max(0.0));
        let drawn = |beat: f64| segment.iter().any(|p| (s + p.beat - beat).abs() < BEAT_EPS);
        // Pin the envelope at an edge without a new point before removing the one opposite.
        for edge in [s, e] {
            if !drawn(edge) {
                self.split_at(edge);
            }
        }
        self.points.retain(|p| !drawn(p.beat));
        self.replace_range(at, len, segment);
        self.points != before
    }

    /// Drop redundant breakpoints: exact duplicates and middle points of 3+ points sharing
    /// a beat (only the left and right values of a vertical jump matter).
    fn tidy(&mut self) {
        let mut out: Vec<AutomationPoint> = Vec::with_capacity(self.points.len());
        for p in self.points.drain(..) {
            if let Some(last) = out.last_mut() {
                if (last.beat - p.beat).abs() < BEAT_EPS {
                    if (last.value - p.value).abs() < 1e-6 {
                        *last = AutomationPoint { beat: last.beat, ..p };
                        continue;
                    }
                    let n = out.len();
                    if n >= 2 && (out[n - 2].beat - p.beat).abs() < BEAT_EPS {
                        out[n - 1] = AutomationPoint { beat: out[n - 2].beat, ..p };
                        continue;
                    }
                }
            }
            out.push(p);
        }
        self.points = out;
    }
}

/// Beat tolerance used by range editing.
const BEAT_EPS: f64 = 1e-6;

/// Move the envelope sections under clips that moved: every `(src_start, len, dst_start)`
/// range is lifted out of each lane and dropped at its destination (Live's default
/// behaviour with "Lock Envelopes" off). Lanes are expected to be the pre-move envelopes.
pub fn move_automation_ranges(lanes: &mut [AutomationLane], moves: &[(f64, f64, f64)]) {
    for lane in lanes.iter_mut().filter(|l| l.is_active()) {
        let sections: Vec<Vec<AutomationPoint>> = moves
            .iter()
            .map(|&(src, len, _)| lane.extract_range(src, src + len))
            .collect();
        for &(src, len, _) in moves {
            lane.clear_range(src, src + len);
        }
        for (&(_, len, dst), section) in moves.iter().zip(&sections) {
            lane.replace_range(dst, len, section);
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
    fn split_keeps_curved_shape() {
        let mut l = lane(AutomationValueKind::Continuous);
        l.insert_point(0.0, 0.0);
        l.insert_point(8.0, 1.0);
        l.set_curve(0, 0.8);
        let probe: Vec<f32> = (0..=16).map(|i| l.value_at(i as f64 * 0.5).unwrap()).collect();
        l.split_at(3.0);
        assert_eq!(l.points.len(), 3);
        for (i, v) in probe.iter().enumerate() {
            assert!((l.value_at(i as f64 * 0.5).unwrap() - v).abs() < 1e-4);
        }
    }

    #[test]
    fn extract_clear_and_replace_ranges() {
        let mut l = lane(AutomationValueKind::Continuous);
        l.insert_point(0.0, 0.0);
        l.insert_point(8.0, 1.0);
        let seg = l.extract_range(2.0, 6.0);
        assert_eq!(seg.len(), 2);
        assert!((seg[0].value - 0.25).abs() < 1e-6 && seg[0].beat == 0.0);
        assert!((seg[1].value - 0.75).abs() < 1e-6 && (seg[1].beat - 4.0).abs() < 1e-9);

        // Paste the rising section into the flat tail: no stacked edge points, the
        // outside line runs straight into the pasted section.
        let mut m = l.clone();
        assert!(m.replace_range(10.0, 4.0, &seg));
        assert!(m.points.windows(2).all(|w| (w[1].beat - w[0].beat).abs() > 1e-6));
        assert_eq!(m.points.len(), 4);
        assert!((m.value_at(9.0).unwrap() - 0.625).abs() < 1e-6);
        assert!((m.value_at(12.0).unwrap() - 0.5).abs() < 1e-6);
        assert!((m.value_at(14.0).unwrap() - 0.75).abs() < 1e-6);

        // A real breakpoint at the paste edge is kept (deliberate vertical jump).
        let mut r = l.clone();
        r.insert_point(10.0, 1.0);
        r.insert_point(16.0, 1.0);
        assert!(r.replace_range(10.0, 4.0, &seg));
        assert_eq!(r.value_at(9.0), Some(1.0));
        assert!((r.value_at(10.0).unwrap() - 0.25).abs() < 1e-6);
        assert!((r.value_at(15.0).unwrap() - 0.875).abs() < 1e-6);

        // Clearing keeps both edges and draws a straight line between them.
        let mut c = l.clone();
        c.insert_point(4.0, 0.0);
        assert!(c.clear_range(2.0, 6.0));
        assert_eq!(c.value_at(2.0), Some(0.0));
        assert!((c.value_at(4.0).unwrap() - 0.25).abs() < 1e-6);
        assert!((c.value_at(6.0).unwrap() - 0.5).abs() < 1e-6);
        assert!(!c.points.iter().any(|p| p.beat > 2.0 && p.beat < 6.0));
    }

    #[test]
    fn drawn_points_replace_the_ones_on_the_edges() {
        let point = |beat, value| AutomationPoint { beat, value, curve: 0.0 };
        let mut l = lane(AutomationValueKind::Continuous);
        l.insert_point(0.0, 0.1);
        l.insert_point(8.0, 1.0);
        assert!(l.overwrite_range(0.0, 8.0, &[point(0.0, 0.2), point(8.0, 0.5)]));
        assert_eq!(l.points, [point(0.0, 0.2), point(8.0, 0.5)]);

        // An edge without a new point keeps the envelope beyond it.
        assert!(l.overwrite_range(0.0, 4.0, &[point(0.0, 0.0)]));
        assert!((l.value_at(4.0).unwrap() - 0.35).abs() < 1e-6);
        assert!((l.value_at(6.0).unwrap() - 0.425).abs() < 1e-6);
    }

    #[test]
    fn moving_a_range_carries_its_envelope() {
        let mut lanes = vec![lane(AutomationValueKind::Continuous)];
        lanes[0].insert_point(0.0, 0.5);
        lanes[0].insert_point(1.0, 1.0);
        lanes[0].insert_point(3.0, 0.0);
        lanes[0].insert_point(4.0, 0.5);
        move_automation_ranges(&mut lanes, &[(0.0, 4.0, 8.0)]);
        let l = &lanes[0];
        assert!((l.value_at(9.0).unwrap() - 1.0).abs() < 1e-6);
        assert!((l.value_at(11.0).unwrap() - 0.0).abs() < 1e-6);
        assert!((l.value_at(2.0).unwrap() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn mixer_params_round_trip_normalized_values() {
        assert_eq!(MixerParam::Pan.denormalize(0.5), 0.0);
        assert_eq!(MixerParam::Pan.value_kind(), AutomationValueKind::Bipolar);
        assert_eq!(MixerParam::Mute.denormalize(0.49), 0.0);
        assert!((MixerParam::Volume.denormalize(1.0 / MAX_TRACK_VOLUME) - 1.0).abs() < 1e-6);
    }
}
