//! Renders a track for one block.
//!
//! First [`Renderer::collect_inputs`] reads what the track takes from others, which are done by
//! then. [`TrackNode::render`] does the rest with nothing but what belongs to the track. What
//! leaves it is noted in [`TrackOutput`]: tracks and returns after it read that, and `mix.rs`
//! passes the rest on in the order of the tracks. So no track ever writes to another, and those
//! that do not need each other render at the same time.

use super::*;
use crate::workers::{TaskSet, Tasks};

/// What is the same for all tracks during a block.
#[derive(Clone, Copy)]
pub(super) struct Block<'a> {
    pub(super) frames: usize,
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) sample_rate: u32,
    pub(super) is_recording: bool,
    pub(super) midi_rng_generation: u64,
    /// How far mute and solo fade per sample.
    pub(super) ramp_step: f32,
    pub(super) ballistics: Ballistics,
    pub(super) watched_track: Option<TrackId>,
    pub(super) scopes: &'a Scopes,
    pub(super) context: ProcessContext,
}

/// How to look at what devices put out, and where to leave it.
#[derive(Clone, Copy)]
pub(super) struct Watch<'a> {
    pub(super) ballistics: &'a Ballistics,
    pub(super) scopes: &'a Scopes,
}

impl Block<'_> {
    /// `None` if nobody looks at the devices of `track`.
    pub(super) fn watch(&self, track: TrackId) -> Option<Watch<'_>> {
        let watch = Watch { ballistics: &self.ballistics, scopes: self.scopes };
        (self.watched_track == Some(track)).then_some(watch)
    }
}

/// Where the signal a track rendered in this block goes.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct TrackOutput {
    /// `signal` goes to the master or the hardware output.
    pub(super) to_main: bool,
    /// `signal` goes to the returns the track sends to.
    pub(super) to_returns: bool,
    /// `post_mixer` goes to the track set as `Audio To`.
    pub(super) to_track: bool,
    /// The MIDI goes to the track set as `MIDI To`.
    pub(super) midi_to_track: bool,
    /// The MIDI goes to the device set as `MIDI To`.
    pub(super) midi_to_device: bool,
    /// The MIDI is MPE, and leaves on the channels it has. Else, `MIDI To` has one for all.
    pub(super) keeps_channels: bool,
    /// `input` is to be recorded.
    pub(super) records_audio: bool,
    /// The MIDI in `recorded` is to be recorded.
    pub(super) records_midi: bool,
}

impl AudioGraph {
    /// Find out which tracks are heard, and which are only needed by a soloed track they feed.
    pub(super) fn update_audibility(&mut self) {
        let any_soloed = self.tracks.iter().any(|t| t.state.soloed);
        for t in &mut self.tracks {
            t.audible = !t.eff_muted() && (!any_soloed || t.state.soloed);
            t.produces_signal = t.audible;
        }
        if !any_soloed {
            return;
        }
        // From the last track to the first, so that each is done before the tracks that feed it.
        let mut solo_needed = [false; MAX_TRACKS];
        for order_pos in (0..self.track_order_len).rev() {
            let u = self.track_order[order_pos];
            let track = &self.tracks[u];
            let r = &track.resolved;
            let feeds_needed = [r.audio_out_track_idx, r.midi_out_track_idx]
                .into_iter()
                .flatten()
                .any(|dst| solo_needed[dst]);
            if track.eff_muted() || !(solo_needed[u] || track.state.soloed || feeds_needed) {
                continue;
            }
            solo_needed[u] = true;
            for src in [r.audio_in_track_idx, r.midi_in_track_idx].into_iter().flatten() {
                solo_needed[src] = true;
            }
        }
        for (track, needed) in self.tracks.iter_mut().zip(solo_needed) {
            track.produces_signal |= needed && !track.eff_muted();
        }
    }
}

/// Renders tracks and returns, on several threads if need be.
pub(super) struct Renderer<'a> {
    pub(super) block: Block<'a>,
    pub(super) any_return_soloed: bool,
    /// The track of each task. The tasks after those are the returns.
    pub(super) track_order: &'a [usize],
    pub(super) senders: &'a [TaskSet; MAX_RETURNS],
    pub(super) tracks: Cells<'a, TrackNode>,
    pub(super) buses: TrackBusCells<'a>,
    pub(super) midi: Cells<'a, TrackMidi>,
    pub(super) returns: Cells<'a, TrackNode>,
    pub(super) return_buses: StereoCells<'a>,
    pub(super) return_midi: Cells<'a, TrackMidi>,
    /// What came in from the hardware during this block.
    pub(super) audio_in: [HardwareInput<'a>; MAX_AUDIO_IN_SLOTS],
    pub(super) midi_in: &'a [IncomingMidiEvent],
}

