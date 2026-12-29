//! Note Expression: pitch bend, slide and pressure of single notes, and how MPE (MIDI Polyphonic
//! Expression) carries them.
//!
//! Automation has envelopes too, but of arrangement time and normalized values, with a target and
//! curves. These lie around the start of a note, points before it included, in units of their own.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::audio::MidiEventKind;

/// Of the lower zone, 0-based like all channels in events: speaks for all notes.
pub const MPE_MASTER_CHANNEL: u8 = 0;
/// Each carries one note, as long as there are enough of them.
pub const MPE_MEMBER_CHANNELS: Range<u8> = 1..16;
/// Semitones that a full pitch bend of a member channel stands for.
pub const MPE_BEND_RANGE: f32 = 48.0;
pub const SLIDE_CC: u8 = 74;

const BEND_CENTER: u16 = 1 << 13;
const SLIDE_CENTER: u16 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExpressionKind {
    /// In semitones, `-48..=48`.
    PitchBend,
    /// `0..=1`, 0.5 in the middle.
    Slide,
    /// `0..=1`.
    Pressure,
}

impl ExpressionKind {
    pub const ALL: [Self; 3] = [Self::PitchBend, Self::Slide, Self::Pressure];

    pub fn label(self) -> &'static str {
        match self {
            Self::PitchBend => "Pitch Bend",
            Self::Slide => "Slide",
            Self::Pressure => "Pressure",
        }
    }

    /// The value of a note without this expression.
    pub const fn neutral(self) -> f32 {
        match self {
            Self::PitchBend | Self::Pressure => 0.0,
            Self::Slide => 0.5,
        }
    }

    pub const fn range(self) -> (f32, f32) {
        match self {
            Self::PitchBend => (-MPE_BEND_RANGE, MPE_BEND_RANGE),
            Self::Slide | Self::Pressure => (0.0, 1.0),
        }
    }

    pub fn clamp(self, value: f32) -> f32 {
        let (low, high) = self.range();
        if value.is_finite() { value.clamp(low, high) } else { self.neutral() }
    }

    /// How far a value may be off without being heard. More than the steps of 7 bits.
    pub const fn tolerance(self) -> f32 {
        match self {
            Self::PitchBend => 0.02,
            Self::Slide | Self::Pressure => 0.01,
        }
    }

    /// `value` as MIDI has it: 14 bits for pitch bend, 7 for the others.
    pub fn to_midi(self, value: f32) -> u16 {
        let value = self.clamp(value);
        let raw = match self {
            Self::PitchBend => {
                (f32::from(BEND_CENTER) * (1.0 + value / MPE_BEND_RANGE)).min(16383.0)
            }
            // The middle is 64, with fewer steps above than below.
            Self::Slide if value <= 0.5 => value * 128.0,
            Self::Slide => 64.0 + (value - 0.5) * 126.0,
            Self::Pressure => value * 127.0,
        };
        raw.round() as u16
    }

    /// The opposite of [`to_midi`](Self::to_midi).
    pub fn from_midi(self, raw: u16) -> f32 {
        let value = f32::from(raw);
        match self {
            Self::PitchBend => (value / f32::from(BEND_CENTER) - 1.0) * MPE_BEND_RANGE,
            Self::Slide if raw <= SLIDE_CENTER => value / 128.0,
            Self::Slide => 0.5 + (value - 64.0) / 126.0,
            Self::Pressure => value / 127.0,
        }
    }

    /// The message that sets a member channel to `raw`, from [`to_midi`](Self::to_midi).
    pub fn message(self, channel: u8, raw: u16) -> MidiEventKind {
        let value = raw.min(127) as u8;
        match self {
            Self::PitchBend => MidiEventKind::PitchBend { channel, value: raw },
            Self::Slide => MidiEventKind::ControlChange { channel, controller: SLIDE_CC, value },
            Self::Pressure => MidiEventKind::ChannelPressure { channel, value },
        }
    }

    /// The opposite of [`message`](Self::message).
    pub fn of_message(kind: MidiEventKind) -> Option<(Self, u16)> {
        match kind {
            MidiEventKind::PitchBend { value, .. } => Some((Self::PitchBend, value)),
            MidiEventKind::ControlChange { controller: SLIDE_CC, value, .. } => {
                Some((Self::Slide, value.into()))
            }
            MidiEventKind::ChannelPressure { value, .. } => Some((Self::Pressure, value.into())),
            _ => None,
        }
    }
}

