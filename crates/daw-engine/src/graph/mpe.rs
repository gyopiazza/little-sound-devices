//! Plays the notes of clips as MPE (MIDI Polyphonic Expression): each on a member channel of its
//! own, with its pitch bend, slide and pressure.
//!
//! What is sent, and when, depends on the song position and never on where blocks start.

use super::*;
use daw_core::{ExpressionKind, MPE_BEND_RANGE, MPE_MASTER_CHANNEL, MPE_MEMBER_CHANNELS};

/// Of a track, more than there are channels. When there are more, the oldest end early.
const MAX_VOICES: usize = 64;
/// How often per second expression is sent.
const EXPRESSION_RATE: f64 = 400.0;
/// Room in the MIDI buffer that expression leaves for notes.
const NOTE_RESERVE: usize = 128;
/// After how long an unused channel goes back to neutral. Before, a sound that dies away would
/// audibly change pitch.
const SETTLE_SECS: f64 = 2.0;
/// Where notes auditioned with the keys of the Piano Roll sound: synths may ignore notes on the
/// master channel. The last one that notes of clips use.
const AUDITION_CHANNEL: u8 = MPE_MEMBER_CHANNELS.start;
/// Stands for a value that is to be sent whatever it is.
const UNKNOWN: u16 = u16::MAX;

/// Which notes sound, by channel.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ChannelNotes([u128; 16]);

impl ChannelNotes {
    pub(super) fn set(&mut self, channel: u8, note: u8, sounds: bool) {
        let bit = 1 << (note & 0x7F);
        let notes = &mut self.0[usize::from(channel & 0x0F)];
        *notes = if sounds { *notes | bit } else { *notes & !bit };
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0 == [0; 16]
    }

    fn is_channel_empty(&self, channel: u8) -> bool {
        self.0[usize::from(channel)] == 0
    }

    fn count(&self, channel: u8) -> usize {
        self.0[usize::from(channel)].count_ones() as usize
    }

    fn has(&self, channel: u8, note: u8) -> bool {
        self.0[usize::from(channel)] & (1 << (note & 0x7F)) != 0
    }

    pub(super) fn iter(self) -> impl Iterator<Item = (u8, u8)> {
        (0..16u8).flat_map(move |channel| {
            let notes = self.0[usize::from(channel)];
            let mut left = notes;
            std::iter::from_fn(move || {
                let note = (left != 0).then(|| left.trailing_zeros() as u8)?;
                left &= left - 1;
                Some((channel, note))
            })
        })
    }

    pub(super) fn follow(&mut self, kind: MidiEventKind) {
        match kind {
            MidiEventKind::NoteOn { channel, note, velocity } => {
                self.set(channel, note, velocity > 0);
            }
            MidiEventKind::NoteOff { channel, note, .. } => self.set(channel, note, false),
            MidiEventKind::ControlChange { channel, controller: 123, .. } => {
                if channel == MPE_MASTER_CHANNEL {
                    *self = Self::default();
                } else {
                    self.0[usize::from(channel & 0x0F)] = 0;
                }
            }
            _ => {}
        }
    }
}

/// A note of a clip that sounds, or starts in this block.
#[derive(Clone, Copy, Default)]
struct Voice {
    clip: u64,
    iter: u64,
    start_beat: f64,
    pitch: u8,
    /// As it was when a block last had the note.
    release_velocity: u8,
    channel: u8,
    /// Whether this block still has the note. If not, someone changed the clip.
    is_seen: bool,
    /// Where the note is in the clips, in this block.
    clip_idx: usize,
    note_idx: usize,
    /// Song position that its expression counts from.
    origin_beat: f64,
    /// Song positions in samples.
    on: u64,
    off: u64,
}

impl Voice {
    fn is_same_note(&self, other: &Self) -> bool {
        (self.clip, self.iter, self.pitch) == (other.clip, other.iter, other.pitch)
            && self.start_beat == other.start_beat
    }

