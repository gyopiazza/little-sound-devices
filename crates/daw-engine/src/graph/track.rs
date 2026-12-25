//! A track while it plays: its gains, MIDI and meters.

use super::*;

/// Maximum number of queued live MIDI audition events per track per block (inline, zero alloc).
pub(super) const MAX_LIVE_MIDI_EVENTS: usize = 32;
/// Maximum number of external MIDI events drained per audio block.
pub(super) const MAX_EXT_MIDI_PER_BLOCK: usize = 256;
/// Maximum hardware channels supported for direct `Ext. Out` / `Ext. In`.
pub const MAX_HW_CHANNELS: usize = 16;
/// Click-free mute/solo linear gain ramp duration in seconds (5 ms).
pub(super) const MUTE_RAMP_SECS: f32 = 0.005;

/// Pre-resolved per-track routing indices recomputed only when topology changes
/// (`SyncTracks` / `SetTrackRouting`), giving O(1) routing lookups in `process_chunk`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ResolvedRouting {
    pub(super) audio_in_slot: Option<usize>,
    pub(super) audio_in_track_idx: Option<usize>,
    pub(super) audio_out_track_idx: Option<usize>,
    pub(super) midi_in_track_idx: Option<usize>,
    pub(super) midi_out_track_idx: Option<usize>,
    /// The return each of `state.sends` goes to.
    pub(super) send_return_idx: [Option<u8>; MAX_RETURNS],
    /// Whether other tracks read what this one plays at that point.
    pub(super) pre_fx_tapped: bool,
    pub(super) post_fx_tapped: bool,
    pub(super) post_mixer_tapped: bool,
    pub(super) midi_tapped: bool,
    /// Whether other tracks have this one as `Audio To`.
    pub(super) has_in_bus_source: bool,
    /// The first of the tracks rendered before this one that have it as `Audio To`, in the order
    /// they are rendered. Each has the one after it in `next_audio_feed`.
    pub(super) first_audio_feed: Option<usize>,
    pub(super) next_audio_feed: Option<usize>,
    /// The same for `MIDI To`.
    pub(super) first_midi_feed: Option<usize>,
    pub(super) next_midi_feed: Option<usize>,
    /// Whether `Audio To` and `MIDI To` are rendered before this track, in a routing loop. They
    /// get the signal in the next block.
    pub(super) audio_out_is_late: bool,
    pub(super) midi_out_is_late: bool,
}

pub(super) struct TrackNode {
    pub(super) state: TrackRuntimeState,
    pub(super) devices: DeviceChain,
    pub(super) resolved: ResolvedRouting,
    /// Whether the track is heard in the current block, considering mute and solo.
    pub(super) audible: bool,
    /// Whether it is, or feeds a soloed track.
    pub(super) produces_signal: bool,
    /// What the current block rendered.
    pub(super) output: TrackOutput,
    pub(super) cost: Cost,
    /// Click-free smoothed output gain for Master/ExtOut/Sends (`0.0..=1.0`).
    pub(super) mute_gain: f32,
    /// Click-free smoothed routing gain for inter-track feeds (`0.0..=1.0`).
    pub(super) route_gain: f32,
    /// 128-bit bitset tracking currently sounding MIDI notes (0..=127) for clean NoteOff on Stop/Seek.
    pub(super) active_notes: [u64; 2],
    pub(super) pending_all_notes_off: bool,
    pub(super) live_midi: [Option<MidiEventKind>; MAX_LIVE_MIDI_EVENTS],
    pub(super) live_midi_len: usize,
    /// MIDI events pushed to this track from another track's `MidiOutputDest::Track`.
    pub(super) routed_midi: [Option<MidiEvent>; MAX_LIVE_MIDI_EVENTS],
    pub(super) routed_midi_len: usize,
    /// Snapshot of MIDI events processed by this track in the current block (for `MidiInputSource::Track`).
    pub(super) last_midi: [Option<MidiEvent>; MAX_LIVE_MIDI_EVENTS],
    pub(super) last_midi_len: usize,
    /// Automation overrides for the current block (`None` = manual mixer value).
    pub(super) auto_volume: Option<f32>,
    pub(super) auto_pan: Option<f32>,
    pub(super) auto_muted: Option<bool>,
    /// Send level overrides indexed like `state.sends`.
    pub(super) auto_sends: [Option<f32>; MAX_RETURNS],
    /// Last normalized value pushed to each device-parameter lane (NaN = not yet sent).
    pub(super) auto_last_sent: [f32; MAX_AUTOMATION_LANES],
    pub(super) auto_engaged: bool,
    /// Volume x pan output gains reached at the end of the previous block, ramped
    /// per-sample toward the new target so fader moves and automation never zipper.
    pub(super) gain_l: f32,
    pub(super) gain_r: f32,
    pub(super) gain_init: bool,
    /// Smoothed meter levels (~180ms decay) maintained on the RT thread.
    pub(super) meter_l: f32,
    pub(super) meter_r: f32,
}

