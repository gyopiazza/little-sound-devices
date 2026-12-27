//! Turns one pattern's generator settings and manual edits into the line that
//! plays. The audio thread and the note display both call [`Line::resolve`],
//! so what is drawn is what sounds.

use serde::{Deserialize, Serialize};

use crate::sources::{self, Beat, SOURCE_COUNT};

pub const MIN_STEPS: usize = 16;
pub const MAX_STEPS: usize = 64;
pub const MAX_SHIFT: i32 = 32;
pub const MAX_RANGE: i32 = 2;
pub const MAX_MINORNESS: i32 = 4;
/// Pitches a step can have, in semitones from the root note.
pub const MIN_PITCH: i32 = -12;
pub const MAX_PITCH: i32 = 24;

/// Length in steps of a note added by hand, before Note Length.
const ADDED_NOTE_LENGTH: f32 = 0.6;
const ADDED_NOTE_VELOCITY: u8 = 100;
const MIN_GATE: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wave {
    Square,
    Pulse,
    Ramp,
}

/// When in the pattern a Variator moves to another source line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub wave: Wave,
    pub cycles: u8,
    pub inverted: bool,
}

impl Shape {
    pub const COUNT: i32 = 18;

    /// Square, Pulse, Ramp at x1, x2, x4, then the same nine inverted.
    pub const fn from_index(index: i32) -> Self {
        let index = if index < 0 || index >= Self::COUNT {
            0
        } else {
            index
        };
        let plain = index % 9;
        Self {
            wave: match plain % 3 {
                0 => Wave::Square,
                1 => Wave::Pulse,
                _ => Wave::Ramp,
            },
            cycles: 1 << (plain / 3),
            inverted: index >= 9,
        }
    }

    /// How far toward the full Amount the lane is at `phase` (0..1) of the pattern.
    pub fn at(self, phase: f32) -> f32 {
        let cycle = (phase * f32::from(self.cycles)).fract();
        // The inverted shapes are the plain ones played backwards.
        let t = if self.inverted { 1.0 - cycle } else { cycle };
        // Backwards, a boundary step belongs to the part that ends there.
        let past = |edge: f32| if self.inverted { t > edge } else { t >= edge };
        match self.wave {
            Wave::Square => f32::from(past(0.5)),
            Wave::Pulse => f32::from(past(0.75)),
            Wave::Ramp => ((t - 0.5) * 2.0).max(0.0),
        }
    }

    pub fn label(self) -> String {
        let wave = match self.wave {
            Wave::Square => "Square",
            Wave::Pulse => "Pulse",
            Wave::Ramp => "Ramp",
        };
        let inverted = if self.inverted { "Inv " } else { "" };
        match self.cycles {
            1 => format!("{inverted}{wave}"),
            cycles => format!("{inverted}{wave} x{cycles}"),
        }
    }
}

/// Generator settings of the OnBeat or the OffBeat half.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lane {
    pub bank_b: bool,
    /// Source line, `0..SOURCE_COUNT`.
    pub source: usize,
    /// 0 turns the lane off.
    pub velocity: f32,
    /// -1..1. 0 plays source lengths as they are, each end is a factor of four.
    pub length: f32,
    pub shape: Shape,
    /// -1..1 of the whole bank.
    pub amount: f32,
}

impl Lane {
    /// The source line used at `phase` (0..1) of the pattern.
    pub fn source_at(&self, phase: f32) -> usize {
        let offset = self.amount * (SOURCE_COUNT - 1) as f32 * self.shape.at(phase);
        (self.source as f32 + offset)
            .round()
            .clamp(0.0, (SOURCE_COUNT - 1) as f32) as usize
    }

    fn length_scale(&self) -> f32 {
        (self.length * 2.0).exp2()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub steps: usize,
    pub shift: i32,
    pub on: Lane,
    pub off: Lane,
    pub range: i32,
    pub minorness: i32,
}

impl Settings {
    pub fn lane(&self, beat: Beat) -> &Lane {
        match beat {
            Beat::On => &self.on,
            Beat::Off => &self.off,
        }
    }

    /// Where the unshifted step `step` lands in the pattern.
    fn shifted(&self, step: usize) -> usize {
        (step as i32 + self.shift).rem_euclid(self.steps as i32) as usize
    }