/// Interleaved samples of an audio input.
#[derive(Clone, Copy)]
pub(super) struct HardwareInput<'a> {
    pub(super) samples: &'a [f32],
    pub(super) channels: usize,
}

impl Tasks for Renderer<'_> {
    unsafe fn run(&self, index: usize) {
        let frames = self.block.frames;
        // SAFETY: only this task uses this track or return, except for tasks that wait for this
        // one or that this one waited for.
        unsafe {
            if let Some(&track_idx) = self.track_order.get(index) {
                let mut cost = self.tracks.get(track_idx).cost;
                cost.measure(frames, || self.render_track(track_idx));
                self.tracks.get_mut(track_idx).cost = cost;
            } else {
                let ret_idx = index - self.track_order.len();
                let mut cost = self.returns.get(ret_idx).cost;
                cost.measure(frames, || self.render_return(ret_idx));
                self.returns.get_mut(ret_idx).cost = cost;
            }
        }
    }
}

impl Renderer<'_> {
    /// # Safety
    /// See [`Tasks::run`].
    unsafe fn render_track(&self, track_idx: usize) {
        let frames = self.block.frames;
        // SAFETY: these belong to the track.
        let (track, mut audio, midi) = unsafe {
            (
                self.tracks.get_mut(track_idx),
                self.buses.get_mut(track_idx, frames),
                self.midi.get_mut(track_idx),
            )
        };
        // SAFETY: passed on.
        unsafe { self.collect_inputs(track, &mut audio, midi) };
        track.render(audio, midi, &self.block);
    }

    /// Copy what other tracks and the hardware have for `track` into its own buffers.
    ///
    /// # Safety
    /// See [`Tasks::run`]. Reads only from tracks that `track` takes a signal from, all of which
    /// are done, or in a routing loop wait for this one.
    unsafe fn collect_inputs(
        &self,
        track: &mut TrackNode,
        audio: &mut TrackAudio<'_>,
        midi: &mut TrackMidi,
    ) {
        let frames = self.block.frames;
        let is_mpe = track.mpe.is_open;
        let mut feed = track.resolved.first_midi_feed;
        while let Some(src_idx) = feed {
            let (src, src_midi) = unsafe { (self.tracks.get(src_idx), self.midi.get(src_idx)) };
            src.pass_midi_on(&src_midi.last, &mut midi.routed, is_mpe, track.has_mpe());
            feed = src.resolved.next_midi_feed;
        }

        if !track.has_work(&self.block) {
            return;
        }

        let mut feed = track.resolved.first_audio_feed;
        while let Some(src_idx) = feed {
            let src = unsafe { self.tracks.get(src_idx) };
            if src.output.to_track {
                audio.in_bus.add(unsafe { self.buses.post_mixer.get(src_idx, frames) });
            }
            feed = src.resolved.next_audio_feed;
        }

        if !(track.is_monitoring() || track.is_recorded(&self.block)) {
            return;
        }
        let routing = &track.state.routing;
        match track.state.kind {
            TrackKind::Audio => {
                audio.input.clear();
                match routing.audio_in {
                    RtAudioInputSource::ExtIn | RtAudioInputSource::Device => {
                        let slot = track.resolved.audio_in_slot;
                        if let Some(input) = slot.and_then(|idx| self.audio_in.get(idx)) {
                            mix_ext_audio_in(
                                input.samples,
                                input.channels,
                                routing.audio_in_channel,
                                audio.input.left,
                                audio.input.right,
                                frames,
                            );
                        }
                    }
                    RtAudioInputSource::Track(_) => {
                        if let Some(src) = track.resolved.audio_in_track_idx {
                            let tap = match routing.audio_in_tap {
                                TrackTapPoint::PreFx => &self.buses.pre_fx,
                                TrackTapPoint::PostFx => &self.buses.post_fx,
                                TrackTapPoint::PostMixer => &self.buses.post_mixer,
                            };
                            audio.input.add(unsafe { tap.get(src, frames) });
                        }
                    }
                    RtAudioInputSource::NoInput => {}
                }
            }
            TrackKind::Midi => {
                let incoming = &mut midi.incoming;
                incoming.clear();
                // Each channel has a note of its own.
                let channel = if is_mpe { MidiChannelFilter::All } else { routing.midi_in_channel };
                let port = match routing.midi_in {
                    RtMidiInputSource::NoInput => return,
                    RtMidiInputSource::Track(_) => {
                        if let Some(src_idx) = track.resolved.midi_in_track_idx {
                            let src = unsafe { self.tracks.get(src_idx) };
                            let last = unsafe { &self.midi.get(src_idx).last };
                            let limit =
                                if track.has_mpe() { usize::MAX } else { MAX_LIVE_MIDI_EVENTS };
                            for ev in last.iter().take(limit) {
                                if let Some(kind) = src.midi_for(ev.kind, is_mpe, 0)
                                    && channel.matches_zero_based(kind.channel())
                                {
                                    push_midi(incoming, MidiEvent { kind, ..*ev }, is_mpe);
                                }
                            }
                        }
                        return;
                    }
                    RtMidiInputSource::AllIns => None,
                    RtMidiInputSource::Device => match track.state.midi_in_port {
                        Some(port) => Some(port),
                        None => return,
                    },
                };
                for ev in self.midi_in {
                    if port.is_none_or(|port| port == ev.port_idx)
                        && channel.matches_zero_based(ev.event.channel())
                        && (is_mpe || !ev.event.is_expression(false))
                    {
                        let event = MidiEvent { sample_offset: 0, kind: ev.event };
                        push_midi(incoming, event, is_mpe);
                    }
                }
            }
            TrackKind::Return | TrackKind::Master => {}
        }
    }

    /// # Safety
    /// See [`Tasks::run`]. Reads only from tracks that send to the return, which are done.
    unsafe fn render_return(&self, ret_idx: usize) {
        let frames = self.block.frames;
        // SAFETY: these belong to the return.
        let (ret, mut signal, midi) = unsafe {
            (
                self.returns.get_mut(ret_idx),
                self.return_buses.get_mut(ret_idx, frames),
                self.return_midi.get_mut(ret_idx),
            )
        };

        let mut has_audio = false;
        for position in self.senders[ret_idx].iter() {
            let track_idx = self.track_order[position];
            let track = unsafe { self.tracks.get(track_idx) };
            if !track.output.to_returns {
                continue;
            }
            for send_idx in 0..track.state.sends.len().min(MAX_RETURNS) {
                if track.resolved.send_return_idx[send_idx] != Some(ret_idx as u8) {
                    continue;
                }
                let amount = track.eff_send(send_idx);
                if amount <= 0.0 {
                    continue;
                }
                if !has_audio {
                    signal.clear();
                    has_audio = true;
                }
                let (left, right) = unsafe { self.buses.signal.get(track_idx, frames) };
                add_scaled(signal.left, left, amount);
                add_scaled(signal.right, right, amount);
            }
        }
        ret.render_return(signal, midi, has_audio, self.any_return_soloed, &self.block);
    }
}