impl TrackNode {
    pub(super) fn new(state: TrackRuntimeState) -> Self {
        let initial_gain = if state.muted { 0.0 } else { 1.0 };
        Self {
            state,
            devices: DeviceChain::new(),
            resolved: ResolvedRouting::default(),
            audible: false,
            produces_signal: false,
            output: TrackOutput::default(),
            cost: Cost::default(),
            mute_gain: initial_gain,
            route_gain: initial_gain,
            active_notes: [0, 0],
            pending_all_notes_off: false,
            live_midi: [None; MAX_LIVE_MIDI_EVENTS],
            live_midi_len: 0,
            routed_midi: [None; MAX_LIVE_MIDI_EVENTS],
            routed_midi_len: 0,
            last_midi: [None; MAX_LIVE_MIDI_EVENTS],
            last_midi_len: 0,
            auto_volume: None,
            auto_pan: None,
            auto_muted: None,
            auto_sends: [None; MAX_RETURNS],
            auto_last_sent: [f32::NAN; MAX_AUTOMATION_LANES],
            auto_engaged: false,
            gain_l: 1.0,
            gain_r: 1.0,
            gain_init: false,
            meter_l: 0.0,
            meter_r: 0.0,
        }
    }

    /// Effective mute state (Mute automation overrides the manual button).
    #[inline]
    pub(super) fn eff_muted(&self) -> bool {
        self.auto_muted.unwrap_or(self.state.muted)
    }

    #[inline]
    pub(super) fn eff_volume(&self) -> f32 {
        self.auto_volume.unwrap_or(self.state.volume)
    }

    #[inline]
    pub(super) fn eff_pan(&self) -> f32 {
        self.auto_pan.unwrap_or(self.state.pan)
    }

    /// Effective post-fader send amount for `state.sends[idx]`.
    #[inline]
    pub(super) fn eff_send(&self, idx: usize) -> f32 {
        self.auto_sends
            .get(idx)
            .copied()
            .flatten()
            .unwrap_or_else(|| self.state.sends.get(idx).map(|s| s.amount).unwrap_or(0.0))
    }

    /// Evaluate all active automation lanes at `beat`, setting mixer overrides and pushing
    /// changed plugin parameter values to their processors (allocation-free).
    pub(super) fn apply_automation(&mut self, beat: f64) {
        if self.state.automation.is_empty() {
            if self.auto_engaged {
                self.clear_automation();
            }
            return;
        }
        self.auto_engaged = true;
        for (lane_idx, lane) in self.state.automation.iter().enumerate() {
            let Some(v) = lane.value_at(beat) else {
                continue;
            };
            match lane.target {
                AutomationTarget::Mixer(param @ MixerParam::Volume) => {
                    self.auto_volume = Some(param.denormalize(v));
                }
                AutomationTarget::Mixer(param @ MixerParam::Pan) => {
                    self.auto_pan = Some(param.denormalize(v));
                }
                AutomationTarget::Mixer(param @ MixerParam::Mute) => {
                    self.auto_muted = Some(param.denormalize(v) >= 0.5);
                }
                AutomationTarget::Mixer(param @ MixerParam::Send(return_id)) => {
                    if let Some(pos) = self
                        .state
                        .sends
                        .iter()
                        .position(|s| s.return_id == return_id)
                        .filter(|&p| p < MAX_RETURNS)
                    {
                        self.auto_sends[pos] = Some(param.denormalize(v));
                    }
                }
                AutomationTarget::Device {
                    device_id,
                    param_id,
                } => {
                    if lane_idx >= MAX_AUTOMATION_LANES {
                        continue;
                    }
                    let last = self.auto_last_sent[lane_idx];
                    if (last.is_nan() || (last - v).abs() > 1e-6)
                        && self.devices.set_parameter(device_id, param_id, v as f64)
                    {
                        self.auto_last_sent[lane_idx] = v;
                    }
                }
            }
        }
    }

