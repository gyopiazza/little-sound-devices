//! Allocation-free, sample-accurate MIDI arpeggiator engine.
//!
//! All buffers are fixed-size stack arrays so [`ArpEngine::process_block`] never
//! allocates or locks on the audio thread.

pub const MAX_HELD: usize = 32;
pub const MAX_STEPS: usize = 16;
pub const MAX_OCTAVES: u8 = 4;
const MAX_SEQ: usize = MAX_HELD * (MAX_OCTAVES as usize) * 2;
pub const SWING_MIN: f32 = 0.0;
pub const SWING_MAX: f32 = 0.75;
pub const GATE_MIN: f32 = 0.10;
pub const GATE_MAX: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpMode {
    Up = 0,
    Down = 1,
    UpDown = 2,
    AsPlayed = 3,
    Random = 4,
}

impl ArpMode {
    pub const COUNT: i32 = 5;

    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Down,
            2 => Self::UpDown,
            3 => Self::AsPlayed,
            4 => Self::Random,
            _ => Self::Up,
        }
    }

    pub const fn index(self) -> i32 {
        self as i32
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Down => "Down",
            Self::UpDown => "Up/Dn",
            Self::AsPlayed => "Order",
            Self::Random => "Rand",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let s = text.trim();
        if s.eq_ignore_ascii_case("up") {
            Some(Self::Up)
        } else if s.eq_ignore_ascii_case("down") {
            Some(Self::Down)
        } else if s.eq_ignore_ascii_case("up/dn")
            || s.eq_ignore_ascii_case("up/down")
            || s.eq_ignore_ascii_case("updown")
        {
            Some(Self::UpDown)
        } else if s.eq_ignore_ascii_case("order") || s.eq_ignore_ascii_case("as played") {
            Some(Self::AsPlayed)
        } else if s.eq_ignore_ascii_case("rand") || s.eq_ignore_ascii_case("random") {
            Some(Self::Random)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    Quarter = 0,
    DottedEighth = 1,
    Eighth = 2,
    EighthTriplet = 3,
    Sixteenth = 4,
    SixteenthTriplet = 5,
    ThirtySecond = 6,
}

impl Rate {
    pub const COUNT: i32 = 7;

    pub const fn from_index(index: i32) -> Self {
        match index {
            0 => Self::Quarter,
            1 => Self::DottedEighth,
            2 => Self::Eighth,
            3 => Self::EighthTriplet,
            5 => Self::SixteenthTriplet,
            6 => Self::ThirtySecond,
            _ => Self::Sixteenth,
        }
    }

    pub const fn index(self) -> i32 {
        self as i32
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Quarter => "1/4",
            Self::DottedEighth => "1/8.",
            Self::Eighth => "1/8",
            Self::EighthTriplet => "1/8T",
            Self::Sixteenth => "1/16",
            Self::SixteenthTriplet => "1/16T",
            Self::ThirtySecond => "1/32",
        }
    }

    /// Step length in quarter notes (beats).
    pub const fn beats_per_step(self) -> f64 {
        match self {
            Self::Quarter => 1.0,
            Self::DottedEighth => 0.75,
            Self::Eighth => 0.5,
            Self::EighthTriplet => 1.0 / 3.0,
            Self::Sixteenth => 0.25,
            Self::SixteenthTriplet => 1.0 / 6.0,
            Self::ThirtySecond => 0.125,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_uppercase().as_str() {
            "1/4" => Some(Self::Quarter),
            "1/8." => Some(Self::DottedEighth),
            "1/8" => Some(Self::Eighth),
            "1/8T" => Some(Self::EighthTriplet),
            "1/16" => Some(Self::Sixteenth),
            "1/16T" => Some(Self::SixteenthTriplet),
            "1/32" => Some(Self::ThirtySecond),
            _ => None,
        }
    }
}

/// Per-step articulation in the step pattern strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    Normal,
    Accent,
    Rest,
    Tie,
}

impl StepKind {
    /// Click cycle: Normal -> Accent -> Rest -> Normal (Tie returns to Normal).
    pub const fn next_click(self) -> Self {
        match self {
            Self::Normal => Self::Accent,
            Self::Accent => Self::Rest,
            Self::Rest => Self::Normal,
            Self::Tie => Self::Normal,
        }
    }

    /// Shift+Click toggles Tie.
    pub const fn toggle_tie(self) -> Self {
        match self {
            Self::Tie => Self::Normal,
            _ => Self::Tie,
        }
    }

    const fn to_char(self) -> char {
        match self {
            Self::Normal => 'N',
            Self::Accent => 'A',
            Self::Rest => 'R',
            Self::Tie => 'T',
        }
    }