/// Saved as `[beat, value]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "(f64, f32)", into = "(f64, f32)")]
pub struct ExpressionPoint {
    /// From the start of the note. Points before it, or after the end of the note, are kept for
    /// when the note gets longer.
    pub beat: f64,
    pub value: f32,
}

impl From<(f64, f32)> for ExpressionPoint {
    fn from((beat, value): (f64, f32)) -> Self {
        Self { beat, value }
    }
}

impl From<ExpressionPoint> for (f64, f32) {
    fn from(point: ExpressionPoint) -> Self {
        (point.beat, point.value)
    }
}

/// An envelope of each kind: sorted points with straight lines in between, constant before the
/// first and after the last. Without points, the note has the neutral value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawExpression")]
pub struct NoteExpression {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pitch_bend: Vec<ExpressionPoint>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    slide: Vec<ExpressionPoint>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pressure: Vec<ExpressionPoint>,
}

/// As it is in a file that someone may have edited.
#[derive(Default, Deserialize)]
#[serde(default)]
struct RawExpression {
    pitch_bend: Vec<ExpressionPoint>,
    slide: Vec<ExpressionPoint>,
    pressure: Vec<ExpressionPoint>,
}

impl From<RawExpression> for NoteExpression {
    fn from(raw: RawExpression) -> Self {
        let mut expression = Self::default();
        expression.set_points(ExpressionKind::PitchBend, raw.pitch_bend);
        expression.set_points(ExpressionKind::Slide, raw.slide);
        expression.set_points(ExpressionKind::Pressure, raw.pressure);
        expression
    }
}

impl NoteExpression {
    pub fn points(&self, kind: ExpressionKind) -> &[ExpressionPoint] {
        match kind {
            ExpressionKind::PitchBend => &self.pitch_bend,
            ExpressionKind::Slide => &self.slide,
            ExpressionKind::Pressure => &self.pressure,
        }
    }

    fn points_mut(&mut self, kind: ExpressionKind) -> &mut Vec<ExpressionPoint> {
        match kind {
            ExpressionKind::PitchBend => &mut self.pitch_bend,
            ExpressionKind::Slide => &mut self.slide,
            ExpressionKind::Pressure => &mut self.pressure,
        }
    }

    pub fn is_empty(&self) -> bool {
        ExpressionKind::ALL.iter().all(|&kind| self.points(kind).is_empty())
    }

    /// Replace all points of an envelope: finite ones, sorted, within the range of `kind`.
    pub fn set_points(&mut self, kind: ExpressionKind, mut points: Vec<ExpressionPoint>) {
        points.retain(|p| p.beat.is_finite() && p.value.is_finite());
        points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        for point in &mut points {
            point.value = kind.clamp(point.value);
        }
        *self.points_mut(kind) = points;
    }

    /// Real-time safe, and `O(log n)`.
    pub fn value_at(&self, kind: ExpressionKind, beat: f64) -> f32 {
        self.value_before(kind, self.points(kind).partition_point(|p| p.beat <= beat), beat)
    }

    /// The value at `beat`, which is not after the point `next` nor before the one before it.
    fn value_before(&self, kind: ExpressionKind, next: usize, beat: f64) -> f32 {
        let points = self.points(kind);
        let before = next.checked_sub(1).and_then(|i| points.get(i));
        match (before, points.get(next)) {
            (Some(a), Some(b)) => {
                let progress = (beat - a.beat) / (b.beat - a.beat);
                a.value + (b.value - a.value) * progress as f32
            }
            (Some(edge), None) | (None, Some(edge)) => edge.value,
            (None, None) => kind.neutral(),
        }
    }