    /// Drop all automation overrides so manual mixer values apply again.
    pub(super) fn clear_automation(&mut self) {
        self.auto_volume = None;
        self.auto_pan = None;
        self.auto_muted = None;
        self.auto_sends = [None; MAX_RETURNS];
        self.auto_last_sent = [f32::NAN; MAX_AUTOMATION_LANES];
        self.auto_engaged = false;
    }

    /// Per-sample ramp increments from the previous block's gains to the current
    /// volume x pan target. Returns `(start_l, start_r, step_l, step_r)`.
    #[inline]
    pub(super) fn gain_ramp(&mut self, frames: usize) -> (f32, f32, f32, f32) {
        let (pan_l, pan_r) = pan_gains(self.eff_pan());
        let vol = self.eff_volume();
        let (target_l, target_r) = (vol * pan_l, vol * pan_r);
        let (start_l, start_r) = if self.gain_init {
            (self.gain_l, self.gain_r)
        } else {
            (target_l, target_r)
        };
        self.gain_l = target_l;
        self.gain_r = target_r;
        self.gain_init = true;
        if (target_l - start_l).abs() <= f32::EPSILON && (target_r - start_r).abs() <= f32::EPSILON {
            (target_l, target_r, 0.0, 0.0)
        } else {
            let inv = 1.0 / frames.max(1) as f32;
            (
                start_l,
                start_r,
                (target_l - start_l) * inv,
                (target_r - start_r) * inv,
            )
        }
    }

    /// Synchronize stored volume x pan gains while the track is silent so a later
    /// non-silent block does not ramp from stale fader positions.
    #[inline]
    pub(super) fn sync_gain_targets(&mut self) {
        let (pan_l, pan_r) = pan_gains(self.eff_pan());
        let vol = self.eff_volume();
        self.gain_l = vol * pan_l;
        self.gain_r = vol * pan_r;
        self.gain_init = true;
    }

    #[inline]
    pub(super) fn update_meter(&mut self, peak_l: f32, peak_r: f32, decay: f32) -> MeterLevel {
        let mut l = peak_l.max(self.meter_l * decay);
        let mut r = peak_r.max(self.meter_r * decay);
        if l < 1e-4 {
            l = 0.0;
        }
        if r < 1e-4 {
            r = 0.0;
        }
        self.meter_l = l;
        self.meter_r = r;
        MeterLevel { left: l, right: r }
    }

    #[inline]
    pub(super) fn reset_meter(&mut self) {
        self.meter_l = 0.0;
        self.meter_r = 0.0;
    }

    #[inline]
    pub(super) fn is_monitoring(&self) -> bool {
        if !self.state.routing.has_input(self.state.kind) {
            return false;
        }
        match self.state.routing.monitor {
            MonitorMode::In => true,
            MonitorMode::Auto => self.state.armed,
            MonitorMode::Off => false,
        }
    }

    #[inline]
    pub(super) fn push_routed_midi(&mut self, event: MidiEvent) {
        if self.routed_midi_len < MAX_LIVE_MIDI_EVENTS {
            self.routed_midi[self.routed_midi_len] = Some(event);
            self.routed_midi_len += 1;
        }
    }