impl TrackNode {
    #[inline]
    fn is_recorded(&self, block: &Block) -> bool {
        block.is_recording && self.state.armed
    }

    #[inline]
    fn is_ramping_out(&self) -> bool {
        self.mute_gain > 0.0 || self.route_gain > 0.0
    }

    #[inline]
    fn is_tapped_pre_mixer(&self) -> bool {
        self.resolved.pre_fx_tapped || self.resolved.post_fx_tapped
    }

    /// Whether anything of the track could be heard, recorded or read by another track.
    #[inline]
    fn has_work(&self, block: &Block) -> bool {
        self.produces_signal
            || self.devices.has_active()
            || self.is_monitoring()
            || self.is_recorded(block)
            || self.is_tapped_pre_mixer()
            || self.is_ramping_out()
    }

    /// 0-based.
    #[inline]
    pub(super) fn midi_out_channel(&self) -> u8 {
        self.state.routing.midi_out_channel.clamp(1, 16) - 1
    }

    /// What another track gets of an event that this one played. If only this one is MPE, just the
    /// notes, on one `channel`: their expression would bend all notes that have it. Never the setup
    /// of the zone: the other one has its own, which must not close with this one.
    fn midi_for(&self, kind: MidiEventKind, is_mpe: bool, channel: u8) -> Option<MidiEventKind> {
        if !self.output.keeps_channels {
            return Some(kind);
        }
        let is_dropped = sets_parameter(kind) || (!is_mpe && kind.is_expression(true));
        (!is_dropped).then(|| if is_mpe { kind } else { kind.with_channel(channel) })
    }