    /// Add a point, after any others at the same beat. Returns its index.
    pub fn insert_point(&mut self, kind: ExpressionKind, beat: f64, value: f32) -> usize {
        let points = self.points_mut(kind);
        let index = points.partition_point(|p| p.beat <= beat);
        points.insert(index, ExpressionPoint { beat, value: kind.clamp(value) });
        index
    }

    /// Move a point, also past others. Where it meets one at the same beat, it stays on the side it
    /// comes from. Returns its new index, if there is such a point.
    pub fn move_point(
        &mut self,
        kind: ExpressionKind,
        index: usize,
        beat: f64,
        value: f32,
    ) -> Option<usize> {
        let points = self.points_mut(kind);
        let from = points.get(index)?.beat;
        points.remove(index);
        let index = if beat > from {
            points.partition_point(|p| p.beat < beat)
        } else if beat < from {
            points.partition_point(|p| p.beat <= beat)
        } else {
            index
        };
        points.insert(index, ExpressionPoint { beat, value: kind.clamp(value) });
        Some(index)
    }

    /// Returns whether there was such a point.
    pub fn remove_point(&mut self, kind: ExpressionKind, index: usize) -> bool {
        let points = self.points_mut(kind);
        let exists = index < points.len();
        if exists {
            points.remove(index);
        }
        exists
    }

    /// Put `new` in place of all points in `from..=to`, as when drawing over them.
    pub fn replace_range(
        &mut self,
        kind: ExpressionKind,
        from: f64,
        to: f64,
        new: &[ExpressionPoint],
    ) {
        let kept = self.points(kind).iter().filter(|p| p.beat < from || p.beat > to);
        let points = kept.chain(new).copied().collect();
        self.set_points(kind, points);
    }

    /// Draw the line `new` over the envelope. What is before and after it in the `note` stays as it
    /// is, if need be with a jump.
    pub fn draw(&mut self, kind: ExpressionKind, new: &[ExpressionPoint], note: Range<f64>) {
        let (Some(&first), Some(&last)) = (new.first(), new.last()) else {
            return;
        };
        let next = self.points(kind).partition_point(|p| p.beat < first.beat);
        let before = ExpressionPoint { value: self.value_before(kind, next, first.beat), ..first };
        let after = ExpressionPoint { value: self.value_at(kind, last.beat), ..last };
        let before = (first.beat > note.start && before != first).then_some(before);
        let after = (last.beat < note.end && after != last).then_some(after);
        let line: Vec<_> = before.into_iter().chain(new.iter().copied()).chain(after).collect();
        self.replace_range(kind, first.beat, last.beat, &line);
    }

    /// Leave out points in `from..=to` that make no difference to the ear.
    pub fn thin(&mut self, kind: ExpressionKind, from: f64, to: f64) {
        let mut writer = EnvelopeWriter::new(kind.tolerance());
        let points = self.points(kind).iter().filter(|p| (from..=to).contains(&p.beat));
        points.for_each(|&point| writer.push(point));
        self.replace_range(kind, from, to, &writer.into_points());
    }

    /// Move all points in time.
    pub fn shift(&mut self, beats: f64) {
        self.map_beats(|beat| beat + beats);
    }

    /// Stretch all points in time, away from the start of the note.
    pub fn scale(&mut self, factor: f64) {
        self.map_beats(|beat| beat * factor);
    }

    fn map_beats(&mut self, map: impl Fn(f64) -> f64) {
        for kind in ExpressionKind::ALL {
            for point in self.points_mut(kind) {
                point.beat = map(point.beat);
            }
        }
    }

    /// Drop what is before `beat`, and start with the value there.
    pub fn cut_start(&mut self, beat: f64) {
        self.cut(beat, |p| p.beat < beat, |points, edge| points.insert(0, edge));
    }

    /// Drop what is after `beat`, and end with the value there.
    pub fn cut_end(&mut self, beat: f64) {
        self.cut(beat, |p| p.beat > beat, Vec::push);
    }

