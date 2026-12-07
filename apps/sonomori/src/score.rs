//! The loop the generator writes and the engine plays.
//!
//! Lanes, meters, and the swing and bar limits live here so a change to the
//! grid shows up in one place for playback, generation, and the parameter ranges.

/// Fraction of an eighth note given to the first sixteenth. Higher delays the off-sixteenth.
pub const SWING_MIN: f32 = 0.5;
pub const SWING_MAX: f32 = 0.75;

pub const BARS_MIN: usize = 1;
pub const BARS_MAX: usize = 2;

pub const BEATS_PER_BAR: usize = 4;
pub const STEPS_PER_BEAT: usize = 4;
pub const STEPS_PER_BAR: usize = BEATS_PER_BAR * STEPS_PER_BEAT;
/// Two bars of sixteenth-note triplets, the longest grid the picker offers.
pub const MAX_STEPS: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Lane {
    Low = 0,
    Mid = 1,
    High = 2,
    Extra = 3,
}

impl Lane {
    pub const ALL: [Lane; 4] = [Lane::Low, Lane::Mid, Lane::High, Lane::Extra];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn json_name(self) -> &'static str {
        match self {
            Lane::Low => "low",
            Lane::Mid => "mid",
            Lane::High => "high",
            Lane::Extra => "extra",
        }
    }
}

pub const LANES: usize = Lane::ALL.len();

/// Maximum number of slices active simultaneously across all 4 lanes, matching
/// XLN Life's 8-channel slice pool (`cBasicSamplerBlock` slots shared across
/// the 4 sequencer lanes as round-robin variations).
pub const MAX_ACTIVE_SLICES: usize = 8;

/// Maximum number of round-robin slices a single lane can hold.
pub const MAX_LANE_SLICES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliceSlot {
    pub slice: usize,
    pub start: usize,
    pub end: usize,
    pub norm_gain: f32,
    /// Perceptual short-term peak loudness in LUFS, used for velocity-to-slice
    /// layer matching (Life's `MultiVelo`).
    pub lufs: f32,
}

impl Default for SliceSlot {
    fn default() -> Self {
        Self {
            slice: 0,
            start: 0,
            end: 0,
            norm_gain: 1.0,
            lufs: -14.0,
        }
    }
}

/// Per-lane mute and solo toggles, packed into one byte so the audio thread
/// can read both masks in a single atomic load.
///
/// Low nibble (`0..4`): muted lanes. High nibble (`4..8`): soloed lanes.
/// Soloing a lane silences non-soloed lanes without altering any lane's mute
/// bit, so un-soloing restores the previous mute state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneMix {
    muted: u8,
    soloed: u8,
}

impl LaneMix {
    const MASK: u8 = (1 << LANES) - 1;

    #[cfg(test)]
    pub const fn to_bits(self) -> u8 {
        (self.muted & Self::MASK) | ((self.soloed & Self::MASK) << 4)
    }

    #[cfg(test)]
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            muted: bits & Self::MASK,
            soloed: (bits >> 4) & Self::MASK,
        }
    }

    pub const fn from_flags(muted: [bool; LANES], soloed: [bool; LANES]) -> Self {
        let mut mute_bits = 0u8;
        let mut solo_bits = 0u8;
        let mut i = 0;
        while i < LANES {
            if muted[i] {
                mute_bits |= 1 << i;
            }
            if soloed[i] {
                solo_bits |= 1 << i;
            }
            i += 1;
        }
        Self {
            muted: mute_bits,
            soloed: solo_bits,
        }
    }

    pub const fn is_muted(self, lane: Lane) -> bool {
        (self.muted & (1 << lane.index())) != 0
    }

    pub const fn is_soloed(self, lane: Lane) -> bool {
        (self.soloed & (1 << lane.index())) != 0
    }

    #[cfg(test)]
    pub const fn toggle_mute(&mut self, lane: Lane) {
        self.muted ^= 1 << lane.index();
    }

    #[cfg(test)]
    pub const fn toggle_solo(&mut self, lane: Lane) {
        self.soloed ^= 1 << lane.index();
    }

    /// True when `lane` should sound. If any lane is soloed, only soloed lanes
    /// sound; otherwise every unmuted lane sounds.
    pub const fn is_audible(self, lane: Lane) -> bool {
        if self.soloed != 0 {
            self.is_soloed(lane)
        } else {
            !self.is_muted(lane)
        }
    }

    /// Bit `i` is set when lane `i` is audible.
    pub const fn audible_mask(self) -> u8 {
        if self.soloed != 0 {
            self.soloed & Self::MASK
        } else {
            (!self.muted) & Self::MASK
        }
    }
}