    fn note_off(&self) -> MidiEventKind {
        let &Self { channel, pitch: note, release_velocity: velocity, .. } = self;
        MidiEventKind::NoteOff { channel, note, velocity }
    }
}

#[derive(Clone, Copy)]
struct Voices {
    items: [Voice; MAX_VOICES],
    len: usize,
}

impl Default for Voices {
    fn default() -> Self {
        Self { items: [Voice::default(); MAX_VOICES], len: 0 }
    }
}

impl std::ops::Deref for Voices {
    type Target = [Voice];

    fn deref(&self) -> &[Voice] {
        &self.items[..self.len]
    }
}

impl std::ops::DerefMut for Voices {
    fn deref_mut(&mut self) -> &mut [Voice] {
        &mut self.items[..self.len]
    }
}

impl Voices {
    /// Nothing happens if there is no room.
    fn insert(&mut self, index: usize, voice: Voice) {
        if self.len < MAX_VOICES {
            self.len += 1;
            self[index..].rotate_right(1);
            self[index] = voice;
        }
    }

    fn remove(&mut self, index: usize) {
        self[index..].rotate_left(1);
        self.len -= 1;
    }
}

#[derive(Debug, Clone, Copy)]
struct Channel {
    /// Last sent value of each [`ExpressionKind`].
    sent: [u16; 3],
    /// When it was last used, in [`MpeZone::clock`] time.
    used_at: u64,
}

impl Channel {
    fn is_neutral(&self) -> bool {
        self.sent == ExpressionKind::ALL.map(neutral)
    }
}

fn neutral(kind: ExpressionKind) -> u16 {
    kind.to_midi(kind.neutral())
}

/// What receivers of a track are to be relieved of when they no longer get its MIDI.
#[derive(Clone, Copy)]
pub(super) struct Sounding {
    /// Notes that other tracks or a MIDI output heard start.
    pub(super) notes: ChannelNotes,
    channels: [Channel; 16],
}

impl Default for Sounding {
    fn default() -> Self {
        let channel = Channel { sent: ExpressionKind::ALL.map(neutral), used_at: 0 };
        Self { notes: ChannelNotes::default(), channels: [channel; 16] }
    }
}

impl Sounding {
    /// The master channel may stay as a controller has left it.
    fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.channels[1..].iter().all(Channel::is_neutral)
    }

    fn follow_expression(&mut self, event: MidiEventKind) {
        if let Some((kind, raw)) = ExpressionKind::of_message(event) {
            self.channels[usize::from(event.channel())].sent[kind as usize] = raw;
        }
    }

    pub(super) fn end(&self, mut push: impl FnMut(MidiEventKind)) {
        self.notes.iter().for_each(|(channel, note)| push(note_off(channel, note)));
        self.unbend(push);
    }

    /// Bring all channels back to neutral.
    fn unbend(&self, mut push: impl FnMut(MidiEventKind)) {
        for (channel, state) in (0..).zip(&self.channels) {
            for kind in ExpressionKind::ALL {
                if state.sent[kind as usize] != neutral(kind) {
                    push(kind.message(channel, neutral(kind)));
                }
            }
        }
    }
}

/// The lower zone of a track: master channel 1, and member channels 2 to 16.
#[derive(Clone, Copy)]
pub(super) struct MpeZone {
    /// Whether notes go to member channels. Follows the switch of the track.
    pub(super) is_open: bool,
    /// Whether this is the last block before that changes, in which everything ends.
    pub(super) closes: bool,
    /// Whether receivers are still to be told about the zone.
    pub(super) needs_setup: bool,
    /// Oldest first.
    voices: Voices,
    pub(super) sounding: Sounding,
    /// Samples rendered so far. Unlike the song position, it never goes back.
    clock: u64,
    /// Notes from outside, which hold their channels.
    live: ChannelNotes,
    /// Those of `MIDI From`, and what that was. Their ends are not heard when it changes, or when
    /// the track is no longer monitored.
    keys: ChannelNotes,
    input: Option<(RtMidiInputSource, Option<usize>)>,
    /// Whether the last block went where `MIDI To` points to.
    was_delivered: bool,
}