    fn cut(
        &mut self,
        beat: f64,
        is_outside: impl Fn(&ExpressionPoint) -> bool,
        add_edge: impl Fn(&mut Vec<ExpressionPoint>, ExpressionPoint),
    ) {
        for kind in ExpressionKind::ALL {
            let edge = ExpressionPoint { beat, value: self.value_at(kind, beat) };
            let points = self.points_mut(kind);
            let count = points.len();
            points.retain(|p| !is_outside(p));
            if points.len() < count && !points.iter().any(|p| p.beat == beat) {
                add_edge(points, edge);
            }
        }
    }

    /// Continue with `next` from `beat` on.
    pub fn append(&mut self, beat: f64, next: &Self) {
        for kind in ExpressionKind::ALL {
            if self.points(kind).is_empty() && next.points(kind).is_empty() {
                continue;
            }
            let edge = |expression: &Self, at| ExpressionPoint {
                beat,
                value: expression.value_at(kind, at),
            };
            let edges = [edge(self, beat), edge(next, 0.0)];
            let points = self.points_mut(kind);
            points.retain(|p| p.beat < beat);
            points.extend(edges);
            let rest = next.points(kind).iter().filter(|p| p.beat > 0.0);
            points.extend(rest.map(|p| ExpressionPoint { beat: p.beat + beat, ..*p }));
            points.dedup();
        }
    }
}

/// Writes an envelope from a stream of values, leaving out points that lie on a line between
/// others, give or take a tolerance. Takes constant time and memory per value.
#[derive(Debug, Clone)]
pub struct EnvelopeWriter {
    /// All but the last are final.
    points: Vec<ExpressionPoint>,
    tolerance: f32,
    /// Slopes of the lines from the last final point that pass everything left out since.
    slopes: (f64, f64),
}

const ANY_SLOPE: (f64, f64) = (f64::NEG_INFINITY, f64::INFINITY);
/// After a jump, both of its points stay.
const NO_SLOPE: (f64, f64) = (f64::INFINITY, f64::NEG_INFINITY);

impl EnvelopeWriter {
    pub fn new(tolerance: f32) -> Self {
        Self { points: Vec::new(), tolerance, slopes: ANY_SLOPE }
    }

    pub fn points(&self) -> &[ExpressionPoint] {
        &self.points
    }

    pub fn into_points(self) -> Vec<ExpressionPoint> {
        self.points
    }

    /// Points come in order of time.
    pub fn push(&mut self, point: ExpressionPoint) {
        if let [.., anchor, last] = self.points[..] {
            let slope = slope(anchor, point, 0.0);
            if last.beat < point.beat && (self.slopes.0..=self.slopes.1).contains(&slope) {
                self.points.pop();
            } else {
                self.slopes = ANY_SLOPE;
            }
        }
        let anchor = self.points.last().copied();
        self.points.push(point);
        let Some(anchor) = anchor else {
            return;
        };
        self.slopes = if point.beat > anchor.beat {
            let (low, high) = self.slopes;
            let slope = |offset| slope(anchor, point, offset);
            (low.max(slope(-self.tolerance)), high.min(slope(self.tolerance)))
        } else {
            NO_SLOPE
        };
    }
}

/// Of the line from `a` to `offset` above `b`.
fn slope(a: ExpressionPoint, b: ExpressionPoint, offset: f32) -> f64 {
    f64::from(b.value + offset - a.value) / (b.beat - a.beat)
}

#[cfg(test)]
mod tests {
    use super::ExpressionKind::{PitchBend, Pressure, Slide};
    use super::*;

    fn points(list: &[(f64, f32)]) -> Vec<ExpressionPoint> {
        list.iter().copied().map(ExpressionPoint::from).collect()
    }

    fn bend(list: &[(f64, f32)]) -> NoteExpression {
        let mut expression = NoteExpression::default();
        expression.set_points(PitchBend, points(list));
        expression
    }