    /// The unshifted step shown at `position`. Edits are stored by this
    /// number, so they move along with Shift.
    pub fn unshifted(&self, position: usize) -> usize {
        (position as i32 - self.shift).rem_euclid(self.steps as i32) as usize
    }
}

/// Rhythm of one step set by hand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Hit {
    pub on: bool,
    /// The sound of this step goes on into the next.
    pub tie: bool,
    /// MIDI velocity, 1..=127.
    pub velocity: u8,
    /// Part of the step that sounds when not tied, in percent.
    pub gate: u8,
}

impl Hit {
    /// A note added by hand, as long as the lane's Note Length says.
    pub fn added(lane: &Lane) -> Self {
        let gate = (ADDED_NOTE_LENGTH * lane.length_scale()).clamp(MIN_GATE, 1.0);
        Self {
            on: true,
            tie: false,
            velocity: ADDED_NOTE_VELOCITY,
            gate: (gate * 100.0).round() as u8,
        }
    }
}

/// What Manual Rhythm and Manual Pitch hold. `None` leaves that half to the
/// generator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", from = "String")]
pub struct Edits {
    pub rhythm: Option<[Hit; MAX_STEPS]>,
    pub pitch: Option<[i8; MAX_STEPS]>,
}

const RHYTHM_TAG: &str = "R";
const PITCH_TAG: &str = "P";

/// `R` and five hex digits a step (flags, velocity, gate), `P` and two
/// (semitones above [`MIN_PITCH`]), separated by a space.
impl From<Edits> for String {
    fn from(edits: Edits) -> Self {
        use std::fmt::Write as _;
        let mut text = String::new();
        if let Some(rhythm) = edits.rhythm {
            text.push_str(RHYTHM_TAG);
            for hit in rhythm {
                let flags = hit.on as u8 | (hit.tie as u8) << 1;
                let _ = write!(text, "{flags:x}{:02x}{:02x}", hit.velocity, hit.gate);
            }
        }
        if let Some(pitch) = edits.pitch {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(PITCH_TAG);
            for semitones in pitch {
                let _ = write!(text, "{:02x}", i32::from(semitones) - MIN_PITCH);
            }
        }
        text
    }
}

/// Reads a project file, so anything malformed falls back to the generator.
impl From<String> for Edits {
    fn from(text: String) -> Self {
        let hex = |digits: &str| u8::from_str_radix(digits, 16).ok();
        let steps = |body: &str, width: usize| {
            (body.is_ascii() && body.len() == width * MAX_STEPS).then_some(())
        };
        let mut edits = Self::default();
        for part in text.split(' ') {
            if let Some(body) = part.strip_prefix(RHYTHM_TAG) {
                edits.rhythm = steps(body, 5).and_then(|()| {
                    let mut rhythm = [Hit::default(); MAX_STEPS];
                    for (step, hit) in rhythm.iter_mut().enumerate() {
                        let digits = &body[step * 5..step * 5 + 5];
                        let flags = hex(&digits[..1])?;
                        *hit = Hit {
                            on: flags & 1 != 0,
                            tie: flags & 2 != 0,
                            velocity: hex(&digits[1..3])?.clamp(1, 127),
                            gate: hex(&digits[3..])?.clamp(1, 100),
                        };
                    }
                    Some(rhythm)
                });
            } else if let Some(body) = part.strip_prefix(PITCH_TAG) {
                edits.pitch = steps(body, 2).and_then(|()| {
                    let mut pitch = [0i8; MAX_STEPS];
                    for (step, semitones) in pitch.iter_mut().enumerate() {
                        let value = i32::from(hex(&body[step * 2..step * 2 + 2])?) + MIN_PITCH;
                        *semitones = value.clamp(MIN_PITCH, MAX_PITCH) as i8;
                    }
                    Some(pitch)
                });
            }
        }
        edits
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub beat: Beat,
    pub on: bool,
    /// The sound of this step goes on into the next.
    pub tie: bool,
    /// 0..1.
    pub velocity: f32,
    /// Part of the step that sounds when not tied, 0..1.
    pub gate: f32,
    /// Semitones from the root note. Steps without a note keep the last pitch.
    pub pitch: i8,
}

impl Cell {
    const EMPTY: Self = Self {
        beat: Beat::On,
        on: false,
        tie: false,
        velocity: 0.0,
        gate: 1.0,
        pitch: 0,
    };
}

/// A pattern as it plays, with Shift applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    steps: usize,
    cells: [Cell; MAX_STEPS],
}