    const fn from_byte(b: u8) -> Self {
        match b {
            b'A' | b'a' => Self::Accent,
            b'R' | b'r' | b'.' | b'-' => Self::Rest,
            b'T' | b't' => Self::Tie,
            _ => Self::Normal,
        }
    }
}

/// 16-step pattern of articulations (`Normal`, `Accent`, `Rest`, `Tie`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepPattern {
    pub steps: [StepKind; MAX_STEPS],
}

impl Default for StepPattern {
    fn default() -> Self {
        Self {
            steps: [StepKind::Normal; MAX_STEPS],
        }
    }
}

impl StepPattern {
    pub fn to_persist(&self) -> String {
        let mut out = String::with_capacity(MAX_STEPS);
        for step in self.steps {
            out.push(step.to_char());
        }
        out
    }

    pub fn from_persist(text: &str) -> Self {
        let mut pattern = Self::default();
        for (slot, byte) in pattern.steps.iter_mut().zip(text.as_bytes().iter().copied()) {
            *slot = StepKind::from_byte(byte);
        }
        pattern
    }

    pub fn is_default(&self) -> bool {
        self.steps.iter().all(|&s| s == StepKind::Normal)
    }
}

/// All audio-thread parameters sampled for one process block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArpConfig {
    pub enabled: bool,
    pub mode: ArpMode,
    pub rate: Rate,
    pub octaves: u8,
    pub gate: f32,
    pub swing: f32,
    pub steps: usize,
    pub latch: bool,
    pub retrigger: bool,
    pub transpose: i8,
    pub velocity_fixed: bool,
    pub velocity: f32,
    pub accent: f32,
}