    #[test]
    fn values_lie_on_lines_between_points() {
        let e = bend(&[(1.0, 0.0), (2.0, 4.0), (2.0, -4.0)]);
        let at = |beat| e.value_at(PitchBend, beat);
        assert_eq!([at(-3.0), at(1.0), at(1.5), at(2.0), at(9.0)], [0.0, 0.0, 2.0, -4.0, -4.0]);
        assert_eq!([e.value_at(Slide, 1.0), e.value_at(Pressure, 1.0)], [0.5, 0.0]);
    }

    #[test]
    fn points_are_sanitized() {
        let e = bend(&[(2.0, 99.0), (f64::NAN, 1.0), (1.0, f32::INFINITY), (-1.0, -99.0)]);
        assert_eq!(e.points(PitchBend), points(&[(-1.0, -48.0), (2.0, 48.0)]));
    }

    #[test]
    fn points_can_be_edited() {
        let mut e = bend(&[(0.0, 0.0), (2.0, 2.0)]);
        assert_eq!(e.insert_point(PitchBend, 1.0, 60.0), 1);
        assert_eq!(e.points(PitchBend)[1], (1.0, 48.0).into());
        // Up to the next one, past it, and back to it.
        assert_eq!(e.move_point(PitchBend, 1, 2.0, 3.0), Some(1));
        assert_eq!(e.points(PitchBend), points(&[(0.0, 0.0), (2.0, 3.0), (2.0, 2.0)]));
        assert_eq!(e.move_point(PitchBend, 1, 7.0, 3.0), Some(2));
        assert_eq!(e.move_point(PitchBend, 2, 7.0, 99.0), Some(2));
        assert_eq!(e.points(PitchBend), points(&[(0.0, 0.0), (2.0, 2.0), (7.0, 48.0)]));
        assert_eq!(e.move_point(PitchBend, 2, 2.0, 3.0), Some(2));
        assert_eq!(e.points(PitchBend), points(&[(0.0, 0.0), (2.0, 2.0), (2.0, 3.0)]));
        assert_eq!(e.move_point(PitchBend, 3, 0.0, 0.0), None);
        assert!(e.remove_point(PitchBend, 0) && !e.remove_point(PitchBend, 2));
        e.replace_range(PitchBend, 1.5, 2.0, &points(&[(1.75, 1.0), (1.5, 0.0)]));
        assert_eq!(e.points(PitchBend), points(&[(1.5, 0.0), (1.75, 1.0)]));
        e.replace_range(PitchBend, f64::MIN, f64::MAX, &[]);
        assert!(e.is_empty());
    }

    #[test]
    fn drawing_leaves_the_rest_of_the_envelope_as_it_is() {
        let mut e = bend(&[(0.0, 0.0), (4.0, 8.0)]);
        e.draw(PitchBend, &points(&[(1.0, 5.0), (2.0, 6.0)]), 0.0..4.0);
        let drawn = [(0.0, 0.0), (1.0, 2.0), (1.0, 5.0), (2.0, 6.0), (2.0, 4.0), (4.0, 8.0)];
        assert_eq!(e.points(PitchBend), points(&drawn));
        // Going on from there leaves no trace of where the first line ended.
        e.draw(PitchBend, &points(&[(2.0, 6.0), (3.0, 6.0)]), 0.0..4.0);
        assert_eq!(e.points(PitchBend)[2..5], points(&[(1.0, 5.0), (2.0, 6.0), (3.0, 6.0)]));
        e.draw(PitchBend, &points(&[(0.0, 1.0), (4.0, 1.0)]), 0.0..4.0);
        assert_eq!(e.points(PitchBend), points(&[(0.0, 1.0), (4.0, 1.0)]));

        let mut slide = NoteExpression::default();
        slide.draw(Slide, &points(&[(1.0, 1.0), (2.0, 1.0)]), 0.0..4.0);
        assert_eq!([0.9, 1.5, 2.1].map(|beat| slide.value_at(Slide, beat)), [0.5, 1.0, 0.5]);
    }