impl MpeZone {
    pub(super) fn new(is_open: bool) -> Self {
        Self {
            is_open,
            closes: false,
            needs_setup: true,
            voices: Voices::default(),
            sounding: Sounding::default(),
            clock: 0,
            live: ChannelNotes::default(),
            keys: ChannelNotes::default(),
            input: None,
            was_delivered: false,
        }
    }

    /// Whether others would keep a note or a bent channel if nothing more was sent.
    pub(super) fn is_dirty(&self) -> bool {
        self.is_open && !self.sounding.is_empty()
    }

    /// Take note of what was played from outside.
    fn hear(&mut self, event: &MidiEvent) {
        self.live.follow(event.kind);
        self.sounding.follow_expression(event.kind);
        let is_expression = ExpressionKind::of_message(event.kind).is_some();
        if is_expression || !matches!(event.kind, MidiEventKind::ControlChange { .. }) {
            self.sounding.channels[usize::from(event.kind.channel())].used_at =
                self.clock + u64::from(event.sample_offset);
        }
    }

    /// The one with the fewest notes, and of those the one that was not used for longest. From the
    /// last one down, as controllers count up from the first.
    fn pick_channel(&self, pitch: u8) -> u8 {
        let best = MPE_MEMBER_CHANNELS.rev().min_by_key(|&channel| {
            let voices = || self.voices.iter().filter(move |v| v.channel == channel);
            // Two notes of the same pitch would end together.
            let has_pitch = self.live.has(channel, pitch) || voices().any(|v| v.pitch == pitch);
            let count = self.live.count(channel) + voices().count();
            (has_pitch, count, self.sounding.channels[usize::from(channel)].used_at)
        });
        best.unwrap_or(MPE_MEMBER_CHANNELS.start)
    }
}

fn note_off(channel: u8, note: u8) -> MidiEventKind {
    MidiEventKind::NoteOff { channel, note, velocity: 0 }
}

/// Set a registered parameter: 0 is the range of the pitch bend, 6 the number of member channels.
fn push_rpn(mut push: impl FnMut(MidiEventKind), channel: u8, number: u8, value: u8) {
    for (controller, value) in [(101, 0), (100, number), (6, value)] {
        push(MidiEventKind::ControlChange { channel, controller, value });
    }
}

/// Whether this sets a parameter, as [`push_rpn`] does.
pub(super) fn sets_parameter(kind: MidiEventKind) -> bool {
    matches!(kind, MidiEventKind::ControlChange { controller: 6 | 38 | 96..=101, .. })
}

fn push_at(sample_offset: u32, events: &mut Vec<MidiEvent>) -> impl FnMut(MidiEventKind) {
    move |kind| {
        push_midi(events, MidiEvent { sample_offset, kind }, true);
    }
}

pub(super) fn is_all_notes_off(kind: MidiEventKind) -> bool {
    matches!(kind, MidiEventKind::ControlChange { controller: 123, .. })
}

fn drop_note_ons(events: &mut Vec<MidiEvent>) {
    events.retain(|event| !matches!(event.kind, MidiEventKind::NoteOn { .. }));
}

/// In the last block before the switch takes effect, end the `notes` that a MIDI effect has played
/// in place of those of the track. It gets the ends of the latter only.
pub(super) fn end_replaced_notes(
    events: &mut Vec<MidiEvent>,
    notes: ChannelNotes,
    frames: usize,
) {
    drop_note_ons(events);
    let mut push = push_at(frames as u32 - 1, events);
    notes.iter().for_each(|(channel, note)| push(note_off(channel, note)));
}

/// Move an auditioned note to a member channel, without the expression of the last note there.
pub(super) fn audition_mpe(kind: MidiEventKind, events: &mut Vec<MidiEvent>) {
    let mut push = push_at(0, events);
    if matches!(kind, MidiEventKind::NoteOn { .. }) {
        for expression in ExpressionKind::ALL {
            push(expression.message(AUDITION_CHANNEL, neutral(expression)));
        }
    }
    push(kind.with_channel(AUDITION_CHANNEL));
}