impl Line {
    pub fn cells(&self) -> &[Cell] {
        &self.cells[..self.steps]
    }

    pub fn resolve(settings: &Settings, edits: &Edits) -> Self {
        let settings = &Settings {
            steps: settings.steps.clamp(MIN_STEPS, MAX_STEPS),
            ..*settings
        };
        let steps = settings.steps;
        let mut cells = generate(settings);
        for (step, cell) in cells[..steps].iter_mut().enumerate() {
            if let Some(rhythm) = &edits.rhythm {
                let hit = rhythm[step];
                cell.on = hit.on;
                cell.tie = hit.tie;
                cell.velocity = f32::from(hit.velocity) / 127.0;
                cell.gate = f32::from(hit.gate) / 100.0;
            }
            if let Some(pitch) = &edits.pitch {
                cell.pitch = pitch[step];
            }
        }
        let mut line = Self {
            steps,
            cells: [Cell::EMPTY; MAX_STEPS],
        };
        for (step, cell) in cells[..steps].iter().enumerate() {
            line.cells[settings.shifted(step)] = *cell;
        }
        line
    }

    /// The rhythm as it plays now, for Manual Rhythm to start from. Steps
    /// past the end repeat the pattern, for when Steps is raised later.
    pub fn capture_rhythm(&self, settings: &Settings) -> [Hit; MAX_STEPS] {
        std::array::from_fn(|step| {
            let cell = self.cells[settings.shifted(step % self.steps)];
            if !cell.on && !cell.tie {
                return Hit {
                    velocity: ADDED_NOTE_VELOCITY,
                    gate: percent(cell.gate),
                    ..Hit::default()
                };
            }
            Hit {
                on: cell.on,
                tie: cell.tie,
                velocity: ((cell.velocity * 127.0).round() as u8).clamp(1, 127),
                gate: percent(cell.gate),
            }
        })
    }

    /// The pitches as they play now, for Manual Pitch to start from.
    pub fn capture_pitch(&self, settings: &Settings) -> [i8; MAX_STEPS] {
        std::array::from_fn(|step| self.cells[settings.shifted(step % self.steps)].pitch)
    }

    /// First and last position of the long note at `position`: tied steps
    /// that have the same pitch. Does not wrap around the pattern's end.
    pub fn long_note(&self, position: usize) -> (usize, usize) {
        let cells = self.cells();
        let joined = |left: usize| cells[left].tie && cells[left].pitch == cells[left + 1].pitch;
        let mut first = position;
        while first > 0 && joined(first - 1) {
            first -= 1;
        }
        let mut last = position;
        while last + 1 < cells.len() && joined(last) {
            last += 1;
        }
        (first, last)
    }
}

fn percent(gate: f32) -> u8 {
    ((gate * 100.0).round() as u8).clamp(1, 100)
}

fn generate(settings: &Settings) -> [Cell; MAX_STEPS] {
    let steps = settings.steps;
    let mut cells = [Cell::EMPTY; MAX_STEPS];
    let mut lengths = [0.0f32; MAX_STEPS];
    let mut last_note = None;
    for (step, cell) in cells[..steps].iter_mut().enumerate() {
        cell.beat = Beat::of_step(step);
        let lane = settings.lane(cell.beat);
        let source = lane.source_at(step as f32 / steps as f32);
        let note = sources::note(cell.beat, lane.bank_b, source, step);
        if !note.on || lane.velocity <= 0.0 {
            continue;
        }
        cell.on = true;
        cell.velocity = f32::from(note.velocity) / 127.0 * lane.velocity;
        cell.pitch = pitch(note.degree, settings.range, settings.minorness);
        lengths[step] = (f32::from(note.tenths) / 10.0 * lane.length_scale()).max(MIN_GATE);
        last_note = Some(step);
    }
    let Some(last_note) = last_note else {
        return cells;
    };

    // Walk back from the last note so each one knows where the next begins.
    let first_note = (0..steps).find(|&step| cells[step].on).unwrap_or(0);
    let mut next = first_note + steps;
    for step in (0..=last_note).rev() {
        if !cells[step].on {
            continue;
        }
        let room = next - step;
        next = step;
        let (tied, gate) = if lengths[step] > room as f32 {
            (room, 1.0)
        } else {
            let whole = (lengths[step].ceil() as usize).max(1) - 1;
            (whole, lengths[step] - whole as f32)
        };
        for held in step..step + tied {
            cells[held % steps].tie = true;
        }
        if tied < room {
            cells[(step + tied) % steps].gate = gate;
        }
    }

    let mut held = cells[last_note].pitch;
    for cell in &mut cells[..steps] {
        if cell.on {
            held = cell.pitch;
        } else {
            cell.pitch = held;
        }
    }
    cells
}

