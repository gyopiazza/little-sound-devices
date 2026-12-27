//! The built-in source basslines: two banks of 64 OnBeat and 64 OffBeat lines.
//!
//! A line is two bars of sixteenths. OnBeat lines only have notes on the even
//! steps and OffBeat lines only on the odd ones, so any pair fits together.
//! Lines are ordered by density: the first has a single note and the last
//! fills every step it may use.
//!
//! The book is built at compile time from phrase and accent tables, so
//! reading it on the audio thread is a plain lookup.

/// Lines per bank.
pub const SOURCE_COUNT: usize = 64;
/// Steps before a source line repeats.
pub const SOURCE_STEPS: usize = 32;
const SLOTS: usize = SOURCE_STEPS / 2;
const BAR: usize = SLOTS / 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beat {
    On,
    Off,
}

impl Beat {
    /// Which lane the source step `step` belongs to.
    pub const fn of_step(step: usize) -> Self {
        if step.is_multiple_of(2) {
            Self::On
        } else {
            Self::Off
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceNote {
    pub on: bool,
    /// Scale degree above the root: 7 is an octave, -3 the fifth below.
    pub degree: i8,
    /// MIDI velocity before the lane's Velocity knob.
    pub velocity: u8,
    /// Length in tenths of a step before the lane's Note Length knob.
    pub tenths: u8,
}

const SILENT: SourceNote = SourceNote {
    on: false,
    degree: 0,
    velocity: 0,
    tenths: 0,
};

type Line = [SourceNote; SLOTS];
type Bank = [Line; SOURCE_COUNT];

/// The note of source line `index` at `step`.
pub fn note(beat: Beat, bank_b: bool, index: usize, step: usize) -> SourceNote {
    let bank = &BOOK[beat as usize][bank_b as usize];
    bank[index.min(SOURCE_COUNT - 1)][(step % SOURCE_STEPS) / 2]
}

static BOOK: [[Bank; 2]; 2] = [
    [build_bank(Beat::On, false), build_bank(Beat::On, true)],
    [build_bank(Beat::Off, false), build_bank(Beat::Off, true)],
];

/// How early each eighth of the bar gets a note as lines get denser.
/// Bank A is four-to-the-floor, bank B leans on a 3-3-2 pulse.
const ON_PULL: [[u32; BAR]; 2] = [
    [200, 60, 100, 75, 150, 55, 95, 85],
    [200, 50, 70, 140, 90, 60, 150, 70],
];
const OFF_PULL: [[u32; BAR]; 2] = [
    [30, 110, 60, 95, 45, 120, 70, 100],
    [90, 60, 110, 50, 80, 100, 40, 120],
];

/// One-bar phrases in scale degrees. The first three stay on roots and octaves.
const ON_PHRASES: [[i8; BAR]; 16] = [
    [0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 7, 0, 0, 0, 7, 0],
    [0, 7, 0, 7, 0, 7, 0, 7],
    [0, 0, 2, 0, 3, 0, 4, 3],
    [0, 0, 0, 0, -1, -1, -3, -1],
    [0, 4, 7, 4, 0, 4, 6, 4],
    [0, 2, 4, 6, 7, 6, 4, 2],
    [0, 0, 3, 4, 0, 0, 6, 4],
    [0, 0, -3, 0, 0, 2, 3, 2],
    [7, 0, 6, 0, 4, 0, 2, 0],
    [0, 1, 2, 0, 4, 2, 1, 0],
    [0, 0, 5, 0, 4, 0, 2, 1],
    [0, 7, 6, 7, 0, 4, 3, 2],
    [0, 3, 0, 6, 0, 3, 7, 6],
    [0, -3, -1, 0, 2, 0, -1, -3],
    [0, 0, 9, 7, 0, 0, 8, 7],
];
const OFF_PHRASES: [[i8; BAR]; 16] = [
    [0, 0, 0, 0, 0, 0, 0, 0],
    [0, 7, 0, 0, 0, 7, 0, 7],
    [7, 0, 7, 0, 7, 0, 7, 0],
    [0, 2, 0, 3, 0, 4, 0, 6],
    [0, -1, 0, 0, 0, -3, 0, -1],
    [4, 7, 4, 2, 4, 7, 6, 4],
    [0, 0, 4, 0, 0, 0, 6, 7],
    [2, 0, 3, 0, 4, 0, 3, 0],
    [0, 6, 0, 4, 0, 3, 0, 2],
    [7, 7, 6, 6, 4, 4, 2, 2],
    [0, 1, 0, 2, 0, 1, 0, -1],
    [0, 5, 0, 4, 0, 5, 0, 7],
    [3, 0, 0, 6, 3, 0, 0, 7],
    [0, 9, 0, 7, 0, 8, 0, 6],
    [-3, 0, -1, 0, -3, 0, 2, 0],
    [0, 0, 2, 2, 3, 3, 4, 6],
];

const ON_TOUCH: [u8; 4] = [104, 88, 112, 72];
const OFF_TOUCH: [u8; 4] = [80, 92, 66, 114];

/// Note lengths in tenths of a step. Past 10 a note reaches into the next
/// step, and ties to it if there is a note there.
const LENGTHS: [[u8; 16]; 2] = [
    [6, 6, 6, 6, 6, 6, 6, 6, 6, 8, 8, 8, 12, 12, 16, 22],
    [5, 5, 5, 5, 5, 5, 7, 7, 7, 9, 12, 12, 12, 16, 16, 24],
];

const fn build_bank(beat: Beat, bank_b: bool) -> Bank {
    let mut bank = [[SILENT; SLOTS]; SOURCE_COUNT];
    let mut index = 0;
    while index < SOURCE_COUNT {
        bank[index] = build_line(beat, bank_b, index);
        index += 1;
    }
    bank
}

const fn build_line(beat: Beat, bank_b: bool, index: usize) -> Line {
    let bank = bank_b as usize;
    let seed = (beat as u32) << 16 | (bank as u32) << 12 | index as u32;
    let (pull, phrases, touch) = match beat {
        Beat::On => (&ON_PULL[bank], &ON_PHRASES, &ON_TOUCH),
        Beat::Off => (&OFF_PULL[bank], &OFF_PHRASES, &OFF_TOUCH),
    };

    // Both bars share a groove. The second leans a little behind and may vary.
    let mut weights = [0u32; SLOTS];
    let mut slot = 0;
    while slot < SLOTS {
        let place = slot % BAR;
        let groove = scramble(seed ^ (place as u32) << 20) % 90;
        weights[slot] = if slot < BAR {
            pull[place] + groove + 12
        } else {
            pull[place] + groove + scramble(seed ^ (slot as u32) << 24) % 24
        };
        slot += 1;
    }
    if let Beat::On = beat {
        weights[0] += 1_000;
    }

    let count = 1 + index * (SLOTS - 1) / (SOURCE_COUNT - 1);
    let mut phrase = scramble(seed ^ 0x5EED) as usize % phrases.len();
    if index < 6 || index.is_multiple_of(4) {
        phrase %= 3;
    }
    let answer = if phrase < 3 {
        phrase
    } else {
        3 + scramble(seed ^ 0xA175) as usize % (phrases.len() - 3)
    };

    let mut line = [SILENT; SLOTS];
    slot = 0;
    while slot < SLOTS {
        if rank(&weights, slot) < count {
            let place = slot % BAR;
            let dice = scramble(seed ^ (slot as u32 + 1) << 8 ^ 0x000D_1CE0);
            // The second bar answers in its last half.
            let from = if slot >= BAR + BAR / 2 { answer } else { phrase };
            let mut tenths = LENGTHS[bank][(dice % 16) as usize];
            if index < 16 {
                tenths += 5;
            }
            let downbeat = matches!(beat, Beat::On) && place % 4 == 0;
            line[slot] = SourceNote {
                on: true,
                degree: phrases[from][place],
                velocity: if downbeat {
                    118
                } else {
                    touch[(dice >> 8) as usize % touch.len()]
                },
                tenths,
            };
        }
        slot += 1;
    }
    line
}

/// How many slots go before `slot` when they are taken heaviest first.
const fn rank(weights: &[u32; SLOTS], slot: usize) -> usize {
    let mut ahead = 0;
    let mut other = 0;
    while other < SLOTS {
        if weights[other] > weights[slot] || (weights[other] == weights[slot] && other < slot) {
            ahead += 1;
        }
        other += 1;
    }
    ahead
}

const fn scramble(value: u32) -> u32 {
    let mut x = value.wrapping_add(0x9E37_79B9);
    x = (x ^ x >> 16).wrapping_mul(0x7FEB_352D);
    x = (x ^ x >> 15).wrapping_mul(0x846C_A68B);
    x ^ x >> 16
}

#[cfg(test)]
mod tests {
    use super::*;

    const BANKS: [(Beat, bool); 4] = [
        (Beat::On, false),
        (Beat::On, true),
        (Beat::Off, false),
        (Beat::Off, true),
    ];

    fn line(beat: Beat, bank: bool, index: usize) -> Vec<SourceNote> {
        (0..SOURCE_STEPS)
            .step_by(2)
            .map(|step| note(beat, bank, index, step))
            .collect()
    }

    #[test]
    fn lines_get_denser_from_one_note_to_every_step() {
        for (beat, bank) in BANKS {
            let counts: Vec<usize> = (0..SOURCE_COUNT)
                .map(|index| line(beat, bank, index).iter().filter(|n| n.on).count())
                .collect();
            assert_eq!(counts[0], 1);
            assert_eq!(counts[SOURCE_COUNT - 1], SLOTS);
            assert!(counts.is_sorted(), "{beat:?} {bank}: {counts:?}");
        }
    }

    #[test]
    fn all_256_lines_differ() {
        let mut seen = Vec::new();
        for (beat, bank) in BANKS {
            for index in 0..SOURCE_COUNT {
                let line = line(beat, bank, index);
                assert!(!seen.contains(&line), "{beat:?} {bank} {index} repeats");
                seen.push(line);
            }
        }
    }

    #[test]
    fn every_onbeat_line_starts_on_the_first_step() {
        for bank in [false, true] {
            for index in 0..SOURCE_COUNT {
                assert!(note(Beat::On, bank, index, 0).on);
            }
        }
    }
}