impl AudioGraph {
    /// Have all tracks follow their switch, and find out which get MIDI that stems from MPE.
    pub(super) fn update_mpe(&mut self) {
        let mut is_found = false;
        for track in &mut self.tracks {
            track.follow_mpe_switch();
            track.hears_mpe = false;
            is_found |= track.has_mpe();
        }
        // From track to track, until there are no more.
        while std::mem::take(&mut is_found) {
            for idx in 0..self.tracks.len() {
                let ResolvedRouting { midi_in_track_idx, midi_out_track_idx, .. } =
                    self.tracks[idx].resolved;
                for (from, to) in [(midi_in_track_idx, Some(idx)), (Some(idx), midi_out_track_idx)] {
                    if let (Some(from), Some(to)) = (from, to)
                        && self.tracks[from].has_mpe()
                        && !self.tracks[to].hears_mpe
                    {
                        self.tracks[to].hears_mpe = true;
                        is_found = true;
                    }
                }
            }
        }
    }
}

impl TrackNode {
    #[inline]
    pub(super) fn is_mpe(&self) -> bool {
        self.state.routing.mpe && self.state.kind == TrackKind::Midi
    }

    /// Whether the MIDI of the track is MPE, or some of it was before it got there.
    pub(super) fn has_mpe(&self) -> bool {
        self.mpe.is_open || self.mpe.closes || self.hears_mpe
    }

    /// If something has to end first, there is one more block as before.
    fn follow_mpe_switch(&mut self) {
        let is_switched = self.mpe.is_open != self.is_mpe();
        let has_ends =
            self.mpe.is_open || self.has_active_notes() || !self.mpe.live.is_empty();
        // Devices that are bypassed would miss it.
        self.mpe.closes = is_switched && has_ends && self.is_midi_heard();
        if is_switched && !has_ends {
            self.mpe = MpeZone::new(self.is_mpe());
        }
    }

    /// Whether the graph has to go on for others to hear the end of what the track played.
    pub(super) fn has_mpe_to_end(&self) -> bool {
        self.is_midi_heard() && (self.mpe.is_dirty() || self.mpe.is_open && !self.is_mpe())
    }

    /// Tell receivers about the zone, if they don't know.
    pub(super) fn set_up_mpe(&mut self, events: &mut Vec<MidiEvent>, is_delivered: bool) {
        // Behind `MIDI To`, nothing was heard while the track was muted.
        self.mpe.needs_setup |= is_delivered && !self.mpe.was_delivered;
        let is_due = self.mpe.is_open && !self.mpe.closes && self.mpe.needs_setup;
        if !(is_due && self.is_midi_heard()) {
            return;
        }
        self.mpe.needs_setup = false;
        let mut push = push_at(0, events);
        push_rpn(&mut push, MPE_MASTER_CHANNEL, 6, MPE_MEMBER_CHANNELS.len() as u8);
        for channel in MPE_MEMBER_CHANNELS {
            push_rpn(&mut push, channel, 0, MPE_BEND_RANGE as u8);
        }
        // A new receiver does not know how notes that sound already are bent.
        for voice in self.mpe.voices.iter() {
            self.mpe.sounding.channels[usize::from(voice.channel)].sent = [UNKNOWN; 3];
        }
    }

    /// End the notes of clips at the start of the block.
    pub(super) fn end_voices(&mut self, events: &mut Vec<MidiEvent>) {
        let zone = &mut self.mpe;
        for voice in zone.voices.iter() {
            push_at(0, events)(voice.note_off());
            self.active_notes.set(voice.channel, voice.pitch, false);
            zone.sounding.channels[usize::from(voice.channel)].used_at = zone.clock;
        }
        zone.voices.len = 0;
    }