#[cfg(test)]
pub const LANE_LOW: usize = Lane::Low as usize;
#[cfg(test)]
pub const LANE_MID: usize = Lane::Mid as usize;
#[cfg(test)]
pub const LANE_HIGH: usize = Lane::High as usize;
#[cfg(test)]
pub const LANE_EXTRA: usize = Lane::Extra as usize;

/// Where one step sits in the bar. The 4/4 sixteenth case matches the original grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub pos: usize,
    pub downbeat: bool,
    pub eighth_off: bool,
    pub sixteenth: bool,
    pub anticipation: bool,
    pub backbeat: bool,
    /// The medium kick, beat 3 in 4/4.
    pub secondary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Beat {
    FourFour = 0,
    TwoFour = 1,
    ThreeFour = 2,
    FiveFour = 3,
    SixEight = 4,
    SevenEight = 5,
    FiveEight = 6,
    NineEight = 7,
    TwelveEight = 8,
    Triplets = 9,
    ThreeFourTriplets = 10,
    SixteenthTriplets = 11,
}

#[derive(Clone, Copy)]
enum Kind {
    /// Four steps a quarter. Swing delays the second of each pair.
    Straight,
    /// Three equal steps a pulse (eighth-note triplets, or compound eighths).
    Triple,
    /// Six equal steps a quarter.
    Sextuple,
    FiveEight,
    SevenEight,
}

#[derive(Clone, Copy)]
struct Spec {
    label: &'static str,
    steps_per_bar: usize,
    steps_per_quarter: usize,
    steps_per_beat: usize,
    beats: usize,
    kind: Kind,
}

const SPECS: [Spec; 12] = [
    Spec {
        label: "4/4",
        steps_per_bar: 16,
        steps_per_quarter: 4,
        steps_per_beat: 4,
        beats: 4,
        kind: Kind::Straight,
    },
    Spec {
        label: "2/4",
        steps_per_bar: 8,
        steps_per_quarter: 4,
        steps_per_beat: 4,
        beats: 2,
        kind: Kind::Straight,
    },
    Spec {
        label: "3/4",
        steps_per_bar: 12,
        steps_per_quarter: 4,
        steps_per_beat: 4,
        beats: 3,
        kind: Kind::Straight,
    },
    Spec {
        label: "5/4",
        steps_per_bar: 20,
        steps_per_quarter: 4,
        steps_per_beat: 4,
        beats: 5,
        kind: Kind::Straight,
    },
    Spec {
        label: "6/8",
        steps_per_bar: 6,
        steps_per_quarter: 2,
        steps_per_beat: 3,
        beats: 2,
        kind: Kind::Triple,
    },
    Spec {
        label: "7/8",
        steps_per_bar: 7,
        steps_per_quarter: 2,
        steps_per_beat: 1,
        beats: 7,
        kind: Kind::SevenEight,
    },
    Spec {
        label: "5/8",
        steps_per_bar: 5,
        steps_per_quarter: 2,
        steps_per_beat: 1,
        beats: 5,
        kind: Kind::FiveEight,
    },
    Spec {
        label: "9/8",
        steps_per_bar: 9,
        steps_per_quarter: 2,
        steps_per_beat: 3,
        beats: 3,
        kind: Kind::Triple,
    },
    Spec {
        label: "12/8",
        steps_per_bar: 12,
        steps_per_quarter: 2,
        steps_per_beat: 3,
        beats: 4,
        kind: Kind::Triple,
    },
    Spec {
        label: "Triplets",
        steps_per_bar: 12,
        steps_per_quarter: 3,
        steps_per_beat: 3,
        beats: 4,
        kind: Kind::Triple,
    },
    Spec {
        label: "3/4 tri",
        steps_per_bar: 9,
        steps_per_quarter: 3,
        steps_per_beat: 3,
        beats: 3,
        kind: Kind::Triple,
    },
    Spec {
        label: "16th tri",
        steps_per_bar: 24,
        steps_per_quarter: 6,
        steps_per_beat: 6,
        beats: 4,
        kind: Kind::Sextuple,
    },
];

impl Beat {
    pub const ALL: [Beat; 12] = [
        Beat::FourFour,
        Beat::TwoFour,
        Beat::ThreeFour,
        Beat::FiveFour,
        Beat::SixEight,
        Beat::SevenEight,
        Beat::FiveEight,
        Beat::NineEight,
        Beat::TwelveEight,
        Beat::Triplets,
        Beat::ThreeFourTriplets,
        Beat::SixteenthTriplets,
    ];

    pub const COUNT: i32 = SPECS.len() as i32;

