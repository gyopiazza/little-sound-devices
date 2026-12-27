//! Allocation-free, sample-accurate player for a resolved [`Line`].

use crate::line::Line;

const MAX_HELD: usize = 32;
/// Slack when comparing beats, far below one sample at any tempo.
const EPSILON: f64 = 1e-7;
/// A step entered later than this part of its length waits for the next one,
/// so a key played slightly behind the beat still gets its note.
const LATE: f64 = 0.25;
/// Key velocity that leaves pattern velocities as they are.
const NEUTRAL_VELOCITY: f32 = 100.0 / 127.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Runs with the host transport.
    Seq,
    /// Runs with the host transport, heard only while keys are held.
    SeqKey,
    /// Runs from the first step while keys are held.
    Key,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Seq, Self::SeqKey, Self::Key];

    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::SeqKey,
            2 => Self::Key,
            _ => Self::Seq,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Seq => "Seq",
            Self::SeqKey => "Seq+Key",
            Self::Key => "Key",
        }
    }
}

/// Label and length in quarter notes, slowest first.
pub const RATES: [(&str, f64); 11] = [
    ("1/1", 4.0),
    ("1/2", 2.0),
    ("1/4", 1.0),
    ("3/16", 0.75),
    ("1/4T", 2.0 / 3.0),
    ("1/8", 0.5),
    ("1/8T", 1.0 / 3.0),
    ("1/16", 0.25),
    ("1/16T", 1.0 / 6.0),
    ("1/32", 0.125),
    ("1/64", 0.0625),
];
pub const DEFAULT_RATE: i32 = 7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub enabled: bool,
    pub mode: Mode,
    pub midi_pitch: bool,
    pub midi_velocity: bool,
    pub octave: i32,
    pub root: u8,
    pub step_beats: f64,
    /// Part of a pair of steps that the first one takes, 0.5..=0.75.
    pub shuffle: f64,
}