    pub(super) fn drain_routed_midi_to(&mut self, midi_buf: &mut Vec<MidiEvent>) {
        for slot in &mut self.routed_midi[..self.routed_midi_len] {
            if let Some(ev) = slot.take() {
                push_midi(midi_buf, ev);
            }
        }
        self.routed_midi_len = 0;
    }

    pub(super) fn record_last_midi(&mut self, midi_buf: &[MidiEvent]) {
        self.last_midi_len = 0;
        for &ev in midi_buf.iter().take(MAX_LIVE_MIDI_EVENTS) {
            self.last_midi[self.last_midi_len] = Some(ev);
            self.last_midi_len += 1;
        }
    }

    #[inline]
    pub(super) fn push_live_midi(&mut self, event: MidiEventKind) {
        if self.live_midi_len < MAX_LIVE_MIDI_EVENTS {
            self.live_midi[self.live_midi_len] = Some(event);
            self.live_midi_len += 1;
        }
    }

    pub(super) fn drain_live_midi_to(&mut self, midi_buf: &mut Vec<MidiEvent>) {
        for slot in &mut self.live_midi[..self.live_midi_len] {
            if let Some(kind) = slot.take() {
                push_midi(
                    midi_buf,
                    MidiEvent {
                        sample_offset: 0,
                        kind,
                    },
                );
            }
        }
        self.live_midi_len = 0;
    }

    #[inline]
    pub(super) fn has_active_notes(&self) -> bool {
        (self.active_notes[0] | self.active_notes[1]) != 0
    }

    pub(super) fn flush_active_notes_to_midi(&mut self, midi_buf: &mut Vec<MidiEvent>) {
        for word_idx in 0..2 {
            let mut bits = self.active_notes[word_idx];
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                let pitch = (word_idx * 64 + bit) as u8;
                push_midi(
                    midi_buf,
                    MidiEvent {
                        sample_offset: 0,
                        kind: MidiEventKind::NoteOff {
                            channel: 0,
                            note: pitch,
                            velocity: 0,
                        },
                    },
                );
                bits &= bits - 1;
            }
            self.active_notes[word_idx] = 0;
        }
        push_midi(
            midi_buf,
            MidiEvent {
                sample_offset: 0,
                kind: MidiEventKind::ControlChange {
                    channel: 0,
                    controller: 123, // All Notes Off
                    value: 0,
                },
            },
        );
        self.pending_all_notes_off = false;
    }
}

#[inline]
pub(super) fn push_midi(buf: &mut Vec<MidiEvent>, event: MidiEvent) {
    if buf.len() < buf.capacity() {
        buf.push(event);
    }
}

#[inline]
pub(super) fn push_all_midi(buf: &mut Vec<MidiEvent>, events: &[MidiEvent]) {
    for &event in events {
        push_midi(buf, event);
    }
}

/// Constant-power stereo balance/pan gains with unity `(1.0, 1.0)` at center (`pan == 0.0`).
#[inline]
pub(super) fn pan_gains(pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    if p < 0.0 {
        (1.0, (-p * std::f32::consts::FRAC_PI_2).cos())
    } else if p > 0.0 {
        ((p * std::f32::consts::FRAC_PI_2).cos(), 1.0)
    } else {
        (1.0, 1.0)
    }
}

/// Advance a click-free linear gain ramp toward `target` by `step` per sample.
#[inline]
pub(super) fn step_ramp(current: f32, target: f32, step: f32) -> f32 {
    if current < target {
        (current + step).min(target)
    } else if current > target {
        (current - step).max(target)
    } else {
        target
    }
}

/// Analytically advance a linear gain ramp across an entire silent block of `frames` samples.
#[inline]
pub(super) fn advance_ramp(current: f32, target: f32, step: f32, frames: usize) -> f32 {
    let delta = step * frames as f32;
    if current < target {
        (current + delta).min(target)
    } else if current > target {
        (current - delta).max(target)
    } else {
        target
    }
}