    pub fn from_index(index: i32) -> Self {
        Self::ALL
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(Self::FourFour)
    }

    pub const fn index(self) -> i32 {
        self as i32
    }

    pub fn label(self) -> &'static str {
        self.spec().label
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(index) = SPECS.iter().position(|spec| spec.label == text) {
            return Some(Self::from_index(index as i32));
        }
        let index = match text.to_ascii_lowercase().as_str() {
            "triplets" | "4/4 triplets" | "4/4 tri" => Beat::Triplets,
            "3/4 triplets" | "3/4 triplet" => Beat::ThreeFourTriplets,
            "16th triplets" | "sixteenth triplets" => Beat::SixteenthTriplets,
            _ => return None,
        };
        Some(index)
    }

    pub fn steps_per_bar(self) -> usize {
        self.spec().steps_per_bar
    }

    pub fn steps_per_quarter(self) -> usize {
        self.spec().steps_per_quarter
    }

    pub fn place(self, step: usize) -> Place {
        let spec = self.spec();
        let pos = step % spec.steps_per_bar.max(1);
        match spec.kind {
            Kind::FiveEight => manual(pos, &FIVE_EIGHT),
            Kind::SevenEight => manual(pos, &SEVEN_EIGHT),
            Kind::Straight | Kind::Triple | Kind::Sextuple => pulsed(spec, pos),
        }
    }

    fn spec(self) -> Spec {
        SPECS[self.index() as usize]
    }
}

/// downbeat, eighth_off, sixteenth, anticipation, backbeat, secondary
const FIVE_EIGHT: [(bool, bool, bool, bool, bool, bool); 5] = [
    (true, false, false, false, false, false),
    (false, true, false, false, false, false),
    (false, false, true, true, false, false),
    (true, false, false, false, true, true),
    (false, false, true, true, false, false),
];

const SEVEN_EIGHT: [(bool, bool, bool, bool, bool, bool); 7] = [
    (true, false, false, false, false, false),
    (false, true, false, false, false, false),
    (true, false, false, false, true, false),
    (false, true, false, false, false, false),
    (true, false, false, false, false, true),
    (false, true, false, false, false, false),
    (false, false, true, true, false, false),
];

fn manual(pos: usize, table: &[(bool, bool, bool, bool, bool, bool)]) -> Place {
    let (downbeat, eighth_off, sixteenth, anticipation, backbeat, secondary) = table
        .get(pos)
        .copied()
        .unwrap_or((false, false, false, false, false, false));
    Place {
        pos,
        downbeat,
        eighth_off,
        sixteenth,
        anticipation,
        backbeat,
        secondary,
    }
}