    /// Queue the MIDI of this block for the track set as `MIDI To`, if it goes there. `is_mpe` is
    /// about that track, and `has_mpe` about all it gets.
    pub(super) fn pass_midi_on(
        &self,
        last: &[MidiEvent],
        routed: &mut Vec<MidiEvent>,
        is_mpe: bool,
        has_mpe: bool,
    ) {
        if !self.output.midi_to_track {
            return;
        }
        let channel = self.midi_out_channel();
        let room = MAX_LIVE_MIDI_EVENTS.saturating_sub(routed.len());
        for ev in last.iter().take(if has_mpe { usize::MAX } else { room }) {
            if let Some(kind) = self.midi_for(ev.kind, is_mpe, channel) {
                let kind = if self.output.keeps_channels { kind } else { kind.with_channel(channel) };
                push_midi(routed, MidiEvent { kind, ..*ev }, is_mpe);
            }
        }
    }

    /// Have the MIDI of this block go to `MIDI To`.
    pub(super) fn deliver_midi(&mut self) {
        match self.state.routing.midi_out {
            RtMidiOutputDest::Device => self.output.midi_to_device = true,
            RtMidiOutputDest::Track(_) => self.output.midi_to_track = true,
            RtMidiOutputDest::NoOutput => {}
        }
    }