    #[test]
    fn thinning_keeps_the_shape() {
        let mut e = bend(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (2.0, 5.0), (3.0, 5.0), (4.0, 5.0)]);
        e.thin(PitchBend, 2.5, 3.5);
        assert_eq!(e.points(PitchBend).len(), 6);
        e.thin(PitchBend, 0.0, 4.0);
        assert_eq!(e.points(PitchBend), points(&[(0.0, 0.0), (2.0, 2.0), (2.0, 5.0), (4.0, 5.0)]));
    }

    #[test]
    fn cutting_keeps_the_value_at_the_cut_and_joining_restores_the_whole() {
        let whole = bend(&[(0.0, 0.0), (4.0, 8.0)]);
        let (mut left, mut right) = (whole.clone(), whole.clone());
        left.cut_end(1.0);
        right.cut_start(1.0);
        right.shift(-1.0);
        assert_eq!(left.points(PitchBend), points(&[(0.0, 0.0), (1.0, 2.0)]));
        assert_eq!(right.points(PitchBend), points(&[(0.0, 2.0), (3.0, 8.0)]));
        left.append(1.0, &right);
        assert_eq!(left.points(PitchBend), points(&[(0.0, 0.0), (1.0, 2.0), (4.0, 8.0)]));
    }

    #[test]
    fn joining_with_a_note_without_expression_returns_to_neutral() {
        let mut e = bend(&[(0.0, 3.0)]);
        e.append(2.0, &NoteExpression::default());
        assert_eq!(e.points(PitchBend), points(&[(0.0, 3.0), (2.0, 3.0), (2.0, 0.0)]));
        assert!(e.points(Slide).is_empty());
    }

    #[test]
    fn midi_values_survive_a_round_trip() {
        for kind in ExpressionKind::ALL {
            let max = if kind == PitchBend { 16383 } else { 127 };
            assert!((0..=max).all(|raw| kind.to_midi(kind.from_midi(raw)) == raw), "{kind:?}");
            assert_eq!(kind.from_midi(kind.to_midi(kind.neutral())), kind.neutral());
            let message = kind.message(3, max);
            assert_eq!(ExpressionKind::of_message(message), Some((kind, max)));
        }
        assert_eq!(PitchBend.to_midi(48.0), 16383);
        assert_eq!(Slide.to_midi(0.5), 64);
    }

    #[test]
    fn a_writer_keeps_few_points_near_all_values() {
        let curve = |i: u32| ExpressionPoint {
            beat: f64::from(i) * 0.01,
            value: (f64::from(i) * 0.01).sin() as f32,
        };
        let mut writer = EnvelopeWriter::new(0.01);
        (0..1000).for_each(|i| writer.push(curve(i)));
        assert!(writer.points().len() < 60, "{}", writer.points().len());
        let mut e = NoteExpression::default();
        e.pitch_bend = writer.into_points();
        for i in 0..1000 {
            let ExpressionPoint { beat, value } = curve(i);
            assert!((e.value_at(PitchBend, beat) - value).abs() < 0.0101);
        }
    }

    #[test]
    fn a_writer_keeps_jumps() {
        let mut writer = EnvelopeWriter::new(0.01);
        for point in points(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (2.0, 5.0), (3.0, 5.0), (4.0, 5.0)]) {
            writer.push(point);
        }
        assert_eq!(writer.points(), points(&[(0.0, 0.0), (2.0, 0.0), (2.0, 5.0), (4.0, 5.0)]));
    }

    #[test]
    fn files_hold_only_envelopes_with_points() {
        let e = bend(&[(0.0, 0.5), (1.0, 2.0)]);
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(json, r#"{"pitch_bend":[[0.0,0.5],[1.0,2.0]]}"#);
        assert_eq!(serde_json::from_str::<NoteExpression>(&json).unwrap(), e);
        let edited: NoteExpression = serde_json::from_str(r#"{"slide":[[2,7],[1,0]]}"#).unwrap();
        assert_eq!(edited.points(Slide), points(&[(1.0, 0.0), (2.0, 1.0)]));
    }
}