    /// Before `incoming`, the events of `MIDI From`, are played: end the keys whose own end is not
    /// going to be heard.
    pub(super) fn follow_keys(
        &mut self,
        events: &mut Vec<MidiEvent>,
        incoming: &[MidiEvent],
        is_monitoring: bool,
    ) {
        let input = is_monitoring.then_some((self.state.routing.midi_in, self.state.midi_in_port));
        if std::mem::replace(&mut self.mpe.input, input) != input {
            let mut push = push_at(0, events);
            let keys = std::mem::take(&mut self.mpe.keys);
            keys.iter().for_each(|(channel, note)| push(note_off(channel, note)));
        }
        if is_monitoring {
            incoming.iter().for_each(|event| self.mpe.keys.follow(event.kind));
        }
    }

    /// Take note of `events[first..]`, which are played from outside. In the last block before the
    /// switch takes effect, that ends too.
    pub(super) fn follow_live(&mut self, events: &mut Vec<MidiEvent>, first: usize, frames: usize) {
        events[first..].iter().for_each(|event| self.mpe.hear(event));
        if !self.mpe.closes {
            return;
        }
        drop_note_ons(events);
        self.sort_mpe(events);
        let end = frames as u32 - 1;
        let mut push = push_at(end, events);
        self.mpe.live.iter().for_each(|(channel, note)| push(note_off(channel, note)));
        drop(push);
        if self.mpe.is_open {
            self.mpe.sounding.unbend(push_at(end, events));
            push_rpn(push_at(end, events), MPE_MASTER_CHANNEL, 6, 0);
        }
    }

    /// Several tracks and clips may set the same channel, and what comes last counts.
    fn sort_mpe(&mut self, events: &mut [MidiEvent]) {
        sort_midi(events, |event| event.sample_offset);
        events.iter().for_each(|event| self.mpe.sounding.follow_expression(event.kind));
    }

    /// Add the notes of clips and their expression to `events`.
    pub(super) fn play_mpe(
        &mut self,
        events: &mut Vec<MidiEvent>,
        block: &Block,
        plays_clips: bool,
    ) {
        // Devices that are bypassed still have to hear the end of their notes afterwards.
        if self.mpe.closes || !self.is_midi_heard() {
            self.mpe.clock += block.frames as u64;
            return;
        }
        for voice in self.mpe.voices.iter_mut() {
            voice.is_seen = false;
            voice.off = block.start;
        }
        let sample_rate = block.context.sample_rate;
        let mut starts = None::<Voices>;
        if plays_clips {
            let (rng, bpm) = (block.midi_rng_generation, block.context.bpm);
            for_each_note(&self.state.clips, block.start, block.end, sample_rate, bpm, |n| {
                let note = Voice {
                    clip: n.clip_id,
                    iter: n.iter,
                    start_beat: n.note.start_beat,
                    pitch: n.note.pitch & 0x7F,
                    release_velocity: n.note.release_velocity,
                    channel: 0,
                    is_seen: true,
                    clip_idx: n.clip_idx,
                    note_idx: n.note_idx,
                    origin_beat: n.origin_beat,
                    on: n.on,
                    off: n.off,
                };
                if n.on >= block.start && n.on < block.end {
                    if n.triggers(rng) {
                        let starts = starts.get_or_insert_default();
                        let index = starts.partition_point(|start| start.on <= note.on);
                        starts.insert(index, note);
                    }
                } else if n.on < block.start && n.off >= block.start {
                    let mut voices = self.mpe.voices.iter_mut();
                    if let Some(voice) = voices.find(|v| !v.is_seen && v.is_same_note(&note)) {
                        *voice = Voice { channel: voice.channel, ..note };
                    }
                }
            });
        }

        let tick = (sample_rate / EXPRESSION_RATE).round().max(1.0) as u64;
        let mut player = Player {
            clips: &self.state.clips,
            zone: &mut self.mpe,
            active_notes: &mut self.active_notes,
            events,
            block,
            tick,
            next_tick: block.start.next_multiple_of(tick),
        };
        for &start in starts.iter().flat_map(|starts| starts.iter()) {
            player.advance(start.on);
            player.start(start);
        }
        player.advance(block.end - 1);
        self.sort_mpe(events);
        self.mpe.clock += block.frames as u64;
    }