    fn render(&mut self, mut audio: TrackAudio<'_>, midi: &mut TrackMidi, block: &Block) {
        self.output = TrackOutput::default();
        if !self.has_work(block) {
            if self.resolved.post_mixer_tapped {
                audio.post_mixer.clear();
            }
            if self.resolved.has_in_bus_source {
                audio.in_bus.clear();
            }
            midi.last.clear();
            self.stop_mpe(midi);
            // Or they would all sound at once when the track is unmuted.
            self.live_midi_len = 0;
            midi.routed.clear();
            self.meter.fall(&block.ballistics);
            return;
        }

        let kind = self.state.kind;
        let has_devices = self.devices.has_active();
        let monitoring = self.is_monitoring();
        let recording = self.is_recorded(block);
        let mut signal = audio.signal;

        // `signal` holds whatever the previous block left until something is written to it.
        let mut cleared = false;
        let mut has_in_bus = false;
        if self.resolved.has_in_bus_source {
            has_in_bus = signal.take(audio.in_bus);
            cleared = true;
        }
        let mut has_audio = has_in_bus;

        let delivers_midi = kind == TrackKind::Midi
            && match self.state.routing.midi_out {
                RtMidiOutputDest::Device => self.audible,
                RtMidiOutputDest::Track(_) => self.produces_signal,
                RtMidiOutputDest::NoOutput => false,
            };
        self.output.keeps_channels = self.mpe.is_open;
        let played = self.active_notes;
        let flushed_all_notes_off =
            self.gather_midi(midi, monitoring, recording, delivers_midi, block.frames);

        // Recording captures the input before faders and devices, even with `MonitorMode::Off`.
        if kind == TrackKind::Audio && (monitoring || recording) {
            let has_input = self.state.routing.audio_in != RtAudioInputSource::NoInput;
            if monitoring && has_input {
                if !cleared {
                    signal.clear();
                    cleared = true;
                }
                add(signal.left, audio.input.left);
                add(signal.right, audio.input.right);
                has_audio = true;
            }
            if recording && (has_input || has_in_bus) {
                if has_in_bus {
                    if monitoring && has_input {
                        // Has both already.
                        audio.input.left.copy_from_slice(signal.left);
                        audio.input.right.copy_from_slice(signal.right);
                    } else {
                        add(audio.input.left, signal.left);
                        add(audio.input.right, signal.right);
                    }
                }
                self.output.records_audio = true;
            }
        }
        self.output.records_midi = recording && kind == TrackKind::Midi;

        // Clip playback (Ableton Live rules):
        // - Monitor::In: clips are always muted.
        // - Monitor::Auto: clips play back even when armed, and are only muted while actively recording.
        // - Monitor::Off: clips play back unless actively recording.
        // - Tracks with active devices keep receiving clips/MIDI even when muted/un-soloed so
        //   delays, reverbs, and synth notes stay seamless when unmuted/unsoloed (post-FX mute).
        // - Tracks ramping down keep rendering their audio for the 5ms fade-out.
        let monitor_in = self.state.routing.monitor == MonitorMode::In
            && self.state.routing.has_input(kind);
        let plays_clips = block.context.is_playing
            && (self.produces_signal
                || has_devices
                || self.is_tapped_pre_mixer()
                || self.is_ramping_out())
            && !monitor_in
            && !recording
            && !self.mpe.closes;
        if self.mpe.is_open {
            self.play_mpe(&mut midi.events, block, plays_clips);
        } else if plays_clips {
            match kind {
                TrackKind::Audio => {
                    has_audio |= mix_audio_clips(
                        &self.state.clips,
                        signal.left,
                        signal.right,
                        &mut cleared,
                        block.start,
                        block.end,
                        block.sample_rate,
                        block.context.bpm,
                    );
                }
                TrackKind::Midi => {
                    if self.is_midi_heard() {
                        collect_midi_events(
                            self,
                            &mut midi.events,
                            block.start,
                            block.end,
                            block.context.sample_rate,
                            block.context.bpm,
                            block.midi_rng_generation,
                        );
                    }
                }
                TrackKind::Return | TrackKind::Master => {}
            }
        }

        if self.resolved.pre_fx_tapped {
            if cleared {
                audio.pre_fx.copy_from(&signal);
            } else {
                audio.pre_fx.clear();
            }
        }

        if has_devices {
            if !cleared {
                signal.clear();
            }
            midi.from_device.is_mpe = self.mpe.is_open;
            let midi_replaced = self.devices.process_in_place(
                signal.left,
                signal.right,
                &mut midi.events,
                &mut midi.from_device,
                &block.context,
                flushed_all_notes_off,
                block.watch(self.state.id),
            );
            if midi_replaced && kind == TrackKind::Midi && !flushed_all_notes_off {
                self.follow_notes(&midi.events);
            }
            if midi_replaced && self.mpe.closes {
                end_replaced_notes(&mut midi.events, played, block.frames);
            }
            has_audio = true;
        }

        if self.resolved.post_fx_tapped {
            if has_audio {
                audio.post_fx.copy_from(&signal);
            } else {
                audio.post_fx.clear();
            }
        }

        if kind == TrackKind::Midi {
            if self.mpe.closes {
                // All notes have ended one by one, and receivers have others of their own.
                midi.events.retain(|event| !is_all_notes_off(event.kind));
            }
            let is_last = self.mpe.is_open
                && self.follow_outside(&mut midi.events, delivers_midi, block.frames);
            midi.last.clear();
            if self.resolved.midi_tapped {
                midi.last.extend(&midi.events);
            }
            if (delivers_midi || is_last) && !midi.events.is_empty() {
                self.deliver_midi();
            }
        }
        if self.mpe.closes {
            self.mpe = MpeZone::new(self.is_mpe());
        }

        self.apply_mixer(signal, audio.post_mixer, has_audio, block);
    }

    /// Put together the MIDI of a block, except for that of clips. Returns whether it ends all
    /// notes.
    fn gather_midi(
        &mut self,
        midi: &mut TrackMidi,
        monitoring: bool,
        recording: bool,
        delivers_midi: bool,
        frames: usize,
    ) -> bool {
        midi.events.clear();
        midi.recorded.clear();

        let is_mpe = self.mpe.is_open;
        // With MPE, devices that are bypassed get it once they are back.
        let flushed_all_notes_off = self.mpe.closes
            || (self.pending_all_notes_off && (!is_mpe || self.is_midi_heard()));
        if flushed_all_notes_off {
            self.flush_active_notes_to_midi(&mut midi.events);
        }
        self.set_up_mpe(&mut midi.events, delivers_midi);
        let first_live = midi.events.len();

        let plays_live = self.produces_signal || self.devices.has_active();
        if plays_live || recording {
            self.drain_live_midi_to(&mut midi.recorded);
            if plays_live {
                push_all_midi(&mut midi.events, &midi.recorded, is_mpe);
            }
        } else {
            self.live_midi_len = 0;
        }

        // From tracks that have this one as `MIDI To`.
        let plays_routed = plays_live || monitoring;
        if plays_routed || recording {
            let before = midi.recorded.len();
            push_all_midi(&mut midi.recorded, &midi.routed, is_mpe);
            if plays_routed {
                push_all_midi(&mut midi.events, &midi.recorded[before..], is_mpe);
            }
        }
        midi.routed.clear();

        if is_mpe {
            self.follow_keys(&mut midi.events, &midi.incoming, monitoring);
        }
        if self.state.kind == TrackKind::Midi && (monitoring || recording) {
            let before = midi.recorded.len();
            push_all_midi(&mut midi.recorded, &midi.incoming, is_mpe);
            if monitoring {
                push_all_midi(&mut midi.events, &midi.recorded[before..], is_mpe);
            }
        }
        self.follow_live(&mut midi.events, first_live, frames);
        flushed_all_notes_off
    }