impl Config {
    /// Keys that control nothing are passed on, to play along with the pattern.
    fn passes_keys(&self) -> bool {
        !self.enabled || (self.mode == Mode::Seq && !self.midi_pitch && !self.midi_velocity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiNote {
    pub timing: u32,
    pub channel: u8,
    pub key: u8,
    pub velocity: f32,
    pub on: bool,
}

/// Host transport at the start of a block.
#[derive(Clone, Copy, Debug)]
pub struct Transport {
    pub bpm: f64,
    pub playing: bool,
    pub beats: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Step {
    index: i64,
    start: f64,
    length: f64,
}

impl Step {
    fn at(beats: f64, step_beats: f64, shuffle: f64) -> Self {
        let pair_beats = step_beats * 2.0;
        let pair = (beats / pair_beats).floor();
        let start = pair * pair_beats;
        let first = pair_beats * shuffle.clamp(0.5, 0.75);
        if beats - start < first {
            Self {
                index: pair as i64 * 2,
                start,
                length: first,
            }
        } else {
            Self {
                index: pair as i64 * 2 + 1,
                start: start + first,
                length: pair_beats - first,
            }
        }
    }

    fn contains(&self, beats: f64) -> bool {
        beats >= self.start && beats < self.start + self.length
    }

    fn is_late(&self, beats: f64) -> bool {
        beats - self.start > self.length * LATE
    }
}

pub struct Engine {
    sample_rate: f64,
    held: [u8; MAX_HELD],
    held_len: usize,
    /// Keys passed on, by channel. Their note-offs follow whatever changes meanwhile.
    passed: [u128; 16],
    /// Root played with MIDI Pitch. Stays after the key is released, until Run stops.
    played_root: Option<u8>,
    played_velocity: Option<f32>,
    running: bool,
    /// Run was pressed, rather than started by the host or a key.
    manual: bool,
    was_playing: bool,
    was_enabled: bool,
    was_mode: Mode,
    /// Beats since Run when not following the host's position.
    free_beats: f64,
    step: Option<Step>,
    position: Option<usize>,
    /// Try the current step again because a key just opened the gate.
    retry: bool,
    sounding: Option<u8>,
    /// The sounding note is tied into the next step.
    tied: bool,
    off_at: Option<f64>,
}

impl Engine {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: f64::from(sample_rate.max(1.0)),
            held: [0; MAX_HELD],
            held_len: 0,
            passed: [0; 16],
            played_root: None,
            played_velocity: None,
            running: false,
            manual: false,
            was_playing: false,
            was_enabled: true,
            was_mode: Mode::Seq,
            free_beats: 0.0,
            step: None,
            position: None,
            retry: false,
            sounding: None,
            tied: false,
            off_at: None,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = f64::from(sample_rate.max(1.0));
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.sample_rate as f32);
    }

    /// The Run button.
    pub fn toggle_run(&mut self) {
        self.manual = !self.running;
        self.running = self.manual;
        self.rewind();
    }

    pub fn release_keys(&mut self) {
        self.held_len = 0;
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn position(&self) -> Option<usize> {
        self.position.filter(|_| self.running)
    }

    pub fn sounding(&self) -> Option<u8> {
        self.sounding
    }

    /// The root note set from the keyboard, if any.
    pub fn played_root(&self) -> Option<u8> {
        self.played_root
    }

    /// `inputs` must be sorted by timing.
    pub fn process(
        &mut self,
        frames: usize,
        transport: Transport,
        config: &Config,
        line: &Line,
        inputs: &[MidiNote],
        mut emit: impl FnMut(MidiNote),
    ) {
        self.follow(transport.playing, config);
        if !self.running {
            self.stop_note(0, &mut emit);
        }

        let beats_per_sample = transport.bpm.clamp(20.0, 999.0) / (60.0 * self.sample_rate);
        // Key mode starts the pattern at the key, so it never follows the host's position.
        let host_beats = transport
            .beats
            .filter(|_| transport.playing && config.mode != Mode::Key);

        let mut inputs = inputs.iter().copied().peekable();
        for sample in 0..frames {
            while let Some(input) = inputs.next_if(|input| input.timing as usize <= sample) {
                self.key(input, config, &mut emit);
            }
            if !self.running {
                if inputs.peek().is_none() {
                    return;
                }
                continue;
            }
            let beats = match host_beats {
                Some(start) => start + sample as f64 * beats_per_sample,
                None => self.free_beats,
            };
            self.advance(beats + EPSILON, sample as u32, config, line, &mut emit);
            self.free_beats += beats_per_sample;
        }
        for input in inputs {
            self.key(input, config, &mut emit);
        }
    }

    /// Start or stop with the host, and when the mode or On changes.
    fn follow(&mut self, playing: bool, config: &Config) {
        let host_edge = playing != self.was_playing && config.mode != Mode::Key;
        let setup_edge = config.mode != self.was_mode || config.enabled != self.was_enabled;
        self.was_playing = playing;
        self.was_mode = config.mode;
        self.was_enabled = config.enabled;

        if !config.midi_pitch {
            self.played_root = None;
        }
        if !config.midi_velocity {
            self.played_velocity = None;
        }
        if !config.enabled {
            self.manual = false;
            self.set_running(false);
        } else if host_edge || (setup_edge && !self.manual) {
            self.manual = false;
            self.set_running(match config.mode {
                Mode::Key => self.held_len > 0,
                Mode::Seq | Mode::SeqKey => playing,
            });
        }
    }

    fn set_running(&mut self, running: bool) {
        if running == self.running {
            return;
        }
        self.running = running;
        self.rewind();
    }

    fn rewind(&mut self) {
        self.free_beats = 0.0;
        self.step = None;
        self.position = None;
        self.tied = false;
        self.retry = false;
        if !self.running && self.held_len == 0 {
            self.played_root = None;
            self.played_velocity = None;
        }
    }

    fn key(&mut self, input: MidiNote, config: &Config, emit: &mut impl FnMut(MidiNote)) {
        let passed = &mut self.passed[usize::from(input.channel & 15)];
        let bit = 1u128 << (input.key & 127);
        let had_keys = self.held_len > 0;
        self.lift(input.key);

        if input.on {
            if self.held_len == MAX_HELD {
                self.held.copy_within(1.., 0);
                self.held_len -= 1;
            }
            self.held[self.held_len] = input.key;
            self.held_len += 1;
            if config.passes_keys() {
                *passed |= bit;
                emit(input);
            }
            if config.midi_pitch {
                self.played_root = Some(input.key);
            }
            if config.midi_velocity {
                self.played_velocity = Some(input.velocity);
            }
            if config.enabled && !had_keys {
                match config.mode {
                    Mode::Key => {
                        self.stop_note(input.timing, emit);
                        self.manual = false;
                        self.running = true;
                        self.rewind();
                    }
                    Mode::SeqKey => self.retry = true,
                    Mode::Seq => {}
                }
            }
            return;
        }

        if *passed & bit != 0 {
            *passed &= !bit;
            emit(input);
        }
        if self.held_len > 0 {
            if config.midi_pitch {
                self.played_root = Some(self.held[self.held_len - 1]);
            }
        } else if config.mode == Mode::Key && had_keys && !self.manual {
            self.stop_note(input.timing, emit);
            self.set_running(false);
        } else if !self.running {
            self.played_root = None;
            self.played_velocity = None;
        }
    }

    fn lift(&mut self, key: u8) {
        if let Some(at) = self.held[..self.held_len].iter().position(|&k| k == key) {
            self.held.copy_within(at + 1..self.held_len, at);
            self.held_len -= 1;
        }
    }

    fn advance(
        &mut self,
        beats: f64,
        timing: u32,
        config: &Config,
        line: &Line,
        emit: &mut impl FnMut(MidiNote),
    ) {
        if self.off_at.is_some_and(|off| beats >= off) {
            self.stop_note(timing, emit);
        }
        let audible = self.manual || config.mode != Mode::SeqKey || self.held_len > 0;
        if !audible {
            self.stop_note(timing, emit);
        }

        let retry = std::mem::take(&mut self.retry);
        if let Some(step) = self.step.filter(|step| step.contains(beats)) {
            if retry && !step.is_late(beats) {
                self.enter(step, timing, config, line, emit);
            }
            return;
        }
        let step = Step::at(beats, config.step_beats, config.shuffle);
        let last = self.step.map(|step| step.index);
        if last == Some(step.index) {
            // Rounding at the very edge of the step.
            return;
        }
        self.step = Some(step);
        if last != Some(step.index - 1) {
            // Started, or the host jumped.
            self.stop_note(timing, emit);
            if step.is_late(beats) {
                self.position = Some(position(step, line));
                return;
            }
        }
        if audible {
            self.enter(step, timing, config, line, emit);
        } else {
            self.position = Some(position(step, line));
        }
    }

    fn enter(
        &mut self,
        step: Step,
        timing: u32,
        config: &Config,
        line: &Line,
        emit: &mut impl FnMut(MidiNote),
    ) {
        let position = position(step, line);
        self.position = Some(position);
        let cell = line.cells()[position];
        let tied = std::mem::take(&mut self.tied) && self.sounding.is_some();

        if cell.on {
            let root = self.played_root.unwrap_or(config.root);
            let key = (i32::from(root) + config.octave * 12 + i32::from(cell.pitch))
                .clamp(0, 127) as u8;
            // Tied to the same pitch is one longer note.
            if !(tied && self.sounding == Some(key)) {
                // Tied to another pitch overlaps, so a legato synth slides.
                let sliding_from = if tied { self.sounding.take() } else { None };
                self.stop_note(timing, emit);
                let scale = self
                    .played_velocity
                    .map_or(1.0, |played| played / NEUTRAL_VELOCITY);
                emit(MidiNote {
                    timing,
                    channel: 0,
                    key,
                    velocity: (cell.velocity * scale).clamp(1.0 / 127.0, 1.0),
                    on: true,
                });
                if let Some(old) = sliding_from {
                    emit(note_off(timing, old));
                }
                self.sounding = Some(key);
            }
        } else if !tied {
            self.stop_note(timing, emit);
        }

        if self.sounding.is_some() {
            self.tied = cell.tie;
            self.off_at =
                (!cell.tie).then_some(step.start + step.length * f64::from(cell.gate));
        }
    }

    fn stop_note(&mut self, timing: u32, emit: &mut impl FnMut(MidiNote)) {
        if let Some(key) = self.sounding.take() {
            emit(note_off(timing, key));
        }
        self.tied = false;
        self.off_at = None;
    }
}

fn position(step: Step, line: &Line) -> usize {
    step.index.rem_euclid(line.cells().len() as i64) as usize
}

fn note_off(timing: u32, key: u8) -> MidiNote {
    MidiNote {
        timing,
        channel: 0,
        key,
        velocity: 0.0,
        on: false,
    }
}

/// Write a MIDI note name (`C4` is 60) into `out` without allocating.
pub fn write_note_name(key: u8, out: &mut String) {
    use std::fmt::Write as _;
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    out.clear();
    let _ = write!(
        out,
        "{}{}",
        NAMES[usize::from(key % 12)],
        i32::from(key / 12) - 1
    );
}

pub fn note_name(key: u8) -> String {
    let mut name = String::new();
    write_note_name(key, &mut name);
    name
}

/// Reads `C#2`, `Db2`, or a key number.
pub fn parse_note(text: &str) -> Option<i32> {
    let text = text.trim();
    if let Ok(key) = text.parse::<i32>() {
        return Some(key);
    }
    let mut chars = text.chars();
    let natural = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (accidental, octave) = if let Some(octave) = rest.strip_prefix('#') {
        (1, octave)
    } else if let Some(octave) = rest.strip_prefix('b') {
        (-1, octave)
    } else {
        (0, rest)
    };
    Some((octave.parse::<i32>().ok()?.checked_add(1)?).checked_mul(12)? + natural + accidental)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::line::{Edits, Hit, Lane, MAX_STEPS, Settings, Shape};

    const RATE: f32 = 48_000.0;
    /// Samples in a 1/16 step at 120 BPM and 48 kHz.
    const STEP: u32 = 6_000;

    fn config(mode: Mode) -> Config {
        Config {
            enabled: true,
            mode,
            midi_pitch: false,
            midi_velocity: false,
            octave: 0,
            root: 36,
            step_beats: 0.25,
            shuffle: 0.5,
        }
    }

    fn hit(tie: bool) -> Hit {
        Hit {
            on: true,
            tie,
            velocity: 127,
            gate: 50,
        }
    }

    /// A 16-step line from `(position, hit, pitch)`.
    fn line(notes: &[(usize, Hit, i8)]) -> Line {
        let lane = Lane {
            bank_b: false,
            source: 0,
            velocity: 0.0,
            length: 0.0,
            shape: Shape::from_index(0),
            amount: 0.0,
        };
        let mut rhythm = [Hit {
            gate: 50,
            velocity: 100,
            ..Hit::default()
        }; MAX_STEPS];
        let mut pitch = [0; MAX_STEPS];
        for &(step, hit, semitones) in notes {
            rhythm[step] = hit;
            pitch[step] = semitones;
        }
        Line::resolve(
            &Settings {
                steps: 16,
                shift: 0,
                on: lane,
                off: lane,
                range: 0,
                minorness: 0,
            },
            &Edits {
                rhythm: Some(rhythm),
                pitch: Some(pitch),
            },
        )
    }

    fn press(timing: u32, key: u8) -> MidiNote {
        MidiNote {
            timing,
            channel: 2,
            key,
            velocity: NEUTRAL_VELOCITY,
            on: true,
        }
    }

    fn release(timing: u32, key: u8) -> MidiNote {
        MidiNote {
            on: false,
            velocity: 0.0,
            ..press(timing, key)
        }
    }

    const STOPPED: Transport = Transport {
        bpm: 120.0,
        playing: false,
        beats: None,
    };

    struct Rig {
        engine: Engine,
        config: Config,
        line: Line,
        now: u32,
    }

    impl Rig {
        fn new(mode: Mode, notes: &[(usize, Hit, i8)]) -> Self {
            Self {
                engine: Engine::new(RATE),
                config: config(mode),
                line: line(notes),
                now: 0,
            }
        }

        /// Runs in uneven blocks and returns `(sample, key, on)`. `inputs`
        /// are timed from the start of the call.
        fn run(&mut self, samples: u32, host: Option<f64>, inputs: &[MidiNote]) -> Vec<(u32, u8, bool)> {
            let mut out = Vec::new();
            let mut done = 0;
            while done < samples {
                let frames = 509.min(samples - done);
                let block: Vec<MidiNote> = inputs
                    .iter()
                    .filter(|i| (done..done + frames).contains(&i.timing))
                    .map(|i| MidiNote {
                        timing: i.timing - done,
                        ..*i
                    })
                    .collect();
                let transport = match host {
                    Some(start) => Transport {
                        bpm: 120.0,
                        playing: true,
                        beats: Some(start + f64::from(done) / 24_000.0),
                    },
                    None => STOPPED,
                };
                let base = self.now + done;
                self.engine.process(
                    frames as usize,
                    transport,
                    &self.config,
                    &self.line,
                    &block,
                    |note| out.push((base + note.timing, note.key, note.on)),
                );
                done += frames;
            }
            self.now += samples;
            out
        }
    }

    #[test]
    fn seq_follows_the_host_position_and_stops_with_it() {
        let mut rig = Rig::new(Mode::Seq, &[(0, hit(false), 0), (2, hit(false), 7)]);
        assert!(rig.run(STEP, None, &[]).is_empty());
        rig.now = 0;
        // Bar 5 of the song is step 0 again.
        let out = rig.run(STEP * 3 - 4_000, Some(16.0), &[]);
        assert_eq!(
            out,
            [
                (0, 36, true),
                (3_000, 36, false),
                (STEP * 2, 43, true)
            ]
        );
        let stopped = rig.run(100, None, &[]);
        assert_eq!(stopped, [(STEP * 3 - 4_000, 43, false)]);
        assert!(!rig.engine.running());
    }

    #[test]
    fn starting_mid_step_waits_for_the_next_one() {
        let mut rig = Rig::new(Mode::Seq, &[(0, hit(false), 0), (1, hit(false), 5)]);
        let out = rig.run(STEP, Some(0.125), &[]);
        assert_eq!(out[0], (STEP / 2, 41, true));
    }

    #[test]
    fn a_host_loop_ends_the_note_and_starts_over() {
        let mut rig = Rig::new(Mode::Seq, &[(0, hit(false), 0), (3, hit(true), 5)]);
        let before = rig.run(STEP + 1_000, Some(0.75), &[]);
        assert_eq!(before, [(0, 41, true)]);
        let after = rig.run(1_000, Some(0.0), &[]);
        assert_eq!(after, [(7_000, 41, false), (7_000, 36, true)]);
    }

    #[test]
    fn ties_join_equal_pitches_and_slide_between_others() {
        let mut rig = Rig::new(
            Mode::Seq,
            &[(0, hit(true), 0), (1, hit(true), 0), (2, hit(false), 3)],
        );
        rig.engine.toggle_run();
        let out = rig.run(STEP * 4, None, &[]);
        assert_eq!(
            out,
            [
                (0, 36, true),
                (STEP * 2, 39, true),
                (STEP * 2, 36, false),
                (STEP * 2 + 3_000, 39, false),
            ]
        );
    }

    #[test]
    fn a_tie_carries_a_note_through_empty_steps() {
        let mut rig = Rig::new(Mode::Seq, &[(0, hit(true), 0)]);
        rig.engine.toggle_run();
        let out = rig.run(STEP * 3, None, &[]);
        assert_eq!(out, [(0, 36, true), (STEP + 3_000, 36, false)]);
    }

    #[test]
    fn a_tie_wraps_around_the_end_of_the_pattern() {
        let mut rig = Rig::new(Mode::Seq, &[(0, hit(false), 0), (15, hit(true), 0)]);
        let out = rig.run(STEP * 2, Some(3.75), &[]);
        assert_eq!(out, [(0, 36, true), (STEP + 3_000, 36, false)]);
    }

    #[test]
    fn key_mode_starts_from_the_first_step_at_the_key() {
        let mut rig = Rig::new(Mode::Key, &[(0, hit(false), 0), (1, hit(true), 5)]);
        // The host plays, off the grid. Key mode does not care.
        let out = rig.run(
            STEP * 2,
            Some(0.4),
            &[press(1_234, 60), release(1_234 + STEP + 100, 60)],
        );
        assert_eq!(
            out,
            [
                (1_234, 36, true),
                (4_234, 36, false),
                (1_234 + STEP, 41, true),
                (1_234 + STEP + 100, 41, false),
            ]
        );
        assert!(!rig.engine.running());
    }

    #[test]
    fn seq_key_is_silent_until_a_key_and_forgives_a_late_one() {
        let mut rig = Rig::new(Mode::SeqKey, &[(0, hit(false), 0), (1, hit(false), 0)]);
        assert!(rig.run(STEP, Some(0.0), &[]).is_empty());
        rig.now = 0;
        let late = rig.run(2_000, Some(0.25), &[press(1_000, 60)]);
        assert_eq!(late, [(1_000, 36, true)]);
        let released = rig.run(500, Some(0.25 + 2_000.0 / 24_000.0), &[release(100, 60)]);
        assert_eq!(released, [(2_100, 36, false)]);
        // Run auditions without keys.
        rig.engine.toggle_run();
        rig.engine.toggle_run();
        assert_eq!(rig.run(10, Some(0.0), &[]).len(), 1);
    }

    #[test]
    fn midi_pitch_moves_the_root_until_playback_stops() {
        let mut rig = Rig::new(Mode::Seq, &[(1, hit(false), 7), (2, hit(false), 7)]);
        rig.config.midi_pitch = true;
        let out = rig.run(STEP * 3, Some(0.0), &[press(10, 40), release(STEP + 10, 40)]);
        let on: Vec<u8> = out.iter().filter(|e| e.2).map(|e| e.1).collect();
        assert_eq!(on, [47, 47]);
        assert_eq!(rig.engine.played_root(), Some(40));
        rig.run(10, None, &[]);
        assert_eq!(rig.engine.played_root(), None);
    }

    #[test]
    fn midi_velocity_scales_both_ways() {
        let velocity_for = |played: f32| {
            let mut soft = hit(false);
            soft.velocity = 64;
            let mut rig = Rig::new(Mode::Key, &[(0, soft, 0)]);
            rig.config.midi_velocity = true;
            let mut velocity = 0.0;
            let input = MidiNote {
                velocity: played,
                ..press(0, 60)
            };
            rig.engine
                .process(8, STOPPED, &rig.config, &rig.line, &[input], |note| {
                    velocity = note.velocity;
                });
            velocity
        };
        let plain = velocity_for(NEUTRAL_VELOCITY);
        assert!((plain - 64.0 / 127.0).abs() < 1e-6);
        assert!(velocity_for(0.3) < plain && velocity_for(1.0) > plain);
    }

    #[test]
    fn unused_keys_pass_through_and_never_stick() {
        let mut rig = Rig::new(Mode::Seq, &[]);
        assert_eq!(rig.run(10, None, &[press(3, 60)]), [(3, 60, true)]);
        // The key was passed on, so its release is too, even in Key mode.
        rig.config.mode = Mode::Key;
        let out = rig.run(10, None, &[release(2, 60)]);
        assert_eq!(out, [(12, 60, false)]);
        assert!(rig.run(10, None, &[press(0, 62), release(5, 62)]).is_empty());
    }

    #[test]
    fn switching_off_ends_the_note_and_passes_keys() {
        let mut rig = Rig::new(Mode::Key, &[(0, hit(true), 0)]);
        assert_eq!(rig.run(10, None, &[press(0, 60)]), [(0, 36, true)]);
        rig.config.enabled = false;
        let out = rig.run(10, None, &[press(5, 64)]);
        assert_eq!(out, [(10, 36, false), (15, 64, true)]);
    }

    #[test]
    fn shuffle_delays_every_second_step() {
        let mut rig = Rig::new(
            Mode::Seq,
            &[(0, hit(false), 0), (1, hit(false), 0), (2, hit(false), 0)],
        );
        rig.config.shuffle = 0.75;
        rig.engine.toggle_run();
        let on: Vec<u32> = rig
            .run(STEP * 2 + 10, None, &[])
            .iter()
            .filter(|e| e.2)
            .map(|e| e.0)
            .collect();
        assert_eq!(on, [0, STEP + STEP / 2, STEP * 2]);
    }

    #[test]
    fn every_note_on_gets_its_note_off() {
        let mut dense = Vec::new();
        for step in 0..16 {
            dense.push((step, hit(step % 3 != 0), (step % 5) as i8));
        }
        for mode in Mode::ALL {
            let mut rig = Rig::new(mode, &dense);
            rig.config.midi_pitch = true;
            let mut events = rig.run(
                STEP * 20,
                Some(0.1),
                &[
                    press(500, 40),
                    press(STEP * 3, 45),
                    release(STEP * 4, 40),
                    release(STEP * 9 + 7, 45),
                    press(STEP * 11, 38),
                ],
            );
            events.extend(rig.run(100, None, &[release(3, 38)]));
            let mut sounding = [0i32; 128];
            for (_, key, on) in events {
                sounding[usize::from(key)] += if on { 1 } else { -1 };
                assert!((0..=1).contains(&sounding[usize::from(key)]));
            }
            assert_eq!(sounding, [0; 128], "{mode:?}");
        }
    }

    #[test]
    fn note_names_roundtrip() {
        for key in 0..=127u8 {
            assert_eq!(parse_note(&note_name(key)), Some(i32::from(key)));
        }
        assert_eq!(parse_note("Db2"), Some(37));
        assert_eq!(parse_note("H2"), None);
    }
}