    /// Follow what others hear of the track in this block. Adds the end of all notes if it is the
    /// last one for `MIDI To`; `is_delivered` tells whether it gets the notes of this block.
    /// Returns whether it is.
    pub(super) fn follow_outside(
        &mut self,
        events: &mut Vec<MidiEvent>,
        is_delivered: bool,
        frames: usize,
    ) -> bool {
        let is_last = self.mpe.was_delivered && !is_delivered;
        self.mpe.was_delivered = is_delivered;
        let is_heard = is_delivered || self.resolved.midi_tapped;
        let sounding = &mut self.mpe.sounding;
        if is_heard || is_last {
            events.iter().for_each(|event| sounding.notes.follow(event.kind));
        }
        if is_last {
            sounding.end(push_at(frames as u32 - 1, events));
        }
        if is_last || !is_heard {
            sounding.notes = ChannelNotes::default();
        }
        is_last
    }

    /// End everything in the first block that the track has nothing to do in.
    pub(super) fn stop_mpe(&mut self, midi: &mut TrackMidi) {
        let MpeZone { is_open, closes, ref voices, ref sounding, .. } = self.mpe;
        let has_ends = is_open
            && self.is_midi_heard()
            && (closes || !sounding.is_empty() || !voices.is_empty());
        if has_ends {
            midi.events.clear();
            sounding.end(push_at(0, &mut midi.events));
            if closes {
                push_rpn(push_at(0, &mut midi.events), MPE_MASTER_CHANNEL, 6, 0);
            }
            midi.last.extend(&midi.events);
            self.output.keeps_channels = true;
            self.deliver_midi();
            self.active_notes = ChannelNotes::default();
        }
        if has_ends || closes {
            self.mpe = MpeZone::new(self.is_mpe());
        }
    }
}

/// Sends the notes of one block in order of time.
struct Player<'a> {
    clips: &'a [daw_core::Clip],
    zone: &'a mut MpeZone,
    active_notes: &'a mut ChannelNotes,
    events: &'a mut Vec<MidiEvent>,
    block: &'a Block<'a>,
    /// Samples between two values of expression.
    tick: u64,
    next_tick: u64,
}