    /// Keep track of the notes a MIDI effect plays instead of those of the track.
    fn follow_notes(&mut self, events: &[MidiEvent]) {
        let is_mpe = self.mpe.is_open;
        for ev in events {
            self.active_notes.follow(if is_mpe { ev.kind } else { ev.kind.with_channel(0) });
        }
    }

    /// Volume, pan, mute and solo. Leaves in `signal` what the master and the returns get, and in
    /// `post_mixer` what other tracks do.
    fn apply_mixer(
        &mut self,
        signal: StereoMut<'_>,
        mut post_mixer: StereoMut<'_>,
        has_audio: bool,
        block: &Block,
    ) {
        let target_mute = if self.audible { 1.0f32 } else { 0.0f32 };
        let target_route = if self.produces_signal { 1.0f32 } else { 0.0f32 };
        let mut cur_mute = self.mute_gain;
        let mut cur_route = self.route_gain;
        let active_mute = self.audible || cur_mute > 0.0;
        let active_route = self.produces_signal || cur_route > 0.0;
        let is_active = active_mute || active_route;

        if !has_audio {
            // Advance the ramps without going through the samples.
            self.mute_gain = advance_ramp(cur_mute, target_mute, block.ramp_step, block.frames);
            self.route_gain = advance_ramp(cur_route, target_route, block.ramp_step, block.frames);
            self.sync_gain_targets();
        }
        if !has_audio || !is_active {
            if self.resolved.post_mixer_tapped {
                post_mixer.clear();
            }
            self.meter.fall(&block.ballistics);
            return;
        }

        let (mut gain_l, mut gain_r, step_l, step_r) = self.gain_ramp(block.frames);
        let settled = step_l == 0.0
            && step_r == 0.0
            && cur_mute == target_mute
            && cur_route == target_route;
        let is_master_out = matches!(self.state.routing.audio_out, AudioOutputDest::Master);

        if settled && active_mute && !self.resolved.post_mixer_tapped && is_master_out {
            let eff_gl = gain_l * cur_mute;
            let eff_gr = gain_r * cur_mute;
            for (t_l, t_r) in signal.left.iter_mut().zip(signal.right.iter_mut()) {
                *t_l *= eff_gl;
                *t_r *= eff_gr;
            }
            self.meter.measure(signal.left, signal.right, &block.ballistics);
        } else {
            let (t_l, t_r) = (signal.left, signal.right);
            let (out_l, out_r) = (post_mixer.left, post_mixer.right);
            for i in 0..block.frames {
                cur_mute = step_ramp(cur_mute, target_mute, block.ramp_step);
                cur_route = step_ramp(cur_route, target_route, block.ramp_step);
                gain_l += step_l;
                gain_r += step_r;
                let base_l = t_l[i] * gain_l;
                let base_r = t_r[i] * gain_r;
                let routed_l = base_l * cur_route;
                let routed_r = base_r * cur_route;
                out_l[i] = routed_l;
                out_r[i] = routed_r;
                t_l[i] = base_l * cur_mute;
                t_r[i] = base_r * cur_mute;
            }
            self.meter.measure(out_l, out_r, &block.ballistics);
            self.mute_gain = cur_mute;
            self.route_gain = cur_route;
            self.output.to_track = active_route && self.resolved.audio_out_track_idx.is_some();
        }
        self.output.to_main = active_mute;
        self.output.to_returns = active_mute;
    }
}