/// Semitones of a scale degree after Note Range and Minorness.
///
/// Note Range stretches in scale degrees, so at +1 an octave becomes an
/// octave and a third, and at +2 an octave and a fifth. The root stays put.
fn pitch(degree: i8, range: i32, minorness: i32) -> i8 {
    const MAJOR: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
    let stretch = (7 + 2 * range.clamp(-MAX_RANGE, MAX_RANGE)) as f32 / 7.0;
    let degree = (f32::from(degree) * stretch).round() as i32;
    let step = degree.rem_euclid(7);
    // Minorness at which each interval becomes minor.
    let minor_from = match step {
        6 => 1,
        2 => 2,
        5 => 3,
        1 => 4,
        _ => i32::MAX,
    };
    let flat = i32::from(minorness >= minor_from);
    let semitones = degree.div_euclid(7) * 12 + MAJOR[step as usize] - flat;
    semitones.clamp(MIN_PITCH, MAX_PITCH) as i8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(source: usize) -> Lane {
        Lane {
            bank_b: false,
            source,
            velocity: 1.0,
            length: 0.0,
            shape: Shape::from_index(0),
            amount: 0.0,
        }
    }

    fn settings() -> Settings {
        Settings {
            steps: 32,
            shift: 0,
            on: lane(25),
            off: lane(19),
            range: 0,
            minorness: 0,
        }
    }

    fn resolve(settings: &Settings) -> Line {
        Line::resolve(settings, &Edits::default())
    }

    fn sampled(index: i32) -> Vec<f32> {
        (0..16)
            .map(|step| Shape::from_index(index).at(step as f32 / 16.0))
            .collect()
    }

    #[test]
    fn variator_shapes_match_the_manual() {
        let on = |steps: std::ops::Range<usize>| -> Vec<f32> {
            (0..16)
                .map(|step| f32::from(steps.contains(&step)))
                .collect()
        };
        assert_eq!(sampled(0), on(8..16), "square: second half");
        assert_eq!(sampled(1), on(12..16), "pulse: last quarter");
        assert_eq!(sampled(9), on(0..8), "inverted square: first half");
        assert_eq!(sampled(10), on(0..4), "inverted pulse: first quarter");
        let ramp = sampled(2);
        assert!(ramp[..=8].iter().all(|&v| v == 0.0));
        assert!(ramp[8..].is_sorted_by(|a, b| a < b));
        let inverted = sampled(11);
        assert_eq!(inverted[0], 1.0);
        assert!(inverted[8..].iter().all(|&v| v == 0.0));
        let square_x4: Vec<f32> = (0..16).map(|s| f32::from(s % 4 >= 2)).collect();
        assert_eq!(sampled(6), square_x4);
        assert_eq!(Shape::from_index(17).label(), "Inv Ramp x4");
    }

    #[test]
    fn doubling_steps_and_cycles_keeps_the_first_half() {
        let mut short = settings();
        short.on.amount = 1.0;
        short.on.shape = Shape::from_index(3);
        let mut long = short;
        long.steps = 64;
        long.on.shape = Shape::from_index(6);
        assert_eq!(resolve(&short).cells(), &resolve(&long).cells()[..32]);
    }

    #[test]
    fn amount_makes_the_varied_part_busier_or_sparser() {
        let notes = |amount: f32| {
            let mut s = settings();
            s.off.velocity = 0.0;
            s.on.amount = amount;
            let line = resolve(&s);
            let count = |cells: &[Cell]| cells.iter().filter(|c| c.on).count();
            (count(&line.cells()[..16]), count(&line.cells()[16..]))
        };
        let (first, plain) = notes(0.0);
        let (first_up, up) = notes(1.0);
        let (first_down, down) = notes(-1.0);
        assert_eq!((first_up, first_down), (first, first));
        assert_eq!(up, 8);
        assert!(down < plain && plain < up);
    }

    #[test]
    fn minorness_forces_intervals_in_the_order_of_the_manual() {
        // Seventh, third, sixth, second.
        let intervals = |minorness| [6, 2, 5, 1].map(|degree| pitch(degree, 0, minorness));
        assert_eq!(intervals(0), [11, 4, 9, 2]);
        assert_eq!(intervals(1), [10, 4, 9, 2]);
        assert_eq!(intervals(2), [10, 3, 9, 2]);
        assert_eq!(intervals(3), [10, 3, 8, 2]);
        assert_eq!(intervals(4), [10, 3, 8, 1]);
        assert_eq!([0, 3, 4, 7].map(|d| pitch(d, 0, 4)), [0, 5, 7, 12]);
    }

    #[test]
    fn note_range_stretches_the_octave_and_leaves_the_root() {
        assert_eq!(pitch(7, 1, 0), 12 + 4);
        assert_eq!(pitch(7, 2, 0), 12 + 7);
        assert!(pitch(7, -1, 0) < 12);
        for range in -2..=2 {
            assert_eq!(pitch(0, range, 4), 0);
        }
    }

    #[test]
    fn velocity_at_zero_turns_a_lane_off() {
        let mut s = settings();
        s.off.velocity = 0.0;
        assert!(resolve(&s).cells().iter().all(|c| !c.on || c.beat == Beat::On));
        s.on.velocity = 0.0;
        assert!(resolve(&s).cells().iter().all(|c| !c.on && !c.tie));
    }

    #[test]
    fn note_length_runs_from_no_ties_to_all_tied() {
        let mut s = settings();
        s.on = lane(63);
        s.off = lane(63);
        s.on.length = -1.0;
        s.off.length = -1.0;
        assert!(resolve(&s).cells().iter().all(|c| c.on && !c.tie));
        s.on.length = 1.0;
        s.off.length = 1.0;
        assert!(resolve(&s).cells().iter().all(|c| c.on && c.tie));
    }

    #[test]
    fn shift_rotates_the_pattern_and_its_edits() {
        let base = resolve(&settings());
        let mut s = settings();
        s.shift = -3;
        let shifted = resolve(&s);
        assert_eq!(shifted.cells()[0], base.cells()[3]);
        assert_eq!(shifted.cells()[31], base.cells()[2]);
        assert_eq!(s.unshifted(0), 3);
    }

    #[test]
    fn capturing_changes_nothing_that_is_heard() {
        for shift in [0, 5, -7] {
            let mut s = settings();
            s.shift = shift;
            s.on.amount = 0.6;
            let line = resolve(&s);
            let edits = Edits {
                rhythm: Some(line.capture_rhythm(&s)),
                pitch: Some(line.capture_pitch(&s)),
            };
            // Generator changes no longer matter.
            let mut other = s;
            other.on = lane(2);
            other.off = lane(60);
            other.range = 2;
            for (a, b) in Line::resolve(&other, &edits).cells().iter().zip(line.cells()) {
                assert_eq!((a.on, a.tie, a.pitch, a.beat), (b.on, b.tie, b.pitch, b.beat));
                assert!(!b.on || (a.velocity - b.velocity).abs() < 0.01);
                assert!((a.gate - b.gate).abs() < 0.01);
            }
        }
    }

    #[test]
    fn edits_roundtrip_and_reject_damage() {
        let line = resolve(&settings());
        let edits = Edits {
            rhythm: Some(line.capture_rhythm(&settings())),
            pitch: Some(line.capture_pitch(&settings())),
        };
        for edits in [
            Edits::default(),
            edits,
            Edits {
                rhythm: None,
                ..edits
            },
            Edits {
                pitch: None,
                ..edits
            },
        ] {
            assert_eq!(Edits::from(String::from(edits)), edits);
        }
        for damaged in ["R", "R12", "Pzz", "Ré", "?", &"Rg".repeat(160)] {
            assert_eq!(Edits::from(damaged.to_string()), Edits::default());
        }
    }

    #[test]
    fn long_note_spans_tied_steps_of_one_pitch() {
        let mut rhythm = [Hit::default(); MAX_STEPS];
        for hit in &mut rhythm[4..7] {
            *hit = Hit {
                on: true,
                tie: true,
                velocity: 100,
                gate: 50,
            };
        }
        let mut pitch = [0i8; MAX_STEPS];
        pitch[7] = 5;
        let edits = Edits {
            rhythm: Some(rhythm),
            pitch: Some(pitch),
        };
        let line = Line::resolve(&settings(), &edits);
        assert_eq!(line.long_note(5), (4, 6));
        assert_eq!(line.long_note(7), (7, 7));
    }
}
