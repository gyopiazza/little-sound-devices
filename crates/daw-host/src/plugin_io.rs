//! What the plugin formats have in common on the audio thread: parameter ranges, and turning the
//! DAW's stereo signal into whatever channels a plugin has. Nothing here allocates while audio
//! runs.

use daw_core::audio::MidiEventKind;

/// Most events a plugin gets in one block. Space for them is reserved up front.
pub(crate) const MAX_BLOCK_EVENTS: usize = 1024;

/// Whether a plugin that gets `len` events in this block may get this one too. Expression
/// leaves space for the notes.
pub(crate) fn has_room(len: usize, kind: MidiEventKind) -> bool {
    let reserved = if kind.is_expression(true) { MAX_BLOCK_EVENTS / 4 } else { 0 };
    len < MAX_BLOCK_EVENTS - reserved
}

/// Range of a parameter in the plugin's own units.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParamRange {
    pub id: u32,
    /// Position among the plugin's parameters.
    pub index: usize,
    pub min: f64,
    pub max: f64,
    pub stepped: bool,
}

impl ParamRange {
    #[inline]
    pub fn to_plain(self, normalized: f64) -> f64 {
        let v = self.min + normalized.clamp(0.0, 1.0) * (self.max - self.min);
        if self.stepped { v.round() } else { v }
    }

    #[inline]
    pub fn to_normalized(self, plain: f64) -> f64 {
        let span = self.max - self.min;
        if span.abs() < f64::EPSILON {
            0.0
        } else {
            ((plain - self.min) / span).clamp(0.0, 1.0)
        }
    }

    /// Whether zero is in the middle, like for pan.
    pub fn is_bipolar(self) -> bool {
        let span = (self.max - self.min).abs();
        !self.stepped
            && self.min < 0.0
            && self.max > 0.0
            && (self.min + self.max).abs() <= span * 0.01
    }
}

/// The parameters of a plugin by id.
#[derive(Debug, Clone, Default)]
pub(crate) struct ParamTable(Vec<ParamRange>);

impl ParamTable {
    #[inline]
    pub fn get(&self, id: u32) -> Option<ParamRange> {
        let pos = self.0.binary_search_by_key(&id, |r| r.id).ok()?;
        Some(self.0[pos])
    }
}

impl FromIterator<ParamRange> for ParamTable {
    fn from_iter<T: IntoIterator<Item = ParamRange>>(ranges: T) -> Self {
        let mut ranges: Vec<_> = ranges.into_iter().collect();
        ranges.sort_by_key(|r| r.id);
        Self(ranges)
    }
}

/// Feed a stereo block to a plugin's main input: mixed for a mono input, silence on any further
/// channels.
#[inline]
pub(crate) fn write_input(channels: &mut [Vec<f32>], left: &[f32], right: &[f32]) {
    let frames = left.len();
    match channels {
        [] => {}
        [mono] => {
            for ((out, l), r) in mono[..frames].iter_mut().zip(left).zip(right) {
                *out = 0.5 * (l + r);
            }
        }
        [l, r, rest @ ..] => {
            l[..frames].copy_from_slice(left);
            r[..frames].copy_from_slice(right);
            for channel in rest {
                channel[..frames].fill(0.0);
            }
        }
    }
}

/// Take a stereo block from a plugin's main output. Without one, the audio stays as it is.
#[inline]
pub(crate) fn read_output(channels: &[Vec<f32>], left: &mut [f32], right: &mut [f32]) {
    let frames = left.len();
    let (l, r) = match channels {
        [] => return,
        [mono] => (mono, mono),
        [l, r, ..] => (l, r),
    };
    left.copy_from_slice(&l[..frames]);
    right.copy_from_slice(&r[..frames]);
}

/// For the tests of what the formats make of MIDI.
#[cfg(test)]
pub(crate) fn every_midi_kind() -> [MidiEventKind; 6] {
    [
        MidiEventKind::NoteOn { channel: 15, note: 60, velocity: 100 },
        MidiEventKind::NoteOff { channel: 1, note: 60, velocity: 30 },
        MidiEventKind::ControlChange { channel: 2, controller: 74, value: 127 },
        MidiEventKind::PitchBend { channel: 3, value: 16383 },
        MidiEventKind::ChannelPressure { channel: 4, value: 90 },
        MidiEventKind::PolyPressure { channel: 5, note: 61, value: 80 },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_convert_both_ways_and_are_found_by_id() {
        let range = |id, min, max, stepped| ParamRange { id, index: 0, min, max, stepped };
        let table: ParamTable = [range(9, -1.0, 1.0, false), range(2, 0.0, 4.0, true)]
            .into_iter()
            .collect();
        let pan = table.get(9).unwrap();
        assert!(pan.is_bipolar());
        assert_eq!(pan.to_plain(0.75), 0.5);
        assert_eq!(pan.to_normalized(0.5), 0.75);
        assert_eq!(table.get(2).unwrap().to_plain(0.6), 2.0);
        assert!(table.get(3).is_none());
    }

    #[test]
    fn stereo_maps_to_any_number_of_channels() {
        let (left, right) = ([1.0, 1.0], [0.0, 0.5]);
        let mut mono = vec![vec![9.0; 4]];
        write_input(&mut mono, &left, &right);
        assert_eq!(mono[0], [0.5, 0.75, 9.0, 9.0]);
        let mut quad = vec![vec![9.0; 2]; 4];
        write_input(&mut quad, &left, &right);
        assert_eq!(quad, [vec![1.0, 1.0], vec![0.0, 0.5], vec![0.0; 2], vec![0.0; 2]]);

        let (mut l, mut r) = ([0.0; 2], [0.0; 2]);
        read_output(&quad, &mut l, &mut r);
        assert_eq!((l, r), (left, right));
        read_output(&mono, &mut l, &mut r);
        assert_eq!((l, r), ([0.5, 0.75], [0.5, 0.75]));
        read_output(&[], &mut l, &mut r);
        assert_eq!(l, [0.5, 0.75]);
    }
}