fn pulsed(spec: Spec, pos: usize) -> Place {
    let spb = spec.steps_per_beat.max(1);
    let sub = pos % spb;
    let beat_index = pos / spb;
    let downbeat = sub == 0;
    let (eighth_off, sixteenth, anticipation) = match spec.kind {
        Kind::Straight => (
            spb.is_multiple_of(2) && sub == spb / 2,
            spb == 4 && sub % 2 == 1,
            sub + 1 == spb,
        ),
        Kind::Triple => (sub == 1, sub == 2, sub == 2),
        Kind::Sextuple => (sub == 3, sub != 0 && sub != 3, sub == 5),
        Kind::FiveEight | Kind::SevenEight => (false, false, false),
    };
    let beats = spec.beats.max(1);
    let backbeat = downbeat && beat_index > 0 && (beat_index % 2 == 1 || beat_index + 1 == beats);
    let mid = spb * (beats / 2);
    Place {
        pos,
        downbeat,
        eighth_off,
        sixteenth,
        anticipation,
        backbeat,
        secondary: mid > 0 && pos == mid,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LanePattern {
    pub velocity: [f32; MAX_STEPS],
    /// Extra sub-step hits inside each step: `0` = single hit, `1` = 2-hit flam/32nd,
    /// `2` = 3-hit roll, `3` = 4-hit buzz roll.
    pub flam: [u8; MAX_STEPS],
    pub slice: usize,
    /// Sample range copied from the chosen slice, so playback does not look the slice up again.
    pub start: usize,
    pub end: usize,
    pub norm_gain: f32,
    /// Active slices assigned to this lane (slot 0 is the primary slice; additional
    /// slots play as round-robin variations, up to `MAX_ACTIVE_SLICES` total across
    /// all lanes). `slot_count == 0` falls back to the primary fields above.
    pub slots: [SliceSlot; MAX_LANE_SLICES],
    pub slot_count: u8,
    pub pitch: f32,
    pub decay: f32,
    pub tone: f32,
    pub gain: f32,
    pub pan: f32,
}

impl LanePattern {
    pub fn set_primary(&mut self, slot: SliceSlot) {
        self.slice = slot.slice;
        self.start = slot.start;
        self.end = slot.end;
        self.norm_gain = slot.norm_gain;
        self.slots[0] = slot;
        self.slot_count = 1;
    }

    pub fn push_slot(&mut self, slot: SliceSlot) -> bool {
        let count = usize::from(self.slot_count);
        if count == 0 {
            self.set_primary(slot);
            return true;
        }
        if count >= MAX_LANE_SLICES {
            return false;
        }
        self.slots[count] = slot;
        self.slot_count = (count + 1) as u8;
        true
    }

    #[cfg(test)]
    pub fn active_slot_count(&self) -> usize {
        if self.slot_count == 0 {
            if self.end > self.start { 1 } else { 0 }
        } else {
            usize::from(self.slot_count).min(MAX_LANE_SLICES)
        }
    }

    pub fn slot_for_hit(&self, hit: usize) -> SliceSlot {
        let count = usize::from(self.slot_count).min(MAX_LANE_SLICES);
        if count <= 1 {
            SliceSlot {
                slice: self.slice,
                start: self.start,
                end: self.end,
                norm_gain: self.norm_gain,
                lufs: self.slots[0].lufs,
            }
        } else {
            self.slots[hit % count]
        }
    }

    /// Velocity-matched slice selection (inspired by XLN Life's `MultiVelo` loudness
    /// table): when a lane has multiple variation slices with distinct perceptual
    /// loudness, loud hits favor louder/punchier slices and soft ghost hits favor
    /// softer slices, while alternating via `hit` so consecutive equal-velocity hits
    /// still vary organically.
    pub fn slot_for_velocity(&self, velocity: f32, hit: usize) -> SliceSlot {
        let count = usize::from(self.slot_count).min(MAX_LANE_SLICES);
        if count <= 1 {
            return self.slot_for_hit(hit);
        }
        let active = &self.slots[..count];
        let mut min_lufs = f32::MAX;
        let mut max_lufs = f32::MIN;
        for s in active {
            min_lufs = min_lufs.min(s.lufs);
            max_lufs = max_lufs.max(s.lufs);
        }
        // If all slices in the lane have nearly identical loudness (< 2 dB spread),
        // fall back to pure round-robin.
        if max_lufs - min_lufs < 2.0 {
            return active[hit % count];
        }
        let vel = velocity.clamp(0.0, 1.0);
        // Map velocity^2 onto the lane's [min_lufs, max_lufs] span.
        let target_lufs = min_lufs + (max_lufs - min_lufs) * (vel * vel);

        // Pick the two closest slices to target_lufs and alternate between them
        // using `hit` so repeated hits at the same velocity still feel alive.
        let mut best_idx = 0usize;
        let mut best_dist = f32::MAX;
        let mut second_idx = 0usize;
        let mut second_dist = f32::MAX;
        for (i, s) in active.iter().enumerate() {
            let d = (s.lufs - target_lufs).abs();
            if d < best_dist {
                second_idx = best_idx;
                second_dist = best_dist;
                best_idx = i;
                best_dist = d;
            } else if d < second_dist {
                second_idx = i;
                second_dist = d;
            }
        }
        if count >= 2 && (hit & 1) == 1 && (second_dist - best_dist) < 6.0 {
            active[second_idx]
        } else {
            active[best_idx]
        }
    }

    pub fn contains_span(&self, start: usize, end: usize) -> bool {
        let count = usize::from(self.slot_count).min(MAX_LANE_SLICES);
        if count <= 1 {
            self.end > self.start && self.start < end && start < self.end
        } else {
            self.slots[..count]
                .iter()
                .any(|slot| slot.end > slot.start && slot.start < end && start < slot.end)
        }
    }
}

impl Default for LanePattern {
    fn default() -> Self {
        Self {
            velocity: [0.0; MAX_STEPS],
            flam: [0; MAX_STEPS],
            slice: 0,
            start: 0,
            end: 0,
            norm_gain: 1.0,
            slots: [SliceSlot::default(); MAX_LANE_SLICES],
            slot_count: 0,
            pitch: 0.0,
            decay: 0.55,
            tone: 0.8,
            gain: 1.0,
            pan: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pattern {
    pub lanes: [LanePattern; LANES],
    pub steps: usize,
    pub beat: Beat,
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            lanes: [LanePattern::default(); LANES],
            steps: STEPS_PER_BAR,
            beat: Beat::FourFour,
        }
    }
}

impl Pattern {
    pub fn steps_per_quarter(self) -> usize {
        self.beat.steps_per_quarter()
    }
}

/// Map a host position in quarter notes onto a step.
///
/// Swing lengthens the first note of each pair and shortens the second. On a
/// sixteenth grid that pair is two sixteenths. On an eighth grid it is two
/// eighths. A triplet grid has no even pair inside the quarter, so the middle
/// note waits and the next downbeat stays on the quarter.
pub fn step_at(beats: f64, swing: f64, steps: usize, steps_per_quarter: usize) -> usize {
    let steps = steps.max(1);
    let per_quarter = steps_per_quarter.max(1);
    let pattern_beats = steps as f64 / per_quarter as f64;
    let phase = beats.rem_euclid(pattern_beats);
    let swing = swing.clamp(f64::from(SWING_MIN), f64::from(SWING_MAX));
    let index = if per_quarter.is_multiple_of(2) {
        let pairs = phase * (per_quarter as f64 / 2.0);
        let pair = pairs.floor() as usize;
        let frac = pairs - pair as f64;
        let step_in_pair = if frac < swing { 0 } else { 1 };
        pair * 2 + step_in_pair
    } else {
        odd_division_step(phase, per_quarter, swing)
    };
    index.min(steps - 1)
}

/// Continuous step position for the same grid `step_at` quantizes.
///
/// The result stays in `0..steps`. Its floor is the step that is sounding,
/// including swing, so a cursor can move inside the step instead of jumping.
pub fn step_cursor(beats: f64, swing: f64, steps: usize, steps_per_quarter: usize) -> f64 {
    let steps = steps.max(1);
    let per_quarter = steps_per_quarter.max(1);
    let pattern_beats = steps as f64 / per_quarter as f64;
    let phase = beats.rem_euclid(pattern_beats);
    let swing = swing.clamp(f64::from(SWING_MIN), f64::from(SWING_MAX));
    let cursor = if per_quarter.is_multiple_of(2) {
        even_cursor(phase, per_quarter, swing)
    } else {
        odd_cursor(phase, per_quarter, swing)
    };
    cursor.clamp(0.0, steps as f64 - 1.0e-4)
}

/// `step_cursor` as an `f32` whose floor is still that step.
///
/// The value sits just below the next integer. Casting the `f64` straight to
/// `f32` rounds those positions up and the playhead lights the wrong cell.
pub(crate) fn cursor_f32(cursor: f64) -> f32 {
    if cursor < 0.0 {
        return -1.0;
    }
    let step = cursor.floor();
    let base = step as f32;
    let narrow = base + (cursor - step) as f32;
    if narrow >= base + 1.0 {
        (base + 1.0).next_down()
    } else {
        narrow
    }
}

fn even_cursor(phase: f64, per_quarter: usize, swing: f64) -> f64 {
    let pairs = phase * (per_quarter as f64 / 2.0);
    let pair = pairs.floor();
    let frac = pairs - pair;
    if frac < swing {
        place_in_step(pair * 2.0, frac / swing.max(1.0e-6))
    } else {
        place_in_step(pair * 2.0 + 1.0, (frac - swing) / (1.0 - swing).max(1.0e-6))
    }
}

fn odd_cursor(phase: f64, per_quarter: usize, swing: f64) -> f64 {
    let quarter = phase.floor();
    let frac = phase - quarter;
    let n = per_quarter as f64;
    let mut start = 0.0;
    for step in 1..per_quarter {
        let next = if step.is_multiple_of(2) {
            step as f64 / n
        } else {
            ((step - 1) as f64 + 2.0 * swing) / n
        };
        if frac < next {
            let span = (next - start).max(1.0e-9);
            return place_in_step(quarter * n + (step - 1) as f64, (frac - start) / span);
        }
        start = next;
    }
    let span = (1.0 - start).max(1.0e-9);
    place_in_step(
        quarter * n + (per_quarter - 1) as f64,
        (frac - start) / span,
    )
}

/// `along` is 0 at the start of `step` and 1 at the next one. Adding them can
/// round onto the next integer, which would light the wrong cell.
fn place_in_step(step: f64, along: f64) -> f64 {
    let cursor = step + along.clamp(0.0, 1.0);
    if cursor >= step + 1.0 {
        (step + 1.0).next_down()
    } else {
        cursor
    }
}

/// Delay each odd note inside the quarter. Even onsets, including the next
/// downbeat, stay where the straight grid put them.
fn odd_division_step(phase: f64, per_quarter: usize, swing: f64) -> usize {
    let quarter = phase.floor();
    let frac = phase - quarter;
    let n = per_quarter as f64;
    let mut local = 0usize;
    for step in 1..per_quarter {
        let start = if step.is_multiple_of(2) {
            step as f64 / n
        } else {
            ((step - 1) as f64 + 2.0 * swing) / n
        };
        if frac < start {
            break;
        }
        local = step;
    }
    quarter as usize * per_quarter + local
}

/// How many samples from `beats` stay on the step `step_at` returns there.
///
/// A step lasts thousands of samples. Taking the remainder once per sample
/// shows up in a DAW's CPU meter, so playback asks for a whole run at once.
/// The count is at most `max_samples`.
pub fn samples_on_step(
    beats: f64,
    beats_per_sample: f64,
    swing: f64,
    steps: usize,
    steps_per_quarter: usize,
    max_samples: usize,
) -> usize {
    if max_samples <= 1 || !(beats_per_sample > 0.0) {
        return max_samples.min(1);
    }
    let step = step_at(beats, swing, steps, steps_per_quarter);
    let last = beats + (max_samples as f64 - 1.0) * beats_per_sample;
    if step_at(last, swing, steps, steps_per_quarter) == step {
        return max_samples;
    }
    // The run ends inside this block. The first index whose step differs is the count.
    let mut lo = 1usize;
    let mut hi = max_samples - 1;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let at = beats + mid as f64 * beats_per_sample;
        if step_at(at, swing, steps, steps_per_quarter) == step {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_floor_is_the_sounding_step() {
        let grids = [
            (0.5_f64, 16_usize, 4_usize),
            (0.66, 16, 4),
            (0.5, 12, 3),
            (0.75, 12, 3),
            (0.5, 6, 2),
            (0.75, 7, 2),
        ];
        for (swing, steps, per) in grids {
            let mut previous = 0.0;
            for index in 0..2_000 {
                let beats = index as f64 / 200.0;
                let cursor = step_cursor(beats, swing, steps, per);
                let step = step_at(beats, swing, steps, per);
                assert!(
                    (0.0..steps as f64).contains(&cursor),
                    "cursor {cursor} left the grid at {beats}"
                );
                assert_eq!(cursor.floor() as usize, step, "swing {swing} beats {beats}");
                assert_eq!(
                    cursor_f32(cursor).floor() as usize,
                    step,
                    "f32 swing {swing} beats {beats}"
                );
                let wrapped = cursor + 0.05 < previous;
                assert!(
                    cursor + 1.0e-6 >= previous || wrapped,
                    "cursor moved backwards at {beats}"
                );
                previous = cursor;
            }
        }
    }

    #[test]
    fn straight_grid_lands_on_sixteenths() {
        assert_eq!(step_at(0.0, 0.5, 16, 4), 0);
        assert_eq!(step_at(0.24, 0.5, 16, 4), 0);
        assert_eq!(step_at(0.25, 0.5, 16, 4), 1);
        assert_eq!(step_at(0.5, 0.5, 16, 4), 2);
        assert_eq!(step_at(1.0, 0.5, 16, 4), 4);
        assert_eq!(step_at(4.0, 0.5, 16, 4), 0);
    }

    #[test]
    fn swing_delays_the_off_sixteenth() {
        assert_eq!(step_at(0.25, 0.66, 16, 4), 0);
        assert_eq!(step_at(0.34, 0.66, 16, 4), 1);
        assert_eq!(step_at(0.5, 0.66, 16, 4), 2);
    }

    #[test]
    fn a_second_bar_continues_the_sixteenth_grid() {
        assert_eq!(step_at(4.0, 0.5, 32, 4), 16);
        assert_eq!(step_at(8.0, 0.5, 32, 4), 0);
    }

    #[test]
    fn triplets_divide_the_quarter_in_three() {
        assert_eq!(step_at(0.0, 0.5, 12, 3), 0);
        assert_eq!(step_at(1.0 / 3.0 - 0.01, 0.5, 12, 3), 0);
        assert_eq!(step_at(1.0 / 3.0, 0.5, 12, 3), 1);
        assert_eq!(step_at(2.0 / 3.0, 0.5, 12, 3), 2);
        assert_eq!(step_at(1.0, 0.5, 12, 3), 3);
        assert_eq!(step_at(4.0, 0.5, 12, 3), 0);
    }

    #[test]
    fn swing_delays_the_middle_triplet_and_keeps_the_downbeat() {
        assert_eq!(step_at(1.0 / 3.0, 0.75, 12, 3), 0);
        assert_eq!(step_at(0.5, 0.75, 12, 3), 1);
        assert_eq!(step_at(2.0 / 3.0, 0.75, 12, 3), 2);
        assert_eq!(step_at(1.0, 0.75, 12, 3), 3);
    }

    #[test]
    fn six_eight_lasts_three_quarters() {
        assert_eq!(Beat::SixEight.steps_per_bar(), 6);
        assert_eq!(step_at(0.5, 0.5, 6, 2), 1);
        assert_eq!(step_at(0.5, 0.75, 6, 2), 0);
        assert_eq!(step_at(0.75, 0.75, 6, 2), 1);
        assert_eq!(step_at(1.0, 0.75, 6, 2), 2);
        assert_eq!(step_at(1.5, 0.5, 6, 2), 3);
        assert_eq!(step_at(3.0, 0.5, 6, 2), 0);
    }

    #[test]
    fn seven_eight_lasts_three_and_a_half_quarters() {
        assert_eq!(Beat::SevenEight.steps_per_bar(), 7);
        assert_eq!(step_at(0.5, 0.5, 7, 2), 1);
        assert_eq!(step_at(0.5, 0.75, 7, 2), 0);
        assert_eq!(step_at(3.0, 0.75, 7, 2), 6);
        assert_eq!(step_at(3.5, 0.5, 7, 2), 0);
    }

    #[test]
    fn swing_moves_every_meter_without_moving_its_downbeats() {
        for beat in Beat::ALL {
            let steps = beat.steps_per_bar();
            let per = beat.steps_per_quarter();
            let mut quarter = 0usize;
            loop {
                let step = quarter * per;
                if step >= steps {
                    break;
                }
                let at = quarter as f64;
                assert_eq!(
                    step_at(at, 0.5, steps, per),
                    step,
                    "{} straight at {at}",
                    beat.label()
                );
                assert_eq!(
                    step_at(at, 0.75, steps, per),
                    step,
                    "{} swung downbeat at {at}",
                    beat.label()
                );
                quarter += 1;
            }
            let off = 1.0 / per as f64;
            assert_eq!(step_at(off, 0.5, steps, per), 1, "{}", beat.label());
            assert_eq!(step_at(off, 0.75, steps, per), 0, "{}", beat.label());
        }
    }

    #[test]
    fn every_beat_fits_in_two_bars() {
        for beat in Beat::ALL {
            let steps = beat.steps_per_bar() * BARS_MAX;
            assert!(steps <= MAX_STEPS, "{} needs {steps} steps", beat.label());
            assert!(beat.steps_per_quarter() > 0);
        }
    }

    #[test]
    fn four_four_places_match_the_original_grid() {
        let flags = |step| {
            let place = Beat::FourFour.place(step);
            (
                place.downbeat,
                place.eighth_off,
                place.sixteenth,
                place.anticipation,
                place.backbeat,
                place.secondary,
            )
        };
        let down = (true, false, false, false, false, false);
        let e = (false, false, true, false, false, false);
        let and = (false, true, false, false, false, false);
        let a = (false, false, true, true, false, false);
        let back = (true, false, false, false, true, false);
        let mid = (true, false, false, false, false, true);
        assert_eq!(flags(0), down);
        assert_eq!(flags(1), e);
        assert_eq!(flags(2), and);
        assert_eq!(flags(3), a);
        assert_eq!(flags(4), back);
        assert_eq!(flags(8), mid);
        assert_eq!(flags(12), back);
        assert_eq!(flags(15), a);
    }

    #[test]
    fn triplet_places_keep_the_quarter_accents() {
        let place = Beat::Triplets.place(0);
        assert!(place.downbeat);
        assert!(!place.sixteenth);
        let middle = Beat::Triplets.place(1);
        assert!(middle.eighth_off);
        assert!(!middle.sixteenth);
        let last = Beat::Triplets.place(2);
        assert!(last.anticipation && last.sixteenth);
        assert!(Beat::Triplets.place(3).backbeat);
        assert!(Beat::Triplets.place(6).secondary);
    }

    #[test]
    fn beat_labels_round_trip() {
        for beat in Beat::ALL {
            assert_eq!(Beat::parse(beat.label()), Some(beat));
            assert_eq!(Beat::from_index(beat.index()), beat);
        }
        assert_eq!(Beat::parse("4/4 triplets"), Some(Beat::Triplets));
        assert_eq!(Beat::from_index(100), Beat::FourFour);
        assert_eq!(Beat::from_index(-1), Beat::FourFour);
    }

    #[test]
    fn lane_mix_mute_and_solo_preserve_previous_mute_state() {
        let mut mix = LaneMix::default();
        for lane in Lane::ALL {
            assert!(!mix.is_muted(lane));
            assert!(!mix.is_soloed(lane));
            assert!(mix.is_audible(lane));
        }

        // Mute Low.
        mix.toggle_mute(Lane::Low);
        assert!(mix.is_muted(Lane::Low));
        assert!(!mix.is_audible(Lane::Low));
        assert!(mix.is_audible(Lane::Mid));
        assert!(mix.is_audible(Lane::High));
        assert!(mix.is_audible(Lane::Extra));

        // Solo Mid while Low is muted: only Mid plays, Low keeps its mute bit.
        mix.toggle_solo(Lane::Mid);
        assert!(mix.is_muted(Lane::Low));
        assert!(mix.is_soloed(Lane::Mid));
        assert!(!mix.is_audible(Lane::Low));
        assert!(mix.is_audible(Lane::Mid));
        assert!(!mix.is_audible(Lane::High));
        assert!(!mix.is_audible(Lane::Extra));

        // Soloing a second lane lets both soloed lanes play.
        mix.toggle_solo(Lane::High);
        assert!(mix.is_audible(Lane::Mid));
        assert!(mix.is_audible(Lane::High));
        assert!(!mix.is_audible(Lane::Low));
        assert!(!mix.is_audible(Lane::Extra));

        // Un-soloing both restores the previous mute state (Low stays muted).
        mix.toggle_solo(Lane::Mid);
        mix.toggle_solo(Lane::High);
        assert!(mix.is_muted(Lane::Low));
        assert!(!mix.is_audible(Lane::Low));
        assert!(mix.is_audible(Lane::Mid));
        assert!(mix.is_audible(Lane::High));
        assert!(mix.is_audible(Lane::Extra));

        // Soloing a muted lane makes it audible; un-soloing returns it to muted.
        mix.toggle_solo(Lane::Low);
        assert!(mix.is_muted(Lane::Low));
        assert!(mix.is_audible(Lane::Low));
        assert!(!mix.is_audible(Lane::Mid));
        mix.toggle_solo(Lane::Low);
        assert!(mix.is_muted(Lane::Low));
        assert!(!mix.is_audible(Lane::Low));
        assert!(mix.is_audible(Lane::Mid));

        // Packed byte round-trips both nibbles.
        mix.toggle_solo(Lane::Extra);
        assert_eq!(LaneMix::from_bits(mix.to_bits()), mix);
    }

    #[test]
    fn a_span_stays_on_one_step_and_stops_at_the_next() {
        let cases = [
            (16_usize, 4_usize, 0.5_f64),
            (16, 4, 0.66),
            (16, 4, 0.75),
            (12, 3, 0.5),
            (12, 3, 0.66),
            (7, 2, 0.5),
            (7, 2, 0.72),
            (48, 6, 0.66),
            (5, 2, 0.5),
            (9, 3, 0.75),
        ];
        let bpms = [40.0_f64, 120.0, 173.0];
        for (steps, per, swing) in cases {
            for &bpm in &bpms {
                let bps = crate::session::beats_from_samples(1.0, bpm, 48_000.0);
                let mut beats = -0.4;
                while beats < 5.0 {
                    let room = 4_096usize;
                    let n = samples_on_step(beats, bps, swing, steps, per, room);
                    assert!(n >= 1, "empty span at {beats}");
                    let step = step_at(beats, swing, steps, per);
                    for k in 0..n {
                        let at = beats + k as f64 * bps;
                        assert_eq!(
                            step_at(at, swing, steps, per),
                            step,
                            "left step {step} at {at} (start {beats}, k {k}, swing {swing}, grid {steps}/{per})"
                        );
                    }
                    if n < room {
                        let next = beats + n as f64 * bps;
                        assert_ne!(
                            step_at(next, swing, steps, per),
                            step,
                            "span ended early at {next} swing {swing} grid {steps}/{per}"
                        );
                    }
                    beats += n as f64 * bps;
                }
            }
        }
    }

    #[test]
    fn slot_for_velocity_matches_loudness_layers() {
        let mut lane = LanePattern::default();
        lane.set_primary(SliceSlot {
            slice: 0,
            start: 0,
            end: 100,
            norm_gain: 1.0,
            lufs: -24.0,
        });
        assert!(lane.push_slot(SliceSlot {
            slice: 1,
            start: 100,
            end: 200,
            norm_gain: 1.0,
            lufs: -16.0,
        }));
        assert!(lane.push_slot(SliceSlot {
            slice: 2,
            start: 200,
            end: 300,
            norm_gain: 1.0,
            lufs: -8.0,
        }));
        assert_eq!(lane.slot_for_velocity(0.95, 0).slice, 2);
        assert_eq!(lane.slot_for_velocity(0.20, 0).slice, 0);
    }
}