impl Default for ArpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ArpMode::Up,
            rate: Rate::Sixteenth,
            octaves: 2,
            gate: 0.70,
            swing: 0.0,
            steps: 8,
            latch: false,
            retrigger: true,
            transpose: 0,
            velocity_fixed: false,
            velocity: 1.0,
            accent: 0.25,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiNoteEvent {
    pub timing: u32,
    pub channel: u8,
    pub key: u8,
    pub velocity: f32,
    pub is_note_on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HeldNote {
    key: u8,
    channel: u8,
    velocity: f32,
    order: u32,
}

impl Default for HeldNote {
    fn default() -> Self {
        Self {
            key: 0,
            channel: 0,
            velocity: 0.0,
            order: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct NoteSet {
    notes: [HeldNote; MAX_HELD],
    len: usize,
}

impl NoteSet {
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn contains_key(&self, key: u8) -> bool {
        self.notes[..self.len].iter().any(|n| n.key == key)
    }

    fn insert(&mut self, key: u8, channel: u8, velocity: f32, order: u32) {
        for note in &mut self.notes[..self.len] {
            if note.key == key && note.channel == channel {
                note.velocity = velocity;
                return;
            }
        }
        if self.len < MAX_HELD {
            self.notes[self.len] = HeldNote {
                key,
                channel,
                velocity,
                order,
            };
            self.len += 1;
        } else {
            // Replace oldest note when buffer is full.
            let mut oldest = 0;
            for i in 1..self.len {
                if self.notes[i].order < self.notes[oldest].order {
                    oldest = i;
                }
            }
            self.notes[oldest] = HeldNote {
                key,
                channel,
                velocity,
                order,
            };
        }
    }

    fn remove(&mut self, key: u8, channel: u8) -> bool {
        if let Some(pos) = self.notes[..self.len]
            .iter()
            .position(|n| n.key == key && n.channel == channel)
        {
            self.notes[pos] = self.notes[self.len - 1];
            self.len -= 1;
            true
        } else {
            false
        }
    }

    fn remove_key_any_channel(&mut self, key: u8) -> bool {
        let mut removed = false;
        let mut i = 0;
        while i < self.len {
            if self.notes[i].key == key {
                self.notes[i] = self.notes[self.len - 1];
                self.len -= 1;
                removed = true;
            } else {
                i += 1;
            }
        }
        removed
    }

    fn copy_from(&mut self, other: &Self) {
        self.len = other.len;
        self.notes[..other.len].copy_from_slice(&other.notes[..other.len]);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SeqNote {
    key: u8,
    channel: u8,
    velocity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SoundingNote {
    key: u8,
    channel: u8,
}

/// Pure, zero-allocation MIDI arpeggiator engine.
pub struct ArpEngine {
    sample_rate: f32,
    physical: NoteSet,
    latched: NoteSet,
    virtual_keys: NoteSet,
    order_counter: u32,
    was_latch: bool,
    was_enabled: bool,
    was_host_playing: bool,
    sounding: Option<SoundingNote>,
    gate_off_beat: Option<f64>,
    last_triggered_step: Option<i64>,
    /// Beat offset subtracted from the transport beat so `retrigger` starts on step 0.
    phase_origin_beats: f64,
    /// Monotonic internal beat counter used when DAW transport is stopped or standalone.
    free_beats: f64,
    /// Monotonic step counter driving sequence cycling and step pattern index.
    step_counter: u64,
    /// Current step index within `0..config.steps` for UI display (`-1` when stopped).
    active_step: i32,
    /// Last random sequence index to avoid immediate duplicates.
    last_random_index: Option<usize>,
    /// PRNG state for `ArpMode::Random`.
    rng: u64,
    /// Cached sequence scratch buffer (rebuilt without allocating).
    seq_buf: [SeqNote; MAX_SEQ],
    seq_len: usize,
    active_buf: [HeldNote; MAX_HELD],
    active_len: usize,
}

impl ArpEngine {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(1.0),
            physical: NoteSet::default(),
            latched: NoteSet::default(),
            virtual_keys: NoteSet::default(),
            order_counter: 1,
            was_latch: false,
            was_enabled: true,
            was_host_playing: false,
            sounding: None,
            gate_off_beat: None,
            last_triggered_step: None,
            phase_origin_beats: 0.0,
            free_beats: 0.0,
            step_counter: 0,
            active_step: -1,
            last_random_index: None,
            rng: 0x9e37_79b9_7f4a_7c15,
            seq_buf: [SeqNote::default(); MAX_SEQ],
            seq_len: 0,
            active_buf: [HeldNote::default(); MAX_HELD],
            active_len: 0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
    }

    pub fn reset(&mut self) {
        self.physical.clear();
        self.latched.clear();
        self.sounding = None;
        self.gate_off_beat = None;
        self.last_triggered_step = None;
        self.phase_origin_beats = 0.0;
        self.free_beats = 0.0;
        self.step_counter = 0;
        self.active_step = -1;
        self.last_random_index = None;
        self.was_host_playing = false;
    }

    /// Clear latched and virtual notes (e.g. from the UI Clear button).
    pub fn clear_held(&mut self) {
        self.latched.clear();
        self.virtual_keys.clear();
        self.rebuild_active();
    }

    /// Toggle a virtual key from the UI keyboard (0..=127).
    pub fn toggle_virtual_key(&mut self, key: u8) {
        if key > 127 {
            return;
        }
        let was_empty = !self.has_active_notes();
        if self.virtual_keys.contains_key(key) {
            self.virtual_keys.remove_key_any_channel(key);
        } else {
            let order = self.next_order();
            self.virtual_keys.insert(key, 0, 0.80, order);
        }
        self.rebuild_active();
        if was_empty && self.has_active_notes() {
            self.arm_start(self.free_beats);
        }
    }

    /// Set a virtual key on directly (used for profiling / preset chord audition).
    pub fn press_virtual_key(&mut self, key: u8) {
        if key > 127 {
            return;
        }
        let was_empty = !self.has_active_notes();
        let order = self.next_order();
        self.virtual_keys.insert(key, 0, 0.80, order);
        self.rebuild_active();
        if was_empty && self.has_active_notes() {
            self.arm_start(self.free_beats);
        }
    }

    pub fn has_active_notes(&self) -> bool {
        self.active_len > 0
    }

    pub fn has_latched_or_virtual(&self) -> bool {
        !self.latched.is_empty() || !self.virtual_keys.is_empty()
    }

    pub fn active_note_count(&self) -> usize {
        self.active_len
    }

    pub fn active_step(&self) -> i32 {
        self.active_step
    }

    pub fn sounding_note(&self) -> Option<u8> {
        self.sounding.map(|n| n.key)
    }

    /// 128-bit bitmask `(low_0_63, high_64_127)` of all currently active input/latched/virtual keys.
    pub fn held_bitmask(&self) -> (u64, u64) {
        let mut low = 0u64;
        let mut high = 0u64;
        for note in &self.active_buf[..self.active_len] {
            if note.key < 64 {
                low |= 1u64 << note.key;
            } else if note.key < 128 {
                high |= 1u64 << (note.key - 64);
            }
        }
        (low, high)
    }

    /// Returns true if there is nothing held, nothing sounding, and no events to process.
    pub fn is_idle(&self) -> bool {
        !self.has_active_notes() && self.sounding.is_none()
    }

    /// Process one audio block of `frames` samples.
    ///
    /// - `inputs` must be sorted by `timing` (ascending, `0..frames`).
    /// - `emit` is called with every outgoing `NoteOn` / `NoteOff` at its exact sample offset.
    #[allow(clippy::too_many_arguments)]
    pub fn process_block(
        &mut self,
        frames: usize,
        bpm: f64,
        host_playing: bool,
        host_pos_beats: Option<f64>,
        config: ArpConfig,
        pattern: &StepPattern,
        inputs: &[MidiNoteEvent],
        mut emit: impl FnMut(MidiNoteEvent),
    ) {
        // Handle latch transitions at the start of the block.
        if config.latch && !self.was_latch {
            self.latched.copy_from(&self.physical);
        } else if !config.latch && self.was_latch {
            self.latched.clear();
        }
        self.was_latch = config.latch;

        // Handle bypass / disable transition cleanly without stuck notes.
        if !config.enabled {
            if self.was_enabled {
                self.flush_sounding(0, &mut emit);
                self.active_step = -1;
                self.last_triggered_step = None;
            }
            self.was_enabled = false;
            // Track physical state and pass incoming MIDI straight through.
            for &ev in inputs {
                self.apply_input_to_sets(ev, config.latch);
                emit(ev);
            }
            self.rebuild_active();
            return;
        }
        if !self.was_enabled {
            self.was_enabled = true;
            self.last_triggered_step = None;
        }

        self.rebuild_active();

        // Fast idle path: no notes held, nothing sounding, and no incoming events.
        if inputs.is_empty() && !self.has_active_notes() && self.sounding.is_none() {
            self.active_step = -1;
            self.last_triggered_step = None;
            self.was_host_playing = host_playing;
            return;
        }

        // If notes were cleared externally (e.g. Latch turned off or Clear button), flush sounding note.
        if !self.has_active_notes() && self.sounding.is_some() && inputs.is_empty() {
            self.flush_sounding(0, &mut emit);
            self.active_step = -1;
            self.last_triggered_step = None;
            self.was_host_playing = host_playing;
            return;
        }

        let bpm = bpm.clamp(20.0, 999.0);
        let beats_per_sample = bpm / (60.0 * self.sample_rate as f64);

        // Determine beat clock base for this block.
        let use_host_clock = host_playing && host_pos_beats.is_some();
        let host_started = host_playing && !self.was_host_playing;
        let host_stopped = !host_playing && self.was_host_playing;
        self.was_host_playing = host_playing;

        let base_beats = if use_host_clock {
            let pos = host_pos_beats.unwrap_or(0.0).max(0.0);
            if host_started {
                self.last_triggered_step = None;
                self.phase_origin_beats = if config.retrigger { pos } else { 0.0 };
                if config.retrigger {
                    self.step_counter = 0;
                }
            }
            pos
        } else {
            if host_stopped {
                // Smoothly continue on internal clock without jumping backwards.
                self.last_triggered_step = None;
            }
            self.free_beats
        };

        let step_beats = config.rate.beats_per_step();
        let swing_shift = f64::from(config.swing.clamp(SWING_MIN, SWING_MAX)) * 0.5;
        let gate = f64::from(config.gate.clamp(GATE_MIN, GATE_MAX)).min(0.98);
        let pat_len = config.steps.clamp(1, MAX_STEPS);

        let mut input_idx = 0usize;

        for sample in 0..frames {
            let timing = sample as u32;
            let now_beats = base_beats + sample as f64 * beats_per_sample;

            // 1. Consume all MIDI inputs scheduled at or before this sample.
            let mut notes_changed = false;
            let had_notes = self.has_active_notes();
            while input_idx < inputs.len() && inputs[input_idx].timing <= timing {
                let ev = inputs[input_idx];
                input_idx += 1;
                self.apply_input_to_sets(ev, config.latch);
                notes_changed = true;
            }

            if notes_changed {
                self.rebuild_active();
                let has_notes = self.has_active_notes();
                if !has_notes {
                    // Last note released -> silence immediately and reset trigger state.
                    self.flush_sounding(timing, &mut emit);
                    self.active_step = -1;
                    self.last_triggered_step = None;
                    continue;
                } else if !had_notes {
                    // First note pressed from silence!
                    if config.retrigger || !use_host_clock {
                        self.arm_start(now_beats);
                    } else {
                        // Free-run locked to host grid: allow immediate step or next grid tick.
                        self.last_triggered_step = None;
                    }
                }
            }

            if !self.has_active_notes() {
                if self.sounding.is_some() {
                    self.flush_sounding(timing, &mut emit);
                    self.active_step = -1;
                    self.last_triggered_step = None;
                }
                continue;
            }

            let rel_beats = (now_beats - self.phase_origin_beats).max(0.0);

            // 2. Check scheduled gate-off boundary.
            if let Some(off_beat) = self.gate_off_beat
                && rel_beats >= off_beat
            {
                self.flush_sounding(timing, &mut emit);
            }

            // 3. Evaluate swung step grid.
            let (step_idx, step_start, step_len) = step_info(rel_beats, step_beats, swing_shift);
            if self.last_triggered_step != Some(step_idx) {
                self.last_triggered_step = Some(step_idx);

                let pat_step = (self.step_counter as usize) % pat_len;
                let next_pat_step = ((self.step_counter + 1) as usize) % pat_len;
                let kind = pattern.steps[pat_step];
                let next_is_tie = pattern.steps[next_pat_step] == StepKind::Tie;
                self.active_step = pat_step as i32;

                match kind {
                    StepKind::Rest => {
                        self.flush_sounding(timing, &mut emit);
                    }
                    StepKind::Tie => {
                        if self.sounding.is_some() {
                            self.gate_off_beat = if next_is_tie {
                                None
                            } else {
                                Some(step_start + step_len * gate)
                            };
                        }
                    }
                    StepKind::Normal | StepKind::Accent => {
                        self.flush_sounding(timing, &mut emit);
                        self.rebuild_sequence(config.mode, config.octaves);
                        if self.seq_len > 0 {
                            let picked_idx = if config.mode == ArpMode::Random {
                                self.pick_random_index(self.seq_len)
                            } else {
                                (self.step_counter as usize) % self.seq_len
                            };
                            let seq_note = self.seq_buf[picked_idx];
                            let key = (seq_note.key as i32 + config.transpose as i32)
                                .clamp(0, 127) as u8;
                            let base_vel = if config.velocity_fixed {
                                config.velocity
                            } else {
                                seq_note.velocity * config.velocity
                            };
                            let vel = if kind == StepKind::Accent {
                                (base_vel + config.accent).clamp(0.01, 1.0)
                            } else {
                                base_vel.clamp(0.01, 1.0)
                            };
                            emit(MidiNoteEvent {
                                timing,
                                channel: seq_note.channel,
                                key,
                                velocity: vel,
                                is_note_on: true,
                            });
                            self.sounding = Some(SoundingNote {
                                key,
                                channel: seq_note.channel,
                            });
                            self.gate_off_beat = if next_is_tie {
                                None
                            } else {
                                Some(step_start + step_len * gate)
                            };
                        }
                    }
                }

                self.step_counter = self.step_counter.wrapping_add(1);
            }
        }

        // Consume any trailing events whose timing was >= frames (defensive).
        while input_idx < inputs.len() {
            let ev = inputs[input_idx];
            input_idx += 1;
            self.apply_input_to_sets(ev, config.latch);
            self.rebuild_active();
        }

        // Advance internal free-running beat clock when not locked to host beats.
        if !use_host_clock && self.has_active_notes() {
            self.free_beats = base_beats + frames as f64 * beats_per_sample;
        }
    }

    fn arm_start(&mut self, now_beats: f64) {
        self.phase_origin_beats = now_beats;
        self.last_triggered_step = None;
        self.step_counter = 0;
        self.last_random_index = None;
    }

    fn flush_sounding(&mut self, timing: u32, emit: &mut impl FnMut(MidiNoteEvent)) {
        if let Some(note) = self.sounding.take() {
            emit(MidiNoteEvent {
                timing,
                channel: note.channel,
                key: note.key,
                velocity: 0.0,
                is_note_on: false,
            });
        }
        self.gate_off_beat = None;
    }

    fn next_order(&mut self) -> u32 {
        let current = self.order_counter;
        self.order_counter = self.order_counter.wrapping_add(1).max(1);
        current
    }

    fn apply_input_to_sets(&mut self, ev: MidiNoteEvent, latch: bool) {
        if ev.is_note_on && ev.velocity > 0.0 {
            let phys_was_empty = self.physical.is_empty();
            let order = self.next_order();
            self.physical.insert(ev.key, ev.channel, ev.velocity, order);
            if latch {
                if phys_was_empty {
                    // Classic hardware latch: playing a new note after lifting all keys
                    // replaces the previously latched chord.
                    self.latched.clear();
                }
                self.latched.insert(ev.key, ev.channel, ev.velocity, order);
            }
        } else {
            self.physical.remove(ev.key, ev.channel);
        }
    }

    fn rebuild_active(&mut self) {
        self.active_len = 0;
        let source = if self.was_latch {
            &self.latched
        } else {
            &self.physical
        };
        for i in 0..source.len {
            if self.active_len < MAX_HELD {
                self.active_buf[self.active_len] = source.notes[i];
                self.active_len += 1;
            }
        }
        for i in 0..self.virtual_keys.len {
            let vk = self.virtual_keys.notes[i];
            let dup = self.active_buf[..self.active_len]
                .iter()
                .any(|n| n.key == vk.key && n.channel == vk.channel);
            if !dup && self.active_len < MAX_HELD {
                self.active_buf[self.active_len] = vk;
                self.active_len += 1;
            }
        }
    }

    fn rebuild_sequence(&mut self, mode: ArpMode, octaves: u8) {
        self.seq_len = 0;
        if self.active_len == 0 {
            return;
        }
        let octaves = octaves.clamp(1, MAX_OCTAVES);

        // Sort local copy of active notes either by pitch or by press order.
        let mut sorted = [HeldNote::default(); MAX_HELD];
        let count = self.active_len;
        sorted[..count].copy_from_slice(&self.active_buf[..count]);

        match mode {
            ArpMode::AsPlayed => {
                sorted[..count].sort_unstable_by_key(|n| (n.order, n.key));
            }
            ArpMode::Up | ArpMode::Down | ArpMode::UpDown | ArpMode::Random => {
                sorted[..count].sort_unstable_by_key(|n| (n.key, n.order));
            }
        }

        // Expand across octaves.
        for oct in 0..octaves {
            let shift = (oct as u16) * 12;
            for note in &sorted[..count] {
                let pitched = note.key as u16 + shift;
                if pitched > 127 {
                    continue;
                }
                if self.seq_len < MAX_SEQ {
                    self.seq_buf[self.seq_len] = SeqNote {
                        key: pitched as u8,
                        channel: note.channel,
                        velocity: note.velocity,
                    };
                    self.seq_len += 1;
                }
            }
        }

        // Edge case: if all active notes were > 127 (impossible for valid MIDI), guard empty.
        if self.seq_len == 0 && count > 0 {
            self.seq_buf[0] = SeqNote {
                key: sorted[0].key.min(127),
                channel: sorted[0].channel,
                velocity: sorted[0].velocity,
            };
            self.seq_len = 1;
        }

        match mode {
            ArpMode::Down => {
                self.seq_buf[..self.seq_len].reverse();
            }
            ArpMode::UpDown => {
                // Append descending turnaround without duplicating top or bottom endpoints.
                let base_len = self.seq_len;
                if base_len >= 3 {
                    for i in (1..base_len - 1).rev() {
                        if self.seq_len < MAX_SEQ {
                            self.seq_buf[self.seq_len] = self.seq_buf[i];
                            self.seq_len += 1;
                        }
                    }
                }
            }
            ArpMode::Up | ArpMode::AsPlayed | ArpMode::Random => {}
        }
    }

    fn pick_random_index(&mut self, len: usize) -> usize {
        if len <= 1 {
            self.last_random_index = Some(0);
            return 0;
        }
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        let val = x.wrapping_mul(0x2545_f491_4f6c_dd1d);
        let mut idx = (val as usize) % len;
        if Some(idx) == self.last_random_index {
            idx = (idx + 1) % len;
        }
        self.last_random_index = Some(idx);
        idx
    }
}

/// Given relative beat position `beats >= 0.0`, return `(step_index, step_start_beats, step_len_beats)`.
///
/// Odd steps are delayed by `swing_shift * step_beats` while even steps stay on the grid,
/// preserving exact 2-step phase alignment with the host DAW.
fn step_info(beats: f64, step_beats: f64, swing_shift: f64) -> (i64, f64, f64) {
    let pair_beats = step_beats * 2.0;
    let pair = (beats / pair_beats).floor() as i64;
    let pair_start = pair as f64 * pair_beats;
    let local = beats - pair_start;
    let even_len = (1.0 + swing_shift) * step_beats;
    let odd_len = (1.0 - swing_shift) * step_beats;
    if local < even_len {
        (pair * 2, pair_start, even_len)
    } else {
        (pair * 2 + 1, pair_start + even_len, odd_len)
    }
}

/// Format a MIDI key number (`0..=127`) as `"C4"`, `"F#3"`, etc.
pub fn note_name(key: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let pitch = (key % 12) as usize;
    let octave = (key as i32 / 12) - 1;
    format!("{}{octave}", NAMES[pitch])
}

/// Write a MIDI note name into an existing buffer without allocating.
pub fn write_note_name(key: u8, out: &mut String) {
    use std::fmt::Write as _;
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    out.clear();
    let pitch = (key % 12) as usize;
    let octave = (key as i32 / 12) - 1;
    let _ = write!(out, "{}{octave}", NAMES[pitch]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note_on(timing: u32, key: u8, velocity: f32) -> MidiNoteEvent {
        MidiNoteEvent {
            timing,
            channel: 0,
            key,
            velocity,
            is_note_on: true,
        }
    }

    fn note_off(timing: u32, key: u8) -> MidiNoteEvent {
        MidiNoteEvent {
            timing,
            channel: 0,
            key,
            velocity: 0.0,
            is_note_on: false,
        }
    }

    fn collect_note_ons(
        mode: ArpMode,
        octaves: u8,
        chord: &[u8],
        blocks: usize,
    ) -> Vec<u8> {
        let mut engine = ArpEngine::new(48_000.0);
        let config = ArpConfig {
            mode,
            rate: Rate::Sixteenth,
            octaves,
            gate: 0.5,
            steps: 8,
            ..ArpConfig::default()
        };
        let pattern = StepPattern::default();
        let mut out = Vec::new();
        let inputs: Vec<MidiNoteEvent> = chord.iter().map(|&k| note_on(0, k, 0.8)).collect();
        for b in 0..blocks {
            let block_in = if b == 0 { &inputs[..] } else { &[] };
            engine.process_block(
                6_000, // 1/16th note at 120 BPM & 48kHz = 6000 samples!
                120.0,
                false,
                None,
                config,
                &pattern,
                block_in,
                |ev| {
                    if ev.is_note_on {
                        out.push(ev.key);
                    }
                },
            );
        }
        out
    }

    #[test]
    fn up_down_and_updown_modes_produce_expected_pitch_sequences() {
        let chord = [64, 60, 67]; // E4, C4, G4 (unsorted input)
        assert_eq!(
            collect_note_ons(ArpMode::Up, 1, &chord, 6),
            vec![60, 64, 67, 60, 64, 67]
        );
        assert_eq!(
            collect_note_ons(ArpMode::Down, 1, &chord, 6),
            vec![67, 64, 60, 67, 64, 60]
        );
        assert_eq!(
            collect_note_ons(ArpMode::UpDown, 1, &chord, 6),
            vec![60, 64, 67, 64, 60, 64]
        );
        assert_eq!(
            collect_note_ons(ArpMode::AsPlayed, 1, &chord, 6),
            vec![64, 60, 67, 64, 60, 67]
        );
    }

    #[test]
    fn octaves_expand_ascending_by_12_semitones() {
        assert_eq!(
            collect_note_ons(ArpMode::Up, 2, &[60, 64], 5),
            vec![60, 64, 72, 76, 60]
        );
    }

    #[test]
    fn gate_schedules_sample_accurate_note_off() {
        let mut engine = ArpEngine::new(48_000.0);
        let config = ArpConfig {
            mode: ArpMode::Up,
            rate: Rate::Sixteenth, // 6000 samples at 120 BPM, 48kHz
            octaves: 1,
            gate: 0.5, // NoteOff at sample 3000
            ..ArpConfig::default()
        };
        let pattern = StepPattern::default();
        let mut events = Vec::new();
        engine.process_block(
            6_000,
            120.0,
            false,
            None,
            config,
            &pattern,
            &[note_on(0, 60, 0.8)],
            |ev| events.push(ev),
        );
        assert_eq!(events.len(), 2);
        assert!(events[0].is_note_on);
        assert_eq!(events[0].timing, 0);
        assert_eq!(events[0].key, 60);
        assert!(!events[1].is_note_on);
        assert_eq!(events[1].timing, 3_000);
        assert_eq!(events[1].key, 60);
    }

    #[test]
    fn releasing_last_key_emits_note_off_and_leaves_no_stuck_notes() {
        let mut engine = ArpEngine::new(48_000.0);
        let config = ArpConfig {
            rate: Rate::Sixteenth,
            gate: 0.9,
            latch: false,
            ..ArpConfig::default()
        };
        let pattern = StepPattern::default();
        let mut events = Vec::new();
        engine.process_block(
            2_000,
            120.0,
            false,
            None,
            config,
            &pattern,
            &[note_on(0, 60, 0.8), note_off(1_000, 60)],
            |ev| events.push(ev),
        );
        assert_eq!(events.len(), 2);
        assert!(events[0].is_note_on && events[0].timing == 0);
        assert!(!events[1].is_note_on && events[1].timing == 1_000);
        assert!(engine.is_idle());
    }

    #[test]
    fn latch_holds_chord_and_replaces_when_new_chord_is_played() {
        let mut engine = ArpEngine::new(48_000.0);
        let config = ArpConfig {
            mode: ArpMode::Up,
            rate: Rate::Sixteenth,
            octaves: 1,
            latch: true,
            ..ArpConfig::default()
        };
        let pattern = StepPattern::default();
        // Press & release C4+E4 in block 0.
        let mut out = Vec::new();
        engine.process_block(
            6_000,
            120.0,
            false,
            None,
            config,
            &pattern,
            &[note_on(0, 60, 0.8), note_on(0, 64, 0.8), note_off(500, 60), note_off(500, 64)],
            |ev| if ev.is_note_on { out.push(ev.key) },
        );
        // Block 1 has no input, should keep arpeggiating latched chord (E4).
        engine.process_block(6_000, 120.0, false, None, config, &pattern, &[], |ev| {
            if ev.is_note_on {
                out.push(ev.key);
            }
        });
        assert_eq!(out, vec![60, 64]);

        // Now press a new note G4 after all physical keys were lifted -> replaces chord!
        out.clear();
        engine.process_block(
            6_000,
            120.0,
            false,
            None,
            config,
            &pattern,
            &[note_on(0, 67, 0.8)],
            |ev| if ev.is_note_on { out.push(ev.key) },
        );
        assert_eq!(out, vec![67]);
    }

    #[test]
    fn rest_and_tie_and_accent_steps_work_as_expected() {
        let mut engine = ArpEngine::new(48_000.0);
        let config = ArpConfig {
            mode: ArpMode::Up,
            rate: Rate::Sixteenth, // 6000 samples
            octaves: 1,
            gate: 0.5,
            steps: 4,
            velocity: 0.5,
            velocity_fixed: true,
            accent: 0.3,
            ..ArpConfig::default()
        };
        let mut pattern = StepPattern::default();
        pattern.steps[0] = StepKind::Normal;
        pattern.steps[1] = StepKind::Tie;
        pattern.steps[2] = StepKind::Rest;
        pattern.steps[3] = StepKind::Accent;

        let mut events = Vec::new();
        let inputs = [note_on(0, 60, 1.0), note_on(0, 64, 1.0)];
        for b in 0..4 {
            let block_in = if b == 0 { &inputs[..] } else { &[] };
            engine.process_block(
                6_000,
                120.0,
                false,
                None,
                config,
                &pattern,
                block_in,
                |mut ev| {
                    ev.timing += (b as u32) * 6_000;
                    events.push(ev);
                },
            );
        }
        // Step 0: NoteOn(60, vel=0.5) at t=0, held across Step 1 (Tie), NoteOff at t=6000+3000=9000.
        // Step 2: Rest (no NoteOn).
        // Step 3: Accent NoteOn(64, vel=0.8) at t=18000, NoteOff at t=21000.
        let ons: Vec<(u32, u8, i32)> = events
            .iter()
            .filter(|e| e.is_note_on)
            .map(|e| (e.timing, e.key, (e.velocity * 100.0).round() as i32))
            .collect();
        let offs: Vec<(u32, u8)> = events
            .iter()
            .filter(|e| !e.is_note_on)
            .map(|e| (e.timing, e.key))
            .collect();
        assert_eq!(ons, vec![(0, 60, 50), (18_000, 64, 80)]);
        assert_eq!(offs, vec![(9_000, 60), (21_000, 64)]);
    }

    #[test]
    fn bypass_passes_midi_through_and_flushes_active_notes() {
        let mut engine = ArpEngine::new(48_000.0);
        let pattern = StepPattern::default();
        let active_cfg = ArpConfig::default();
        let mut events = Vec::new();
        engine.process_block(
            1_000,
            120.0,
            false,
            None,
            active_cfg,
            &pattern,
            &[note_on(0, 60, 0.8)],
            |ev| events.push(ev),
        );
        assert_eq!(events.len(), 1);
        assert!(events[0].is_note_on);

        events.clear();
        let bypassed_cfg = ArpConfig {
            enabled: false,
            ..active_cfg
        };
        engine.process_block(
            1_000,
            120.0,
            false,
            None,
            bypassed_cfg,
            &pattern,
            &[note_on(200, 67, 0.9)],
            |ev| events.push(ev),
        );
        // Should flush C4 at sample 0, then pass G4 through at sample 200.
        assert_eq!(events.len(), 2);
        assert!(!events[0].is_note_on && events[0].key == 60 && events[0].timing == 0);
        assert!(events[1].is_note_on && events[1].key == 67 && events[1].timing == 200);
    }

    #[test]
    fn swing_delays_odd_steps_without_drifting_even_steps() {
        let mut engine = ArpEngine::new(48_000.0);
        let config = ArpConfig {
            mode: ArpMode::Up,
            rate: Rate::Sixteenth, // 6000 samples at 120 BPM, 48kHz
            octaves: 1,
            gate: 0.4,
            swing: 0.5, // shift = 0.25 of a step = +1500 samples on odd steps
            ..ArpConfig::default()
        };
        let pattern = StepPattern::default();
        let mut on_times = Vec::new();
        engine.process_block(
            18_000,
            120.0,
            false,
            None,
            config,
            &pattern,
            &[note_on(0, 60, 0.8), note_on(0, 64, 0.8)],
            |ev| {
                if ev.is_note_on {
                    on_times.push(ev.timing);
                }
            },
        );
        // Step 0 at 0, Step 1 delayed to 7500, Step 2 back on grid at 12000!
        assert_eq!(on_times, vec![0, 7_500, 12_000]);
    }

    #[test]
    fn step_pattern_persist_roundtrips() {
        let mut p = StepPattern::default();
        p.steps[0] = StepKind::Accent;
        p.steps[2] = StepKind::Rest;
        p.steps[5] = StepKind::Tie;
        let text = p.to_persist();
        assert_eq!(StepPattern::from_persist(&text), p);
    }
}