impl Player<'_> {
    fn push(&mut self, at: u64, kind: MidiEventKind) -> bool {
        let sample_offset = (at - self.block.start) as u32;
        push_midi(self.events, MidiEvent { sample_offset, kind }, true)
    }

    /// Without what the ends of all notes take.
    fn room(&self) -> usize {
        self.events.capacity().saturating_sub(self.events.len() + self.zone.voices.len())
    }

    /// End notes and send expression up to and including song position `to`.
    fn advance(&mut self, to: u64) {
        loop {
            let ends = self.zone.voices.iter().enumerate().map(|(index, v)| (v.off, index));
            let end = ends.min().filter(|&(off, _)| off <= to.min(self.next_tick));
            if let Some((off, index)) = end {
                self.release(index, off);
            } else if self.next_tick <= to {
                self.express(self.next_tick);
                self.next_tick += self.tick;
            } else {
                break;
            }
        }
        self.settle(to);
    }

    fn start(&mut self, mut voice: Voice) {
        if self.zone.voices.len() == MAX_VOICES {
            self.release(0, voice.on);
        }
        voice.channel = self.zone.pick_channel(voice.pitch);
        let is_taken = |v: &Voice| (v.channel, v.pitch) == (voice.channel, voice.pitch);
        if let Some(index) = self.zone.voices.iter().position(is_taken) {
            self.release(index, voice.on);
        }
        // Its expression, its start and its end.
        if self.room() < ExpressionKind::ALL.len() + 2 {
            return;
        }
        let clip = &self.clips[voice.clip_idx];
        // Not from the sample it starts at, which may be a little before a jump of the envelope.
        let beat = (clip.start_beat - voice.origin_beat).max(0.0);
        for kind in ExpressionKind::ALL {
            self.send(kind, voice.channel, self.value(kind, &voice, beat), voice.on);
        }
        let Some(note) = self.note(&voice) else {
            return;
        };
        let (channel, velocity) = (voice.channel, note.velocity);
        self.push(voice.on, MidiEventKind::NoteOn { channel, note: voice.pitch, velocity });
        self.active_notes.set(voice.channel, voice.pitch, true);
        self.zone.sounding.channels[usize::from(channel)].used_at = self.clock_at(voice.on);
        self.zone.voices.insert(self.zone.voices.len(), voice);
    }

    fn release(&mut self, index: usize, at: u64) {
        let voice = self.zone.voices[index];
        if self.push(at, voice.note_off()) {
            self.zone.voices.remove(index);
            self.active_notes.set(voice.channel, voice.pitch, false);
            self.zone.sounding.channels[usize::from(voice.channel)].used_at = self.clock_at(at);
        } else {
            // Then in the next block, which no longer has the note.
            self.zone.voices[index].off = u64::MAX;
        }
    }

    /// Send what has changed. On a channel that notes share, the newest decides.
    fn express(&mut self, at: u64) {
        let beat = samples_to_beats(at, self.block.context.sample_rate, self.block.context.bpm);
        let mut done = 0u16;
        for index in (0..self.zone.voices.len()).rev() {
            let voice = self.zone.voices[index];
            if !voice.is_seen || done & (1 << voice.channel) != 0 {
                continue;
            }
            done |= 1 << voice.channel;
            for kind in ExpressionKind::ALL {
                let raw = self.value(kind, &voice, beat - voice.origin_beat);
                let sent = self.zone.sounding.channels[usize::from(voice.channel)].sent[kind as usize];
                if raw != sent && self.room() > NOTE_RESERVE {
                    self.send(kind, voice.channel, raw, at);
                }
            }
        }
    }

    /// Bring channels back to neutral that have not been used for a while.
    fn settle(&mut self, to: u64) {
        let wait = (SETTLE_SECS * self.block.context.sample_rate) as u64;
        for channel in MPE_MEMBER_CHANNELS {
            let state = self.zone.sounding.channels[usize::from(channel)];
            let due = state.used_at + wait;
            if state.is_neutral()
                || due > self.clock_at(to)
                || !self.zone.live.is_channel_empty(channel)
                || self.zone.voices.iter().any(|v| v.channel == channel)
                || self.room() <= NOTE_RESERVE
            {
                continue;
            }
            let at = self.block.start + due.saturating_sub(self.zone.clock);
            for kind in ExpressionKind::ALL {
                self.push(at, kind.message(channel, neutral(kind)));
            }
            self.zone.sounding.channels[usize::from(channel)].sent = ExpressionKind::ALL.map(neutral);
        }
    }

    fn clock_at(&self, position: u64) -> u64 {
        self.zone.clock + (position - self.block.start)
    }

    fn send(&mut self, kind: ExpressionKind, channel: u8, raw: u16, at: u64) {
        if self.push(at, kind.message(channel, raw)) {
            self.zone.sounding.channels[usize::from(channel)].sent[kind as usize] = raw;
        }
    }

    /// `beat` counts from the start of the note.
    fn value(&self, kind: ExpressionKind, voice: &Voice, beat: f64) -> u16 {
        let expression = self.note(voice).and_then(|note| note.expression.as_deref());
        kind.to_midi(expression.map_or(kind.neutral(), |e| e.value_at(kind, beat)))
    }

    /// As it is in this block, if the voice has been seen in it.
    fn note(&self, voice: &Voice) -> Option<&daw_core::MidiNote> {
        match &self.clips.get(voice.clip_idx)?.kind {
            ClipKind::Midi(midi) => midi.notes.stats().sorted.get(voice.note_idx),
            ClipKind::Audio(_) => None,
        }
    }
}
