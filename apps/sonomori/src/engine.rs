use crate::features::MIN_SLICE_SAMPLES;
use crate::score::{LANES, Lane, MAX_STEPS, Pattern, samples_on_step, step_at};
use crate::session::LanePlayhead;

const ATTACK_SAMPLES: u32 = 8;
const GHOST_ATTACK_SAMPLES: u32 = 24;
const END_FADE_SAMPLES: f64 = 64.0;
const VOICE_GAIN_SCALE: f32 = 0.66;
/// Overlapping voices per lane so fast grooves, flams, and polyphonic mode
/// ring out naturally without prematurely stealing tails.
const VOICES_PER_LANE: usize = 8;

#[derive(Clone, Copy)]
struct Voice {
    active: bool,
    hit_id: u32,
    start: usize,
    loop_start: usize,
    loop_fade: f64,
    pos: f64,
    increment: f64,
    end: usize,
    extend: bool,
    in_tail: bool,
    reverse: bool,
    env: f32,
    attack_left: u32,
    attack_len: u32,
    /// Full-level hold samples after attack before exponential decay begins
    /// (`u32::MAX` = hold for the entire slice at 100% decay).
    hold_left: u32,
    /// Fast percussive attack-boost envelope (inspired by Life's `AmpEnvTransient`),
    /// giving even smooth/tonal slices a crisp drum-like transient snap over ~14 ms.
    punch_env: f32,
    punch_decay: f32,
    decay: f32,
    gain: f32,
    pan_l: f32,
    pan_r: f32,
    lp_l: f32,
    lp_r: f32,
    /// One-pole lowpass coefficient. 1 follows the input exactly.
    lp_a: f32,
    /// Role-aware 1-pole highpass state & coefficient (0.0 = bypassed for Low/preview).
    hp_l: f32,
    hp_r: f32,
    hp_a: f32,
    /// Per-lane mute fade envelope (`0..=1`) so muting/soloing does not click.
    mute_env: f32,
    /// Samples elapsed since trigger, used for the 20 ms flam grace window on
    /// cut-by-self choking (matching Life's `MuteSlotsBlockTime`).
    age_samples: u32,
    /// Graceful cut-by-self choke fade (`0..=1`).
    choking: bool,
    choke_env: f32,
    choke_step: f32,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            active: false,
            hit_id: 0,
            start: 0,
            loop_start: 0,
            loop_fade: 64.0,
            pos: 0.0,
            increment: 1.0,
            end: 0,
            extend: false,
            in_tail: false,
            reverse: false,
            env: 0.0,
            attack_left: 0,
            attack_len: ATTACK_SAMPLES,
            hold_left: 0,
            punch_env: 0.0,
            punch_decay: 0.99,
            decay: 1.0,
            gain: 0.0,
            pan_l: 0.707,
            pan_r: 0.707,
            lp_l: 0.0,
            lp_r: 0.0,
            lp_a: 1.0,
            hp_l: 0.0,
            hp_r: 0.0,
            hp_a: 0.0,
            mute_env: 1.0,
            age_samples: 0,
            choking: false,
            choke_env: 1.0,
            choke_step: 1.0 / 352.0,
        }
    }
}

/// Scheduled sub-step flam / roll hits for one lane.
#[derive(Clone, Copy, Default)]
struct PendingFlam {
    remaining: u8,
    countdown: u32,
    interval: u32,
    velocity: f32,
    pitch: f32,
    decay: f32,
    tone: f32,
    gain: f32,
    pan: f32,
}

#[derive(Clone, Copy, Default)]
struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    fn process(&mut self, input: f32) -> f32 {
        let output = input - self.x1 + COEFFICIENT * self.y1;
        self.x1 = input;
        self.y1 = output;
        if output.abs() < 1.0e-20 { 0.0 } else { output }
    }

    /// `frames` samples of silence, matching `process(0.0)` called that many times.
    fn silence(&mut self, frames: u32) {
        if frames == 0 || (self.x1 == 0.0 && self.y1 == 0.0) {
            return;
        }
        let first = -self.x1 + COEFFICIENT * self.y1;
        self.x1 = 0.0;
        let decayed = first * COEFFICIENT.powi(frames as i32 - 1);
        self.y1 = if decayed.abs() < 1.0e-20 {
            0.0
        } else {
            decayed
        };
    }
}

const COEFFICIENT: f32 = 0.995;

pub struct Engine {
    sample_rate: f32,
    /// Stop-envelope step. Cached so a playing block does not divide per sample.
    fade_step: f32,
    /// When `false` (Mono), a new hit in a lane gracefully chokes older voices
    /// in that lane (after the 20 ms flam grace window). When `true` (Poly),
    /// overlapping voices ring out through their full decay.
    polyphonic: bool,
    voices: [[Voice; VOICES_PER_LANE]; LANES],
    latest_voice: [u8; LANES],
    /// Click-to-preview ignores the transport fade. The lane voices do not.
    preview: [Voice; VOICES_PER_LANE],
    /// Per-lane round-robin hit counter for multi-slice lanes.
    lane_rr: [u8; LANES],
    /// Monotonic per-lane trigger counter (`0` = idle) so the playhead overlay
    /// knows when a lane switches to a new hit or slice.
    lane_hit_id: [u32; LANES],
    /// Per-lane pending sub-step flam / roll hits.
    flams: [PendingFlam; LANES],
    last_step: Option<usize>,
    stop_env: f32,
    dc_l: DcBlock,
    dc_r: DcBlock,
    lane_dc_l: [DcBlock; LANES],
    lane_dc_r: [DcBlock; LANES],
}

#[derive(Clone, Copy)]
pub struct Audio<'a> {
    pub sample_rate: f32,
    pub left: &'a [f32],
    pub right: &'a [f32],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview {
    pub start: usize,
    pub end: usize,
    pub norm_gain: f32,
}

#[cfg(test)]
pub struct FrameInput<'a> {
    pub audio: Option<Audio<'a>>,
    pub pattern: &'a Pattern,
    pub playing: bool,
    pub beats: f64,
    pub swing: f32,
    pub preview: Option<Preview>,
    pub gain: f32,
}

impl Engine {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        Self {
            sample_rate,
            fade_step: fade_step(sample_rate),
            polyphonic: false,
            voices: [[Voice::default(); VOICES_PER_LANE]; LANES],
            latest_voice: [0; LANES],
            preview: [Voice::default(); VOICES_PER_LANE],
            lane_rr: [0; LANES],
            lane_hit_id: [0; LANES],
            flams: [PendingFlam::default(); LANES],
            last_step: None,
            stop_env: 0.0,
            dc_l: DcBlock::default(),
            dc_r: DcBlock::default(),
            lane_dc_l: [DcBlock::default(); LANES],
            lane_dc_r: [DcBlock::default(); LANES],
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
        self.fade_step = fade_step(self.sample_rate);
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn set_polyphonic(&mut self, polyphonic: bool) {
        self.polyphonic = polyphonic;
    }

    pub fn reset(&mut self) {
        self.voices = [[Voice::default(); VOICES_PER_LANE]; LANES];
        self.latest_voice = [0; LANES];
        self.preview = [Voice::default(); VOICES_PER_LANE];
        self.lane_rr = [0; LANES];
        self.lane_hit_id = [0; LANES];
        self.flams = [PendingFlam::default(); LANES];
        self.last_step = None;
        self.stop_env = 0.0;
        self.dc_l = DcBlock::default();
        self.dc_r = DcBlock::default();
        self.lane_dc_l = [DcBlock::default(); LANES];
        self.lane_dc_r = [DcBlock::default(); LANES];
    }

    pub fn disarm_step(&mut self) {
        self.last_step = None;
        self.flams = [PendingFlam::default(); LANES];
    }

    pub fn any_active(&self) -> bool {
        self.voices
            .iter()
            .any(|pool| pool.iter().any(|voice| voice.active))
            || self.flams.iter().any(|flam| flam.remaining > 0)
            || self.preview.iter().any(|voice| voice.active)
            || self.stop_env > 0.0
    }

    /// Normalized playhead (`hit_id`, `start`, `pos`) of each lane's latest voice.
    /// Once a voice enters tail extension (`in_tail`), the playhead stays at the
    /// slice's end instead of following the internal ping-pong loop backwards.
    pub(crate) fn lane_playheads(&self, frames: usize) -> [Option<LanePlayhead>; LANES] {
        let mut playheads = [None; LANES];
        if frames == 0 {
            return playheads;
        }
        let denom = frames as f32;
        for (lane, pool) in self.voices.iter().enumerate() {
            let latest = usize::from(self.latest_voice[lane]).min(VOICES_PER_LANE - 1);
            let voice = &pool[latest];
            if voice.active {
                let display_pos = if voice.in_tail {
                    voice.end as f32
                } else {
                    voice.pos as f32
                };
                playheads[lane] = Some(LanePlayhead {
                    hit_id: voice.hit_id,
                    start: (voice.start as f32 / denom).clamp(0.0, 0.999),
                    pos: (display_pos / denom).clamp(0.0, 0.999),
                });
            }
        }
        playheads
    }

    #[cfg(test)]
    pub fn frame(&mut self, input: FrameInput<'_>) -> (f32, f32) {
        let mut sample = (0.0, 0.0);
        self.render_block(
            input.audio,
            input.pattern,
            input.playing,
            crate::score::LaneMix::default().audible_mask(),
            input.beats,
            0.0,
            input.swing as f64,
            input.preview,
            1,
            |_| input.gain,
            |_, left, right| sample = (left, right),
        );
        sample
    }

    /// Let the DC blockers finish settling across a silent block.
    pub(crate) fn decay_dc(&mut self, frames: u32) {
        self.dc_l.silence(frames);
        self.dc_r.silence(frames);
        for dc in &mut self.lane_dc_l {
            dc.silence(frames);
        }
        for dc in &mut self.lane_dc_r {
            dc.silence(frames);
        }
    }

    /// Render `frames` samples to a single master bus.
    #[cfg(test)]
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_block<G, W>(
        &mut self,
        audio: Option<Audio<'_>>,
        pattern: &Pattern,
        playing: bool,
        audible_mask: u8,
        start_beats: f64,
        beats_per_sample: f64,
        swing: f64,
        preview: Option<Preview>,
        frames: usize,
        gain_at: G,
        write: W,
    ) -> f32
    where
        G: FnMut(usize) -> f32,
        W: FnMut(usize, f32, f32),
    {
        self.render_block_multi(
            audio,
            pattern,
            playing,
            audible_mask,
            0,
            start_beats,
            beats_per_sample,
            swing,
            preview,
            frames,
            gain_at,
            write,
            |_, _, _, _| {},
        )
    }

    /// Render `frames` samples to the master bus and any active per-lane aux
    /// outputs indicated by `aux_mask`. While playing, samples that share a
    /// step are triggered once. `gain_at`, `write_master`, and `write_lane`
    /// run in frame order.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_block_multi<G, W, L>(
        &mut self,
        audio: Option<Audio<'_>>,
        pattern: &Pattern,
        playing: bool,
        audible_mask: u8,
        aux_mask: u8,
        start_beats: f64,
        beats_per_sample: f64,
        swing: f64,
        mut preview: Option<Preview>,
        frames: usize,
        mut gain_at: G,
        mut write_master: W,
        mut write_lane: L,
    ) -> f32
    where
        G: FnMut(usize) -> f32,
        W: FnMut(usize, f32, f32),
        L: FnMut(usize, usize, f32, f32),
    {
        const CHUNK: usize = 64;

        let steps = pattern.steps.clamp(1, MAX_STEPS);
        let per_quarter = pattern.steps_per_quarter();
        let mut frame = 0;
        let mut peak = 0.0f32;
        while frame < frames {
            let count = if playing {
                let beats = start_beats + frame as f64 * beats_per_sample;
                let mut count = samples_on_step(
                    beats,
                    beats_per_sample,
                    swing,
                    steps,
                    per_quarter,
                    frames - frame,
                );
                let step = step_at(beats, swing, steps, per_quarter);
                let step_samples = if beats_per_sample > 0.0 {
                    ((1.0 / per_quarter.max(1) as f64) / beats_per_sample).round() as usize
                } else {
                    0
                };
                self.trigger_if_new(audio, pattern, step, audible_mask, step_samples);
                for flam in &self.flams {
                    if flam.remaining > 0 {
                        count = count.min((flam.countdown as usize).max(1));
                    }
                }
                count
            } else {
                frames - frame
            };

            if frame == 0
                && let Some(p) = preview.take()
            {
                self.trigger_preview(audio, p);
            }

            let mut offset = 0;
            while offset < count {
                let n = (count - offset).min(CHUNK);
                let base = frame + offset;

                // Steady playback (stop_env == 1.0) takes the chunked fast path;
                // stop/start ramps fall back to exact per-sample rendering.
                if playing && self.stop_env == 1.0 {
                    let mut gains = [0.0f32; CHUNK];
                    for i in 0..n {
                        gains[i] = gain_at(base + i);
                    }
                    let mut mix_l = [0.0f32; CHUNK];
                    let mut mix_r = [0.0f32; CHUNK];
                    if let Some(audio) = audio {
                        let fade_step = self.fade_step;
                        if aux_mask == 0 {
                            for (lane, pool) in self.voices.iter_mut().enumerate() {
                                let audible = (audible_mask & (1 << lane)) != 0;
                                for voice in pool.iter_mut() {
                                    if voice.active {
                                        voice.render_chunk(
                                            audio,
                                            audible,
                                            fade_step,
                                            &mut mix_l[..n],
                                            &mut mix_r[..n],
                                        );
                                    }
                                }
                            }
                        } else {
                            let mut lane_l = [0.0f32; CHUNK];
                            let mut lane_r = [0.0f32; CHUNK];
                            for (lane, pool) in self.voices.iter_mut().enumerate() {
                                let audible = (audible_mask & (1 << lane)) != 0;
                                if (aux_mask & (1 << lane)) != 0 {
                                    lane_l[..n].fill(0.0);
                                    lane_r[..n].fill(0.0);
                                    for voice in pool.iter_mut() {
                                        if voice.active {
                                            voice.render_chunk(
                                                audio,
                                                audible,
                                                fade_step,
                                                &mut lane_l[..n],
                                                &mut lane_r[..n],
                                            );
                                        }
                                    }
                                    for i in 0..n {
                                        mix_l[i] += lane_l[i];
                                        mix_r[i] += lane_r[i];
                                    }
                                    // Process lane aux DC + soft_clip
                                    let dc_l = &mut self.lane_dc_l[lane];
                                    let dc_r = &mut self.lane_dc_r[lane];
                                    for i in 0..n {
                                        let g = gains[i];
                                        lane_l[i] = dc_l.process(lane_l[i]) * g;
                                        lane_r[i] = dc_r.process(lane_r[i]) * g;
                                    }
                                    for i in 0..n {
                                        let l = soft_clip(lane_l[i]);
                                        let r = soft_clip(lane_r[i]);
                                        write_lane(lane, base + i, l, r);
                                    }
                                } else {
                                    for voice in pool.iter_mut() {
                                        if voice.active {
                                            voice.render_chunk(
                                                audio,
                                                audible,
                                                fade_step,
                                                &mut mix_l[..n],
                                                &mut mix_r[..n],
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        for voice in &mut self.preview {
                            if voice.active {
                                voice.render_chunk(
                                    audio,
                                    true,
                                    fade_step,
                                    &mut mix_l[..n],
                                    &mut mix_r[..n],
                                );
                            }
                        }
                    }

                    // Master DC block + gain (tight scalar loop)
                    let mut dc_l_x1 = self.dc_l.x1;
                    let mut dc_l_y1 = self.dc_l.y1;
                    let mut dc_r_x1 = self.dc_r.x1;
                    let mut dc_r_y1 = self.dc_r.y1;
                    for i in 0..n {
                        let g = gains[i];
                        let in_l = mix_l[i];
                        let out_l = in_l - dc_l_x1 + COEFFICIENT * dc_l_y1;
                        dc_l_x1 = in_l;
                        dc_l_y1 = out_l;
                        mix_l[i] = out_l * g;

                        let in_r = mix_r[i];
                        let out_r = in_r - dc_r_x1 + COEFFICIENT * dc_r_y1;
                        dc_r_x1 = in_r;
                        dc_r_y1 = out_r;
                        mix_r[i] = out_r * g;
                    }
                    self.dc_l.x1 = dc_l_x1;
                    self.dc_l.y1 = if dc_l_y1.abs() < 1.0e-20 { 0.0 } else { dc_l_y1 };
                    self.dc_r.x1 = dc_r_x1;
                    self.dc_r.y1 = if dc_r_y1.abs() < 1.0e-20 { 0.0 } else { dc_r_y1 };

                    // Vectorizable soft_clip pass (branchless Padé [7/6])
                    for i in 0..n {
                        mix_l[i] = soft_clip(mix_l[i]);
                        mix_r[i] = soft_clip(mix_r[i]);
                    }
                    for i in 0..n {
                        let l = mix_l[i];
                        let r = mix_r[i];
                        peak = peak.max(l.abs()).max(r.abs());
                        write_master(base + i, l, r);
                    }
                } else {
                    for i in 0..n {
                        let index = base + i;
                        let gain = gain_at(index);
                        let ((left, right), lane_out) =
                            self.render_sample(audio, playing, audible_mask, aux_mask, None, gain);
                        peak = peak.max(left.abs()).max(right.abs());
                        write_master(index, left, right);
                        if aux_mask != 0 {
                            for (lane, &(lane_l, lane_r)) in lane_out.iter().enumerate() {
                                if (aux_mask & (1 << lane)) != 0 {
                                    write_lane(lane, index, lane_l, lane_r);
                                }
                            }
                        }
                    }
                }
                offset += n;
            }
            if playing {
                self.advance_flams(audio, pattern, audible_mask, count as u32);
            }
            frame += count;
        }
        peak
    }

    fn trigger_if_new(
        &mut self,
        audio: Option<Audio<'_>>,
        pattern: &Pattern,
        step: usize,
        audible_mask: u8,
        step_samples: usize,
    ) {
        if self.last_step != Some(step) {
            self.trigger_step(audio, pattern, step, audible_mask, step_samples);
            self.last_step = Some(step);
        }
    }

    fn advance_flams(
        &mut self,
        audio: Option<Audio<'_>>,
        pattern: &Pattern,
        audible_mask: u8,
        elapsed: u32,
    ) {
        let Some(audio) = audio else {
            return;
        };
        for lane in 0..LANES {
            if self.flams[lane].remaining == 0 {
                continue;
            }
            if elapsed < self.flams[lane].countdown {
                self.flams[lane].countdown -= elapsed;
                continue;
            }
            let flam = self.flams[lane];
            self.flams[lane].remaining -= 1;
            self.flams[lane].countdown = flam.interval;
            self.flams[lane].velocity = (flam.velocity * 0.82).max(0.15);
            if (audible_mask & (1 << lane)) != 0 {
                self.trigger_lane_hit(
                    audio,
                    &pattern.lanes[lane],
                    lane,
                    flam.velocity,
                    flam.pitch,
                    flam.decay,
                    flam.tone,
                    flam.gain,
                    flam.pan,
                );
            }
        }
    }

    fn render_sample(
        &mut self,
        audio: Option<Audio<'_>>,
        playing: bool,
        audible_mask: u8,
        aux_mask: u8,
        preview: Option<Preview>,
        gain: f32,
    ) -> ((f32, f32), [(f32, f32); LANES]) {
        if playing {
            self.stop_env = (self.stop_env + self.fade_step).min(1.0);
        } else {
            self.stop_env = (self.stop_env - self.fade_step).max(0.0);
            if self.stop_env == 0.0 {
                for pool in &mut self.voices {
                    for voice in pool {
                        voice.active = false;
                    }
                }
                self.flams = [PendingFlam::default(); LANES];
                self.last_step = None;
            }
        }

        if let Some(preview) = preview {
            self.trigger_preview(audio, preview);
        }

        let mut left = 0.0f32;
        let mut right = 0.0f32;
        let mut lane_raw = [(0.0f32, 0.0f32); LANES];
        if let Some(audio) = audio {
            for (index, pool) in self.voices.iter_mut().enumerate() {
                let audible = (audible_mask & (1 << index)) != 0;
                let mut sum_l = 0.0f32;
                let mut sum_r = 0.0f32;
                for voice in pool.iter_mut() {
                    if !voice.active {
                        continue;
                    }
                    if audible {
                        voice.mute_env = (voice.mute_env + self.fade_step).min(1.0);
                    } else {
                        voice.mute_env = (voice.mute_env - self.fade_step).max(0.0);
                        if voice.mute_env == 0.0 {
                            voice.active = false;
                            continue;
                        }
                    }
                    let (voice_l, voice_r) = voice.render(audio);
                    let scale = self.stop_env * voice.mute_env;
                    sum_l += voice_l * scale;
                    sum_r += voice_r * scale;
                }
                lane_raw[index] = (sum_l, sum_r);
                left += sum_l;
                right += sum_r;
            }
            for voice in &mut self.preview {
                if voice.active {
                    let (preview_l, preview_r) = voice.render(audio);
                    left += preview_l;
                    right += preview_r;
                }
            }
        }

        let master = (
            soft_clip(self.dc_l.process(left) * gain),
            soft_clip(self.dc_r.process(right) * gain),
        );

        let mut lane_out = [(0.0f32, 0.0f32); LANES];
        if aux_mask != 0 {
            for index in 0..LANES {
                if (aux_mask & (1 << index)) != 0 {
                    lane_out[index] = (
                        soft_clip(self.lane_dc_l[index].process(lane_raw[index].0) * gain),
                        soft_clip(self.lane_dc_r[index].process(lane_raw[index].1) * gain),
                    );
                }
            }
        }

        (master, lane_out)
    }

    fn trigger_step(
        &mut self,
        audio: Option<Audio<'_>>,
        pattern: &Pattern,
        step: usize,
        audible_mask: u8,
        step_samples: usize,
    ) {
        let Some(audio) = audio else {
            return;
        };
        for lane in Lane::ALL {
            let lane_index = lane.index();
            self.flams[lane_index].remaining = 0;
            if (audible_mask & (1 << lane_index)) == 0 {
                continue;
            }
            let played = &pattern.lanes[lane_index];
            let velocity = played.velocity[step];
            if velocity <= 0.0 {
                continue;
            }
            self.trigger_lane_hit(
                audio,
                played,
                lane_index,
                velocity,
                played.pitch,
                played.decay,
                played.tone,
                played.gain,
                played.pan,
            );
            let sub = played.flam[step].min(3);
            if sub > 0 && step_samples > 0 {
                let interval = (step_samples / (usize::from(sub) + 1)).max(1) as u32;
                self.flams[lane_index] = PendingFlam {
                    remaining: sub,
                    countdown: interval,
                    interval,
                    velocity: (velocity * 0.80).max(0.18),
                    pitch: played.pitch,
                    decay: played.decay,
                    tone: played.tone,
                    gain: played.gain,
                    pan: played.pan,
                };
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger_lane_hit(
        &mut self,
        audio: Audio<'_>,
        played: &crate::score::LanePattern,
        lane_index: usize,
        velocity: f32,
        pitch: f32,
        decay: f32,
        tone: f32,
        gain: f32,
        pan: f32,
    ) {
        let rr = usize::from(self.lane_rr[lane_index]);
        self.lane_rr[lane_index] = self.lane_rr[lane_index].wrapping_add(1);
        let vel = velocity.clamp(0.0, 1.0);
        let slot = played.slot_for_velocity(vel, rr);

        // In monophonic mode, gracefully choke older voices in the same lane
        // (preserving a 20 ms grace window so sub-step flams/rolls never self-choke).
        // In polyphonic mode, previous voices ring out through their full decay.
        if !self.polyphonic {
            let grace = (0.020 * self.sample_rate) as u32;
            for voice in &mut self.voices[lane_index] {
                if voice.active && voice.age_samples > grace {
                    voice.choking = true;
                }
            }
        }

        let voice_idx = self.pick_voice(lane_index);
        self.latest_voice[lane_index] = voice_idx as u8;
        let next_id = self.lane_hit_id[lane_index].wrapping_add(1);
        let hit_id = if next_id == 0 { 1 } else { next_id };
        self.lane_hit_id[lane_index] = hit_id;

        // Velocity-to-Sample-Start (matching Life's `VelToSampleStartMaxOffset`):
        // soft ghost notes start slightly past the initial hard click with a softer
        // attack ramp so accents snap while ghost hits sit warmly in the pocket.
        let span = slot.end.saturating_sub(slot.start);
        let (effective_start, attack_len) = if vel < 0.65 && span > 64 {
            let softness = 1.0 - vel / 0.65;
            let max_offset = ((0.005 * audio.sample_rate) as usize).min(span / 8);
            let offset = (max_offset as f32 * softness) as usize;
            (slot.start + offset, GHOST_ATTACK_SAMPLES)
        } else {
            (slot.start, ATTACK_SAMPLES)
        };

        // Quadratic velocity curve (matching Life's cBasicSamplerVoice::trigger)
        // plus velocity-to-brightness so ghost notes & flams sit warmly in the pocket.
        let vel_gain = 0.20 + 0.80 * vel * vel;
        let vel_tone = (tone * (0.65 + 0.35 * vel)).clamp(0.05, 1.0);
        let hp_hz = match lane_index {
            0 => 0.0,    // Low: full sub-bass foundation
            1 => 130.0,  // Mid: clear sub mud, keep full snare body
            2 => 900.0,  // High: crisp airy hat/top-end pulse even on tonal drones
            _ => 260.0,  // Extra: tight midrange percussion
        };
        let punch_boost = (0.30 + 0.35 * vel).clamp(0.20, 0.65);

        self.voices[lane_index][voice_idx].hit_id = hit_id;
        self.voices[lane_index][voice_idx].trigger(
            audio,
            effective_start,
            slot.end,
            pitch,
            decay,
            vel_tone,
            hp_hz,
            punch_boost,
            gain * slot.norm_gain * vel_gain,
            pan,
            self.sample_rate,
            true,
            attack_len,
        );
    }

    fn pick_voice_in(pool: &[Voice; VOICES_PER_LANE]) -> usize {
        if let Some(idle) = pool.iter().position(|voice| !voice.active) {
            return idle;
        }
        pool.iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.env.total_cmp(&b.env))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn pick_voice(&self, lane_index: usize) -> usize {
        Self::pick_voice_in(&self.voices[lane_index])
    }

    fn trigger_preview(&mut self, audio: Option<Audio<'_>>, preview: Preview) {
        let Some(audio) = audio else {
            return;
        };
        if !self.polyphonic {
            for voice in &mut self.preview {
                if voice.active {
                    voice.choking = true;
                }
            }
        }
        let idx = Self::pick_voice_in(&self.preview);
        self.preview[idx].trigger(
            audio,
            preview.start,
            preview.end,
            0.0,
            0.7,
            1.0,
            0.0,
            0.0,
            preview.norm_gain,
            0.0,
            self.sample_rate,
            false,
            ATTACK_SAMPLES,
        );
    }
}

impl Voice {
    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        audio: Audio<'_>,
        start: usize,
        end: usize,
        pitch: f32,
        decay: f32,
        tone: f32,
        hp_hz: f32,
        punch_boost: f32,
        gain: f32,
        pan: f32,
        host_rate: f32,
        allow_extend: bool,
        attack_len: u32,
    ) {
        let end = end.min(audio.left.len()).min(audio.right.len());
        let span = end.saturating_sub(start);
        if span < MIN_SLICE_SAMPLES || host_rate <= 0.0 || audio.sample_rate <= 0.0 {
            self.active = false;
            return;
        }
        let ratio = 2.0f64.powf((pitch as f64) / 12.0);
        self.start = start;
        self.pos = start as f64;
        self.end = end;
        self.increment = ((audio.sample_rate as f64 / host_rate as f64) * ratio).clamp(0.05, 16.0);
        self.env = 0.0;
        self.attack_len = attack_len.max(1);
        self.attack_left = self.attack_len;
        let full_slice = decay >= 0.995;
        let min_extend_samples = (0.012 * audio.sample_rate) as usize;
        self.extend = allow_extend && !full_slice && span >= min_extend_samples;
        self.in_tail = false;
        self.reverse = false;
        if self.extend {
            self.loop_start = start + ((span as f64 * 0.35) as usize).min(span.saturating_sub(4));
            let tail_span = end.saturating_sub(self.loop_start).max(4) as f64;
            self.loop_fade = (0.010 * audio.sample_rate as f64)
                .min(tail_span * 0.4)
                .max(16.0);
        } else {
            self.loop_start = start;
            self.loop_fade = END_FADE_SAMPLES;
        }

        // Smooth Hold + Decay envelope across 0%..100%:
        // - Below 15% Decay: tight percussive decay (no hold).
        // - 15%..100% Decay: linear hold progression from 0% to 100% of the
        //   slice's duration, followed by a gentle exponential release tail
        //   (-40 dB over `seconds`), so the fader feels even across its travel.
        // - At 100% Decay: holds at full level from slice start to slice end.
        let slice_seconds = span as f32 / audio.sample_rate;
        if full_slice {
            self.hold_left = u32::MAX;
            self.decay = 1.0;
        } else {
            let hold_t = ((decay - 0.15) / 0.85).clamp(0.0, 1.0);
            let hold_seconds = slice_seconds * hold_t;
            self.hold_left = (hold_seconds * host_rate).round().max(0.0) as u32;

            let target_seconds = 0.045 + decay.powf(1.35) * 1.15;
            let seconds = if self.extend {
                target_seconds
            } else {
                target_seconds.min(slice_seconds.max(0.045))
            };
            let samples = (seconds * host_rate).max(1.0);
            self.decay = 0.01f32.powf(1.0 / samples);
        }
        self.punch_env = punch_boost.max(0.0);
        self.punch_decay = 0.01f32.powf(1.0 / (0.014 * host_rate).max(1.0));
        self.gain = gain;
        let pan = pan.clamp(-1.0, 1.0);
        let angle = (pan + 1.0) * 0.25 * std::f32::consts::PI;
        self.pan_l = angle.cos();
        self.pan_r = angle.sin();
        self.lp_a = lowpass_coef(tone, host_rate);
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.hp_a = if hp_hz > 1.0 {
            (1.0 - (-2.0 * std::f32::consts::PI * hp_hz / host_rate.max(1.0)).exp())
                .clamp(0.0001, 0.99)
        } else {
            0.0
        };
        self.hp_l = 0.0;
        self.hp_r = 0.0;
        self.mute_env = 1.0;
        self.age_samples = 0;
        self.choking = false;
        self.choke_env = 1.0;
        self.choke_step = 1.0 / (0.008 * host_rate).max(1.0);
        self.active = true;
    }

    /// Accumulate `dst_l.len()` samples of this voice into `dst_l`/`dst_r`.
    /// Assumes `stop_env == 1.0`. Uses branch-free interior fast paths when
    /// away from slice boundaries, attack, and mute fades, falling back to
    /// exact per-sample rendering for edge chunks.
    #[inline]
    fn render_chunk(
        &mut self,
        audio: Audio<'_>,
        audible: bool,
        fade_step: f32,
        dst_l: &mut [f32],
        dst_r: &mut [f32],
    ) {
        let n = dst_l.len();
        if !self.active || n == 0 {
            return;
        }
        let limit = self.end.min(audio.left.len()).min(audio.right.len());
        if limit <= self.start + 1 {
            self.active = false;
            return;
        }

        let holding_chunk = self.hold_left >= n as u32;
        if audible
            && self.mute_env == 1.0
            && self.attack_left == 0
            && (self.hold_left == 0 || holding_chunk)
            && !self.choking
            && self.punch_env == 0.0
        {
            let decay = if holding_chunk { 1.0 } else { self.decay };
            let env_end = self.env * decay.powi(n as i32);
            if env_end >= 0.0008 {
                let inc = self.increment;
                let start_f = self.start as f64;
                let limit_f = limit as f64;
                let low_bound = if self.extend && self.in_tail {
                    (self.loop_start as f64 + self.loop_fade).max(start_f + 1.0)
                } else {
                    start_f + 1.0
                };
                let high_bound = if self.extend {
                    (limit_f - 1.0 - self.loop_fade).min(limit_f - 3.0)
                } else {
                    (limit_f - END_FADE_SAMPLES).min(limit_f - 3.0)
                };
                let step = if self.reverse { -inc } else { inc };
                let pos_last = self.pos + step * (n - 1) as f64;
                let pos_next = self.pos + step * n as f64;
                let min_pos = self.pos.min(pos_last);
                let max_pos = self.pos.max(pos_last);

                if min_pos >= low_bound && max_pos <= high_bound {
                    let sign = if self.reverse { -1.0f32 } else { 1.0f32 };
                    let gl = self.gain * VOICE_GAIN_SCALE * self.pan_l * sign;
                    let gr = self.gain * VOICE_GAIN_SCALE * self.pan_r * sign;
                    let frac0 = self.pos - self.pos.floor();
                    let hp_a = self.hp_a;

                    // Unpitched 1:1 fast path (forward or ping-pong reverse; no Catmull-Rom).
                    if (inc - 1.0).abs() <= 1.0e-4 && frac0 <= 1.0e-5 {
                        let mut env_l = self.env * gl;
                        let mut env_r = self.env * gr;
                        if !self.reverse {
                            let idx0 = self.pos as usize;
                            let sl = &audio.left[idx0..idx0 + n];
                            let sr = &audio.right[idx0..idx0 + n];
                            if self.lp_a == 1.0 && hp_a == 0.0 {
                                for i in 0..n {
                                    env_l *= decay;
                                    env_r *= decay;
                                    dst_l[i] += sl[i] * env_l;
                                    dst_r[i] += sr[i] * env_r;
                                }
                                self.lp_l = sl[n - 1];
                                self.lp_r = sr[n - 1];
                            } else {
                                let lp_a = self.lp_a;
                                let lp_b = 1.0 - lp_a;
                                let mut lp_l = self.lp_l;
                                let mut lp_r = self.lp_r;
                                let mut hp_l = self.hp_l;
                                let mut hp_r = self.hp_r;
                                for i in 0..n {
                                    env_l *= decay;
                                    env_r *= decay;
                                    let xl = sl[i];
                                    let xr = sr[i];
                                    hp_l += hp_a * (xl - hp_l);
                                    hp_r += hp_a * (xr - hp_r);
                                    lp_l = lp_a * (xl - hp_l) + lp_b * lp_l;
                                    lp_r = lp_a * (xr - hp_r) + lp_b * lp_r;
                                    dst_l[i] += lp_l * env_l;
                                    dst_r[i] += lp_r * env_r;
                                }
                                self.hp_l = if hp_l.abs() < 1.0e-20 { 0.0 } else { hp_l };
                                self.hp_r = if hp_r.abs() < 1.0e-20 { 0.0 } else { hp_r };
                                self.lp_l = if lp_l.abs() < 1.0e-20 { 0.0 } else { lp_l };
                                self.lp_r = if lp_r.abs() < 1.0e-20 { 0.0 } else { lp_r };
                            }
                        } else {
                            let idx_hi = self.pos as usize;
                            let idx_lo = idx_hi + 1 - n;
                            let sl = &audio.left[idx_lo..idx_hi + 1];
                            let sr = &audio.right[idx_lo..idx_hi + 1];
                            if self.lp_a == 1.0 && hp_a == 0.0 {
                                for i in 0..n {
                                    env_l *= decay;
                                    env_r *= decay;
                                    let j = n - 1 - i;
                                    dst_l[i] += sl[j] * env_l;
                                    dst_r[i] += sr[j] * env_r;
                                }
                                self.lp_l = -sl[0];
                                self.lp_r = -sr[0];
                            } else {
                                let lp_a = self.lp_a;
                                let lp_b = 1.0 - lp_a;
                                let mut lp_l = self.lp_l;
                                let mut lp_r = self.lp_r;
                                let mut hp_l = self.hp_l;
                                let mut hp_r = self.hp_r;
                                // Note: for reverse with filters, sign is applied to input
                                // before the filter, so env_l/env_r use unsigned gain.
                                let mut uenv_l = self.env * (self.gain * VOICE_GAIN_SCALE * self.pan_l);
                                let mut uenv_r = self.env * (self.gain * VOICE_GAIN_SCALE * self.pan_r);
                                for i in 0..n {
                                    uenv_l *= decay;
                                    uenv_r *= decay;
                                    let j = n - 1 - i;
                                    let xl = -sl[j];
                                    let xr = -sr[j];
                                    hp_l += hp_a * (xl - hp_l);
                                    hp_r += hp_a * (xr - hp_r);
                                    lp_l = lp_b * lp_l + lp_a * (xl - hp_l);
                                    lp_r = lp_b * lp_r + lp_a * (xr - hp_r);
                                    dst_l[i] += lp_l * uenv_l;
                                    dst_r[i] += lp_r * uenv_r;
                                }
                                self.hp_l = if hp_l.abs() < 1.0e-20 { 0.0 } else { hp_l };
                                self.hp_r = if hp_r.abs() < 1.0e-20 { 0.0 } else { hp_r };
                                self.lp_l = if lp_l.abs() < 1.0e-20 { 0.0 } else { lp_l };
                                self.lp_r = if lp_r.abs() < 1.0e-20 { 0.0 } else { lp_r };
                            }
                        }
                        if holding_chunk && self.hold_left != u32::MAX {
                            self.hold_left -= n as u32;
                        }
                        self.age_samples = self.age_samples.saturating_add(n as u32);
                        self.env = env_end;
                        self.pos = pos_next;
                        return;
                    }

                    // Pitched / resampled Catmull-Rom interior fast path:
                    // 32.32 fixed-point phase + shared weights for L & R.
                    const SCALE_FP: f64 = 4_294_967_296.0;
                    const INV_FP: f32 = 1.0 / 4_294_967_296.0;
                    let base_idx = (min_pos as usize) - 1;
                    let end_idx = (max_pos as usize) + 3;
                    let sl = &audio.left[base_idx..end_idx];
                    let sr = &audio.right[base_idx..end_idx];
                    let mut pos_fp = ((self.pos - base_idx as f64) * SCALE_FP) as u64;
                    let step_fp = (step * SCALE_FP).round() as i64;
                    if self.lp_a == 1.0 && hp_a == 0.0 {
                        let mut env_l = self.env * gl;
                        let mut env_r = self.env * gr;
                        let mut last_l = self.lp_l;
                        let mut last_r = self.lp_r;
                        for i in 0..n {
                            let rel = (pos_fp >> 32) as usize;
                            let t = (pos_fp as u32) as f32 * INV_FP;
                            pos_fp = pos_fp.wrapping_add_signed(step_fp);
                            let (l, r) = catmull_rom_stereo_interior(sl, sr, rel, t);
                            env_l *= decay;
                            env_r *= decay;
                            dst_l[i] += l * env_l;
                            dst_r[i] += r * env_r;
                            last_l = l;
                            last_r = r;
                        }
                        self.lp_l = last_l * sign;
                        self.lp_r = last_r * sign;
                    } else {
                        let lp_a = self.lp_a;
                        let lp_b = 1.0 - lp_a;
                        let mut lp_l = self.lp_l;
                        let mut lp_r = self.lp_r;
                        let mut hp_l = self.hp_l;
                        let mut hp_r = self.hp_r;
                        let mut env_l = self.env * (self.gain * VOICE_GAIN_SCALE * self.pan_l);
                        let mut env_r = self.env * (self.gain * VOICE_GAIN_SCALE * self.pan_r);
                        for i in 0..n {
                            let rel = (pos_fp >> 32) as usize;
                            let t = (pos_fp as u32) as f32 * INV_FP;
                            pos_fp = pos_fp.wrapping_add_signed(step_fp);
                            let (l, r) = catmull_rom_stereo_interior(sl, sr, rel, t);
                            let xl = l * sign;
                            let xr = r * sign;
                            env_l *= decay;
                            env_r *= decay;
                            hp_l += hp_a * (xl - hp_l);
                            hp_r += hp_a * (xr - hp_r);
                            lp_l = lp_a * (xl - hp_l) + lp_b * lp_l;
                            lp_r = lp_a * (xr - hp_r) + lp_b * lp_r;
                            dst_l[i] += lp_l * env_l;
                            dst_r[i] += lp_r * env_r;
                        }
                        self.hp_l = if hp_l.abs() < 1.0e-20 { 0.0 } else { hp_l };
                        self.hp_r = if hp_r.abs() < 1.0e-20 { 0.0 } else { hp_r };
                        self.lp_l = if lp_l.abs() < 1.0e-20 { 0.0 } else { lp_l };
                        self.lp_r = if lp_r.abs() < 1.0e-20 { 0.0 } else { lp_r };
                    }
                    if holding_chunk && self.hold_left != u32::MAX {
                        self.hold_left -= n as u32;
                    }
                    self.age_samples = self.age_samples.saturating_add(n as u32);
                    self.env = env_end;
                    self.pos = pos_next;
                    return;
                }
            }
        }

        // Edge / attack / mute-fade / dying-voice fallback: exact per-sample path.
        for i in 0..n {
            if !self.active {
                break;
            }
            if audible {
                self.mute_env = (self.mute_env + fade_step).min(1.0);
            } else {
                self.mute_env = (self.mute_env - fade_step).max(0.0);
                if self.mute_env == 0.0 {
                    self.active = false;
                    break;
                }
            }
            let (vl, vr) = self.render(audio);
            dst_l[i] += vl * self.mute_env;
            dst_r[i] += vr * self.mute_env;
        }
    }

    #[inline]
    fn render(&mut self, audio: Audio<'_>) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let limit = self.end.min(audio.left.len()).min(audio.right.len());
        if limit <= self.start + 1 {
            self.active = false;
            return (0.0, 0.0);
        }
        if !self.extend && self.pos + 1.0 >= limit as f64 {
            self.active = false;
            return (0.0, 0.0);
        }

        let pos = self.pos.clamp(self.start as f64, (limit - 1) as f64);
        let index = pos as usize;
        let frac = (pos - index as f64) as f32;
        let (mut left, mut right) = if (self.increment - 1.0).abs() > 1.0e-4 || frac > 1.0e-5 {
            (
                catmull_rom(audio.left, self.start, limit, index, frac),
                catmull_rom(audio.right, self.start, limit, index, frac),
            )
        } else {
            (audio.left[index], audio.right[index])
        };

        // Ping-pong reverse polarity inversion (matching Life's batchSampleMonoRead)
        // prevents DC/slope discontinuities at the turnaround boundary.
        if self.reverse {
            left = -left;
            right = -right;
        }

        let boundary_fade = if self.extend {
            let mut fade = 1.0f32;
            let dist_end = (limit as f64 - 1.0 - pos).max(0.0);
            if dist_end < self.loop_fade {
                fade = fade.min((dist_end / self.loop_fade).clamp(0.0, 1.0) as f32);
            }
            if self.in_tail {
                let dist_start = (pos - self.loop_start as f64).max(0.0);
                if dist_start < self.loop_fade {
                    fade = fade.min((dist_start / self.loop_fade).clamp(0.0, 1.0) as f32);
                }
            }
            fade
        } else {
            let remaining = (limit as f64 - pos).max(0.0);
            if remaining < END_FADE_SAMPLES {
                (remaining / END_FADE_SAMPLES).clamp(0.0, 1.0) as f32
            } else {
                1.0
            }
        };

        if self.reverse {
            self.pos -= self.increment;
            if self.pos <= self.loop_start as f64 {
                self.pos = self.loop_start as f64;
                self.reverse = false;
            }
        } else {
            self.pos += self.increment;
            if self.extend && self.pos + 1.0 >= limit as f64 {
                self.pos = (limit as f64 - 1.0).max(self.loop_start as f64);
                self.reverse = true;
                self.in_tail = true;
            }
        }

        self.age_samples = self.age_samples.saturating_add(1);
        if self.attack_left > 0 {
            self.attack_left -= 1;
            self.env = 1.0 - self.attack_left as f32 / self.attack_len as f32;
        } else if self.hold_left > 0 {
            if self.hold_left != u32::MAX {
                self.hold_left -= 1;
            }
            self.env = 1.0;
        } else {
            self.env *= self.decay;
            if self.env < 0.0008 {
                self.active = false;
                return (0.0, 0.0);
            }
        }

        let punch = if self.punch_env > 0.0 {
            let p = self.punch_env;
            self.punch_env *= self.punch_decay;
            if self.punch_env < 1.0e-4 {
                self.punch_env = 0.0;
            }
            1.0 + p
        } else {
            1.0
        };

        if self.choking {
            self.choke_env = (self.choke_env - self.choke_step).max(0.0);
            if self.choke_env == 0.0 {
                self.active = false;
                return (0.0, 0.0);
            }
        }

        if self.hp_a > 0.0 {
            self.hp_l += self.hp_a * (left - self.hp_l);
            self.hp_r += self.hp_a * (right - self.hp_r);
            if self.hp_l.abs() < 1.0e-20 {
                self.hp_l = 0.0;
            }
            if self.hp_r.abs() < 1.0e-20 {
                self.hp_r = 0.0;
            }
            left -= self.hp_l;
            right -= self.hp_r;
        }

        self.lp_l += self.lp_a * (left - self.lp_l);
        self.lp_r += self.lp_a * (right - self.lp_r);
        if self.lp_l.abs() < 1.0e-20 {
            self.lp_l = 0.0;
        }
        if self.lp_r.abs() < 1.0e-20 {
            self.lp_r = 0.0;
        }

        let level = self.env * punch * self.choke_env * boundary_fade * self.gain * VOICE_GAIN_SCALE;
        (
            self.lp_l * level * self.pan_l,
            self.lp_r * level * self.pan_r,
        )
    }
}

/// Interior stereo 4-point Catmull-Rom with shared basis weights for L & R.
#[inline(always)]
fn catmull_rom_stereo_interior(sl: &[f32], sr: &[f32], rel: usize, t: f32) -> (f32, f32) {
    let t2 = t * t;
    let t3 = t2 * t;
    let w0 = 0.5 * (-t + 2.0 * t2 - t3);
    let w1 = 1.0 - 2.5 * t2 + 1.5 * t3;
    let w2 = 0.5 * (t + 4.0 * t2 - 3.0 * t3);
    let w3 = 0.5 * (-t2 + t3);
    let wl = &sl[rel - 1..rel + 3];
    let wr = &sr[rel - 1..rel + 3];
    let l = w0 * wl[0] + w1 * wl[1] + w2 * wl[2] + w3 * wl[3];
    let r = w0 * wr[0] + w1 * wr[1] + w2 * wr[2] + w3 * wr[3];
    (l, r)
}

/// 4-point Catmull-Rom cubic interpolation (matching Life's `batchSampleMonoRead`).
#[inline]
fn catmull_rom(samples: &[f32], start: usize, limit: usize, index: usize, t: f32) -> f32 {
    let last = limit - 1;
    let i0 = index.saturating_sub(1).max(start);
    let i1 = index.min(last);
    let i2 = (index + 1).min(last);
    let i3 = (index + 2).min(last);
    let y0 = samples[i0];
    let y1 = samples[i1];
    let y2 = samples[i2];
    let y3 = samples[i3];
    let a = 2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3;
    let b = 3.0 * y1 - 3.0 * y2 + y3 - y0;
    y1 + 0.5 * t * ((y2 - y0) + t * (a + t * b))
}

fn lowpass_coef(tone: f32, sample_rate: f32) -> f32 {
    let tone = tone.clamp(0.0, 1.0);
    if tone >= 0.98 {
        return 1.0;
    }
    let hz = 180.0 * 90.0f32.powf(tone);
    let coefficient = 1.0 - (-2.0 * std::f32::consts::PI * hz / sample_rate.max(1.0)).exp();
    coefficient.clamp(0.0001, 1.0)
}

fn fade_step(sample_rate: f32) -> f32 {
    1.0 / (0.012 * sample_rate).max(1.0)
}

/// `tanh(sample * 1.15)` via a Padé approximant. Past the knee the two agree
/// to well under a thousandth, which is the soft clip already saturating.
/// Branchless select lets LLVM auto-vectorize 4-wide on NEON/SSE.
#[inline]
fn soft_clip(sample: f32) -> f32 {
    let x = sample * 1.15;
    let x2 = x * x;
    let numerator = x * (135135.0 + x2 * (17325.0 + x2 * (378.0 + x2)));
    let denominator = 135135.0 + x2 * (62370.0 + x2 * (3150.0 + x2 * 28.0));
    let approx = numerator / denominator;
    if x.abs() >= 5.0 { x.signum() } else { approx }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::SampleData;
    use crate::score::{LANES, LaneMix, LanePattern, Pattern};
    use crate::slice::sensitivity_bucket;

    #[test]
    fn a_hit_on_beat_two_is_audible_there() {
        let sample_rate = 44_100.0;
        let mut mono = vec![0.0f32; sample_rate as usize];
        for offset in 0..64 {
            let env = (offset as f32 / 8.0).min(1.0) * (1.0 - offset as f32 / 64.0);
            mono[offset] = env;
        }
        let sample = SampleData::from_channels(
            mono.clone(),
            mono,
            sample_rate,
            "click".into(),
            String::new(),
            false,
        );
        let bucket = sensitivity_bucket(0.5);
        let slice = &sample.buckets[bucket][0];
        assert!(slice.end > slice.start + 1);

        let mut pattern = Pattern {
            steps: 16,
            lanes: [LanePattern::default(); LANES],
            ..Pattern::default()
        };
        pattern.lanes[0].slice = 0;
        pattern.lanes[0].start = slice.start;
        pattern.lanes[0].end = slice.end;
        pattern.lanes[0].norm_gain = slice.norm_gain;
        pattern.lanes[0].velocity[4] = 1.0;
        pattern.lanes[0].gain = 1.0;
        pattern.lanes[0].decay = 0.8;
        pattern.lanes[0].tone = 1.0;

        let mut engine = Engine::new(sample_rate);
        let frames = sample_rate as usize;
        let mut left = vec![0.0f32; frames];
        let mut right = vec![0.0f32; frames];
        let block = 64;
        let mut rendered = 0;
        let audio = Audio {
            sample_rate,
            left: &sample.left,
            right: &sample.right,
        };
        while rendered < frames {
            let count = block.min(frames - rendered);
            for index in 0..count {
                let beats = crate::session::beats_from_samples(
                    (rendered + index) as f64,
                    f64::from(crate::session::DEFAULT_BPM),
                    f64::from(sample_rate),
                );
                let (l, r) = engine.frame(FrameInput {
                    audio: Some(audio),
                    pattern: &pattern,
                    playing: true,
                    beats,
                    swing: 0.5,
                    preview: None,
                    gain: 1.0,
                });
                left[rendered + index] = l;
                right[rendered + index] = r;
            }
            rendered += count;
        }

        let around_downbeat = peak_around(&left, 0, 400);
        let beat_two = (0.5 * sample_rate) as usize;
        let around_hit = peak_around(&left, beat_two.saturating_sub(40), beat_two + 800);
        assert!(
            around_hit > 0.05,
            "expected the step-4 hit to sound, peak {around_hit}"
        );
        assert!(
            around_downbeat < around_hit * 0.25,
            "downbeat {around_downbeat} should stay quieter than the hit {around_hit}"
        );
        assert!(
            left.iter()
                .chain(right.iter())
                .all(|sample| sample.is_finite())
        );
    }

    fn peak_around(buffer: &[f32], start: usize, end: usize) -> f32 {
        buffer[start.min(buffer.len())..end.min(buffer.len())]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
    }

    #[test]
    fn soft_clip_stays_with_tanh() {
        let mut worst = 0.0f32;
        for index in 0..=20_000 {
            let sample = -6.0 + 12.0 * index as f32 / 20_000.0;
            let error = (soft_clip(sample) - (sample * 1.15).tanh()).abs();
            worst = worst.max(error);
        }
        assert!(worst < 2.0e-4, "soft clip drifted by {worst}");
    }

    #[test]
    fn dc_silence_matches_sample_by_sample() {
        let mut closed = DcBlock { x1: 0.2, y1: -0.15 };
        let mut stepped = closed;
        closed.silence(17);
        for _ in 0..17 {
            stepped.process(0.0);
        }
        assert!((closed.x1 - stepped.x1).abs() < 1.0e-6);
        assert!((closed.y1 - stepped.y1).abs() < 1.0e-6);
    }

    #[test]
    fn a_block_matches_rendering_one_sample_at_a_time() {
        let sample_rate = 48_000.0;
        let mut mono = vec![0.0f32; 8_000];
        for (index, sample) in mono.iter_mut().enumerate() {
            *sample = ((index as f32) * 0.07).sin() * 0.8;
        }
        let sample = SampleData::from_channels(
            mono.clone(),
            mono,
            sample_rate,
            "tone".into(),
            String::new(),
            false,
        );
        let audio = Audio {
            sample_rate,
            left: &sample.left,
            right: &sample.right,
        };
        let mut pattern = Pattern {
            steps: 12,
            beat: crate::score::Beat::Triplets,
            lanes: [LanePattern::default(); LANES],
            ..Pattern::default()
        };
        pattern.lanes[0].start = 0;
        pattern.lanes[0].end = sample.left.len();
        pattern.lanes[0].gain = 0.8;
        pattern.lanes[0].norm_gain = 1.0;
        pattern.lanes[0].decay = 0.9;
        pattern.lanes[0].tone = 0.7;
        pattern.lanes[1] = pattern.lanes[0];
        for step in 0..12 {
            pattern.lanes[step % 2].velocity[step] = 0.8;
        }
        let swing = 0.66f32;
        let bpm = 137.0f64;
        let bps = crate::session::beats_from_samples(1.0, bpm, f64::from(sample_rate));
        let frames = 4_000;
        let mut per_sample = Engine::new(sample_rate);
        let mut blocked = Engine::new(sample_rate);
        let mut left_a = vec![0.0f32; frames];
        let mut right_a = vec![0.0f32; frames];
        let mut left_b = vec![0.0f32; frames];
        let mut right_b = vec![0.0f32; frames];
        for index in 0..frames {
            let beats = index as f64 * bps;
            let (left, right) = per_sample.frame(FrameInput {
                audio: Some(audio),
                pattern: &pattern,
                playing: true,
                beats,
                swing,
                preview: None,
                gain: 0.9,
            });
            left_a[index] = left;
            right_a[index] = right;
        }
        blocked.render_block(
            Some(audio),
            &pattern,
            true,
            LaneMix::default().audible_mask(),
            0.0,
            bps,
            swing as f64,
            None,
            frames,
            |_| 0.9,
            |index, left, right| {
                left_b[index] = left;
                right_b[index] = right;
            },
        );
        for index in 0..frames {
            assert!(
                (left_a[index] - left_b[index]).abs() < 1.0e-5
                    && (right_a[index] - right_b[index]).abs() < 1.0e-5,
                "sample {index} diverged: {} vs {}",
                left_a[index],
                left_b[index]
            );
        }
    }

    #[test]
    fn muted_lane_does_not_sound_and_mid_voice_mute_fades_out() {
        let sample_rate = 48_000.0;
        let mono: Vec<f32> = (0..8_000)
            .map(|i| ((i as f32) * 0.08).sin() * 0.8)
            .collect();
        let sample = SampleData::from_channels(
            mono.clone(),
            mono,
            sample_rate,
            "tone".into(),
            String::new(),
            false,
        );
        let audio = Audio {
            sample_rate,
            left: &sample.left,
            right: &sample.right,
        };
        let mut pattern = Pattern {
            steps: 16,
            lanes: [LanePattern::default(); LANES],
            ..Pattern::default()
        };
        pattern.lanes[0].start = 0;
        pattern.lanes[0].end = sample.left.len();
        pattern.lanes[0].gain = 1.0;
        pattern.lanes[0].norm_gain = 1.0;
        pattern.lanes[0].decay = 0.9;
        pattern.lanes[0].tone = 1.0;
        pattern.lanes[0].velocity[0] = 1.0;

        let bps = crate::session::beats_from_samples(1.0, 120.0, f64::from(sample_rate));

        // Muted before trigger: stays completely silent.
        let mut mix = LaneMix::default();
        mix.toggle_mute(Lane::Low);
        let mut engine = Engine::new(sample_rate);
        let peak = engine.render_block(
            Some(audio),
            &pattern,
            true,
            mix.audible_mask(),
            0.0,
            bps,
            0.5,
            None,
            1_024,
            |_| 1.0,
            |_, _, _| {},
        );
        assert_eq!(peak, 0.0, "muted lane should not trigger");
        assert!(!engine.voices[0].iter().any(|v| v.active));

        // Audible trigger, then muted mid-voice: fades out and deactivates.
        let mut engine = Engine::new(sample_rate);
        let audible_peak = engine.render_block(
            Some(audio),
            &pattern,
            true,
            LaneMix::default().audible_mask(),
            0.0,
            bps,
            0.5,
            None,
            512,
            |_| 1.0,
            |_, _, _| {},
        );
        assert!(audible_peak > 0.05);
        assert!(engine.voices[0].iter().any(|v| v.active));

        // 12 ms fade at 48 kHz is 576 samples; 1024 samples finishes the fade.
        engine.render_block(
            Some(audio),
            &pattern,
            true,
            mix.audible_mask(),
            512.0 * bps,
            bps,
            0.5,
            None,
            1_024,
            |_| 1.0,
            |_, _, _| {},
        );
        assert!(
            !engine.voices[0].iter().any(|v| v.active),
            "muted voice should fade to inactive"
        );
    }

    #[test]
    fn multi_output_routes_each_lane_individually_and_sums_to_master() {
        let sample_rate = 48_000.0;
        let low_wave: Vec<f32> = (0..4_000)
            .map(|i| ((i as f32) * 0.04).sin() * 0.7)
            .collect();
        let high_wave: Vec<f32> = (0..4_000)
            .map(|i| ((i as f32) * 0.25).sin() * 0.7)
            .collect();
        let mut combined = low_wave.clone();
        combined.extend_from_slice(&high_wave);

        let sample = SampleData::from_channels(
            combined.clone(),
            combined,
            sample_rate,
            "multi".into(),
            String::new(),
            false,
        );
        let audio = Audio {
            sample_rate,
            left: &sample.left,
            right: &sample.right,
        };

        let mut pattern = Pattern {
            steps: 16,
            lanes: [LanePattern::default(); LANES],
            ..Pattern::default()
        };
        pattern.lanes[0].start = 0;
        pattern.lanes[0].end = 4_000;
        pattern.lanes[0].gain = 1.0;
        pattern.lanes[0].norm_gain = 1.0;
        pattern.lanes[0].decay = 0.9;
        pattern.lanes[0].tone = 1.0;
        pattern.lanes[0].velocity[0] = 1.0;

        pattern.lanes[1].start = 4_000;
        pattern.lanes[1].end = 8_000;
        pattern.lanes[1].gain = 1.0;
        pattern.lanes[1].norm_gain = 1.0;
        pattern.lanes[1].decay = 0.9;
        pattern.lanes[1].tone = 1.0;
        pattern.lanes[1].velocity[0] = 1.0;

        let frames = 1_024;
        let bps = crate::session::beats_from_samples(1.0, 120.0, f64::from(sample_rate));
        let mut master_l = vec![0.0f32; frames];
        let mut lane_l = vec![vec![0.0f32; frames]; LANES];

        let mut engine = Engine::new(sample_rate);
        engine.render_block_multi(
            Some(audio),
            &pattern,
            true,
            LaneMix::default().audible_mask(),
            0b1111,
            0.0,
            bps,
            0.5,
            None,
            frames,
            |_| 1.0,
            |i, l, _r| master_l[i] = l,
            |lane, i, l, _r| lane_l[lane][i] = l,
        );

        let peak = |buf: &[f32]| buf.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(peak(&master_l) > 0.1, "master should carry the combined mix");
        assert!(peak(&lane_l[0]) > 0.05, "Low aux bus should carry Lane 0");
        assert!(peak(&lane_l[1]) > 0.05, "Mid aux bus should carry Lane 1");
        assert_eq!(peak(&lane_l[2]), 0.0, "High aux bus should stay silent");
        assert_eq!(peak(&lane_l[3]), 0.0, "Extra aux bus should stay silent");

        let diff_0_1: f32 = lane_l[0]
            .iter()
            .zip(&lane_l[1])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(diff_0_1 > 0.05, "lane aux outputs must be independent");

        let mut muted = LaneMix::default();
        muted.toggle_mute(Lane::Low);
        let mut engine = Engine::new(sample_rate);
        let mut master_muted = vec![0.0f32; frames];
        let mut lane_muted = vec![vec![0.0f32; frames]; LANES];
        engine.render_block_multi(
            Some(audio),
            &pattern,
            true,
            muted.audible_mask(),
            0b1111,
            0.0,
            bps,
            0.5,
            None,
            frames,
            |_| 1.0,
            |i, l, _r| master_muted[i] = l,
            |lane, i, l, _r| lane_muted[lane][i] = l,
        );
        assert_eq!(peak(&lane_muted[0]), 0.0);
        assert!(peak(&lane_muted[1]) > 0.05);
        assert!(peak(&master_muted) > 0.05);
    }

    #[test]
    fn multi_slice_lane_cycles_round_robin_on_successive_hits() {
        let sample_rate = 48_000.0;
        let len = 8_000;
        let mut left = vec![0.0f32; len];
        let mut right = vec![0.0f32; len];
        // Slice A (0..4000): positive DC; Slice B (4000..8000): negative DC.
        for i in 0..4_000 {
            left[i] = 0.5;
            right[i] = 0.5;
        }
        for i in 4_000..8_000 {
            left[i] = -0.5;
            right[i] = -0.5;
        }
        let audio = Audio {
            sample_rate,
            left: &left,
            right: &right,
        };

        let mut pattern = Pattern::default();
        pattern.lanes[0].set_primary(crate::score::SliceSlot {
            slice: 0,
            start: 0,
            end: 4_000,
            norm_gain: 1.0,
            lufs: -14.0,
        });
        assert!(pattern.lanes[0].push_slot(crate::score::SliceSlot {
            slice: 1,
            start: 4_000,
            end: 8_000,
            norm_gain: 1.0,
            lufs: -14.0,
        }));
        pattern.lanes[0].velocity[0] = 1.0;
        pattern.lanes[0].velocity[1] = 1.0;
        pattern.lanes[0].velocity[2] = 1.0;

        let mut engine = Engine::new(sample_rate);
        let hit_at = |engine: &mut Engine, beats: f64| -> f32 {
            let mut sum = 0.0;
            for i in 0..64 {
                let (l, _) = engine.frame(FrameInput {
                    audio: Some(audio),
                    pattern: &pattern,
                    playing: true,
                    beats: beats + i as f64 * 1.0e-5,
                    swing: 0.5,
                    preview: None,
                    gain: 1.0,
                });
                sum += l;
            }
            sum
        };

        let first = hit_at(&mut engine, 0.0);
        let second = hit_at(&mut engine, 0.25);
        let third = hit_at(&mut engine, 0.50);
        assert!(first > 0.1, "first hit should play slice A (+), got {first}");
        assert!(second < 0.0, "second hit should play slice B (-), got {second}");
        assert!(third > 0.0, "third hit should wrap back to slice A (+), got {third}");
    }

    #[test]
    fn flam_step_triggers_sub_hits_inside_one_step() {
        let sample_rate = 48_000.0;
        // Short 20 ms impulse-like slice at 0..960
        let mut left = vec![0.0f32; 960];
        let mut right = vec![0.0f32; 960];
        for i in 0..960 {
            let s = (1.0 - i as f32 / 960.0) * (i as f32 * 0.15).sin();
            left[i] = s;
            right[i] = s;
        }
        let audio = Audio {
            sample_rate,
            left: &left,
            right: &right,
        };

        let mut pattern = Pattern::default();
        pattern.lanes[0].set_primary(crate::score::SliceSlot {
            slice: 0,
            start: 0,
            end: 960,
            norm_gain: 1.0,
            lufs: -14.0,
        });
        pattern.lanes[0].decay = 0.1;
        pattern.lanes[0].velocity[0] = 1.0;
        pattern.lanes[0].flam[0] = 1; // 2-hit flam inside step 0

        // 120 BPM => 0.25 beats per 16th = 0.125 s = 6000 samples per step.
        // Second flam hit fires at sample 3000.
        let bps = 120.0 / 60.0 / sample_rate as f64;
        let frames = 6_000;
        let mut out = vec![0.0f32; frames];
        let mut engine = Engine::new(sample_rate);
        engine.render_block(
            Some(audio),
            &pattern,
            true,
            LaneMix::default().audible_mask(),
            0.0,
            bps,
            0.5,
            None,
            frames,
            |_| 1.0,
            |i, l, _r| out[i] = l,
        );

        let peak_before_flam = out[2200..2900]
            .iter()
            .fold(0.0f32, |p, s| p.max(s.abs()));
        let peak_at_flam = out[3000..3400]
            .iter()
            .fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(
            peak_at_flam > peak_before_flam * 2.0 && peak_at_flam > 0.05,
            "expected audible flam re-trigger at mid-step: before={peak_before_flam}, at={peak_at_flam}"
        );
    }

    #[test]
    fn short_slice_extends_tail_with_decay_instead_of_cutting_dry() {
        let sample_rate = 48_000.0;
        // 40 ms slice (1920 samples) with a 220 Hz tone
        let len = 1_920;
        let mut left = vec![0.0f32; len];
        let mut right = vec![0.0f32; len];
        for i in 0..len {
            let s = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / sample_rate).sin() * 0.8;
            left[i] = s;
            right[i] = s;
        }
        let audio = Audio {
            sample_rate,
            left: &left,
            right: &right,
        };

        let mut pattern = Pattern::default();
        pattern.lanes[0].set_primary(crate::score::SliceSlot {
            slice: 0,
            start: 0,
            end: len,
            norm_gain: 1.0,
            lufs: -14.0,
        });
        pattern.lanes[0].decay = 0.65;
        pattern.lanes[0].velocity[0] = 1.0;

        let bps = 120.0 / 60.0 / sample_rate as f64;
        let frames = 4_800; // 100 ms (well past the 40 ms raw slice end)
        let mut out = vec![0.0f32; frames];
        let mut engine = Engine::new(sample_rate);
        engine.render_block(
            Some(audio),
            &pattern,
            true,
            LaneMix::default().audible_mask(),
            0.0,
            bps,
            0.5,
            None,
            frames,
            |_| 1.0,
            |i, l, _r| out[i] = l,
        );

        let tail_peak = out[2_400..4_000]
            .iter()
            .fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(
            tail_peak > 0.02,
            "short slice should extend smoothly past 40 ms, got tail peak {tail_peak}"
        );
    }

    #[test]
    fn lane_playheads_advance_hit_id_and_track_slice_start_across_multi_slice_hits() {
        let sample_rate = 48_000.0;
        let total = 20_000;
        let left = vec![0.5f32; total];
        let right = vec![0.5f32; total];
        let audio = Audio {
            sample_rate,
            left: &left,
            right: &right,
        };

        let mut pattern = Pattern::default();
        pattern.lanes[0].set_primary(crate::score::SliceSlot {
            slice: 0,
            start: 2_000,
            end: 6_000,
            norm_gain: 1.0,
            lufs: -14.0,
        });
        assert!(pattern.lanes[0].push_slot(crate::score::SliceSlot {
            slice: 1,
            start: 12_000,
            end: 16_000,
            norm_gain: 1.0,
            lufs: -14.0,
        }));
        pattern.lanes[0].velocity[0] = 1.0;
        pattern.lanes[0].velocity[1] = 1.0;

        let mut engine = Engine::new(sample_rate);
        let bps = 120.0 / 60.0 / sample_rate as f64;
        // Step 0 triggers slice 0 (start = 2_000 / 20_000 = 0.1).
        engine.render_block(
            Some(audio),
            &pattern,
            true,
            LaneMix::default().audible_mask(),
            0.0,
            bps,
            0.5,
            None,
            100,
            |_| 1.0,
            |_, _, _| {},
        );
        let first = engine.lane_playheads(total)[0].expect("first slice active");
        assert_eq!(first.hit_id, 1);
        assert!((first.start - 0.1).abs() < 1.0e-3);
        assert!(first.pos >= first.start);

        // Step 1 (0.25 beats) triggers slice 1 (start = 12_000 / 20_000 = 0.6).
        engine.render_block(
            Some(audio),
            &pattern,
            true,
            LaneMix::default().audible_mask(),
            0.25,
            bps,
            0.5,
            None,
            100,
            |_| 1.0,
            |_, _, _| {},
        );
        let second = engine.lane_playheads(total)[0].expect("second slice active");
        assert_eq!(second.hit_id, 2);
        assert!((second.start - 0.6).abs() < 1.0e-3);
        assert!(second.pos >= second.start);
    }

    #[test]
    fn lane_playhead_stays_at_slice_end_during_tail_extension() {
        let sample_rate = 48_000.0;
        let total = 20_000;
        let left = vec![0.5f32; total];
        let right = vec![0.5f32; total];
        let audio = Audio {
            sample_rate,
            left: &left,
            right: &right,
        };

        // 40 ms slice (1920 samples) starting at 2000, ending at 3920, with long decay.
        let mut pattern = Pattern::default();
        pattern.lanes[0].set_primary(crate::score::SliceSlot {
            slice: 0,
            start: 2_000,
            end: 3_920,
            norm_gain: 1.0,
            lufs: -14.0,
        });
        pattern.lanes[0].decay = 0.85;
        pattern.lanes[0].velocity[0] = 1.0;

        let mut engine = Engine::new(sample_rate);
        let bps = 120.0 / 60.0 / sample_rate as f64;
        let expected_end = 3_920.0 / total as f32;
        let mut prev_pos = 0.0f32;
        let mut saw_end = false;

        // Render 100 ms in 10 ms chunks (well past the 40 ms slice end into ping-pong tail).
        for chunk in 0..10 {
            let start_beats = (chunk * 480) as f64 * bps;
            engine.render_block(
                Some(audio),
                &pattern,
                true,
                LaneMix::default().audible_mask(),
                start_beats,
                bps,
                0.5,
                None,
                480,
                |_| 1.0,
                |_, _, _| {},
            );
            let head = engine.lane_playheads(total)[0].expect("voice still decaying");
            assert!(
                head.pos + 1.0e-5 >= prev_pos,
                "playhead moved backwards at chunk {chunk}: prev={prev_pos}, now={}",
                head.pos
            );
            if (head.pos - expected_end).abs() < 1.0e-3 {
                saw_end = true;
            }
            prev_pos = head.pos;
        }
        assert!(saw_end, "expected playhead to reach and hold at slice end");
    }

    #[test]
    #[ignore]
    fn bench_render_block_cpu() {
        let sample_rate = 44_100.0;
        let total = 44_100 * 4;
        let left: Vec<f32> = (0..total)
            .map(|i| (i as f32 * 0.03).sin() * 0.6)
            .collect();
        let right: Vec<f32> = (0..total)
            .map(|i| (i as f32 * 0.031).cos() * 0.6)
            .collect();
        let audio = Audio {
            sample_rate,
            left: &left,
            right: &right,
        };

        for (label, pitch, tone) in [
            ("unpitched_bright", 0.0f32, 1.0f32),
            ("unpitched_filtered", 0.0f32, 0.55f32),
            ("pitched_filtered", 3.0f32, 0.65f32),
        ] {
            let mut pattern = Pattern::default();
            for lane in 0..LANES {
                pattern.lanes[lane].set_primary(crate::score::SliceSlot {
                    slice: lane,
                    start: lane * 20_000,
                    end: lane * 20_000 + 18_000,
                    norm_gain: 1.0,
                    lufs: -14.0,
                });
                pattern.lanes[lane].pitch = pitch;
                pattern.lanes[lane].tone = tone;
                pattern.lanes[lane].decay = 0.75;
                for step in (0..16).step_by(2) {
                    pattern.lanes[lane].velocity[(step + lane) % 16] = 0.9;
                }
            }
            let mut engine = Engine::new(sample_rate);
            let bps = 120.0 / 60.0 / sample_rate as f64;
            let block = 512usize;
            let blocks = 860usize; // ~10 seconds of audio
            let mut out_l = vec![0.0f32; block];
            let mut out_r = vec![0.0f32; block];
            let audible = LaneMix::default().audible_mask();

            // Warmup
            for b in 0..20 {
                let start_beats = (b * block) as f64 * bps;
                engine.render_block(
                    Some(audio),
                    &pattern,
                    true,
                    audible,
                    start_beats,
                    bps,
                    0.5,
                    None,
                    block,
                    |_| 1.0,
                    |i, l, r| {
                        out_l[i] = l;
                        out_r[i] = r;
                    },
                );
            }

            let t0 = std::time::Instant::now();
            let mut acc = 0.0f32;
            for b in 20..(20 + blocks) {
                let start_beats = (b * block) as f64 * bps;
                acc += engine.render_block(
                    Some(audio),
                    &pattern,
                    true,
                    audible,
                    start_beats,
                    bps,
                    0.5,
                    None,
                    block,
                    |_| 1.0,
                    |i, l, r| {
                        out_l[i] = l;
                        out_r[i] = r;
                    },
                );
            }
            let dt = t0.elapsed().as_secs_f64();
            let audio_secs = (blocks * block) as f64 / sample_rate as f64;
            let cpu_pct = (dt / audio_secs) * 100.0;
            println!(
                "BENCH {label:20}: {cpu_pct:.4}% CPU ({:.2} us/block, acc={acc:.2})",
                dt * 1e6 / blocks as f64
            );
        }
    }

    #[test]
    fn mono_mode_chokes_previous_voice_and_poly_mode_lets_voices_overlap() {
        let sample_rate = 44_100.0;
        let len = 44_100usize;
        let wave: Vec<f32> = (0..len)
            .map(|i| (2.0 * std::f32::consts::PI * 220.0 * i as f32 / sample_rate).sin() * 0.5)
            .collect();
        let audio = Audio {
            sample_rate,
            left: &wave,
            right: &wave,
        };
        let mut pattern = Pattern::default();
        pattern.steps = 16;
        for lane in 0..LANES {
            pattern.lanes[lane].start = 0;
            pattern.lanes[lane].end = len;
            pattern.lanes[lane].decay = 1.0;
            pattern.lanes[lane].gain = 1.0;
            pattern.lanes[lane].velocity[0] = 0.9;
            pattern.lanes[lane].velocity[1] = 0.9;
        }
        let audible = crate::score::LaneMix::default().audible_mask();
        // 120 BPM => 1 step (16th) = 0.25 beats = 0.125 s = 5512.5 samples (> 20 ms grace).
        let bps = 2.0 / sample_rate as f64;
        let step_frames = 5513usize;

        // Mono mode (default): second hit chokes first voice across all lanes (including Mid).
        let mut mono_engine = Engine::new(sample_rate);
        mono_engine.set_polyphonic(false);
        mono_engine.render_block(
            Some(audio),
            &pattern,
            true,
            audible,
            0.0,
            bps,
            0.5,
            None,
            step_frames,
            |_| 1.0,
            |_, _, _| {},
        );
        // Advance into step 1 + 600 samples (~13.6 ms > 8 ms choke fade).
        mono_engine.render_block(
            Some(audio),
            &pattern,
            true,
            audible,
            step_frames as f64 * bps,
            bps,
            0.5,
            None,
            600,
            |_| 1.0,
            |_, _, _| {},
        );
        for lane in 0..LANES {
            let active = mono_engine.voices[lane].iter().filter(|v| v.active).count();
            assert_eq!(
                active, 1,
                "lane {lane} should have only 1 active voice in Mono mode"
            );
        }

        // Poly mode: second hit does NOT choke first voice, so both ring out together.
        let mut poly_engine = Engine::new(sample_rate);
        poly_engine.set_polyphonic(true);
        poly_engine.render_block(
            Some(audio),
            &pattern,
            true,
            audible,
            0.0,
            bps,
            0.5,
            None,
            step_frames,
            |_| 1.0,
            |_, _, _| {},
        );
        poly_engine.render_block(
            Some(audio),
            &pattern,
            true,
            audible,
            step_frames as f64 * bps,
            bps,
            0.5,
            None,
            600,
            |_| 1.0,
            |_, _, _| {},
        );
        for lane in 0..LANES {
            let active = poly_engine.voices[lane].iter().filter(|v| v.active).count();
            assert_eq!(
                active, 2,
                "lane {lane} should have 2 overlapping active voices in Poly mode"
            );
        }

        // Click-to-preview also respects Mono vs Poly for the same slice.
        let preview = Preview {
            start: 0,
            end: len,
            norm_gain: 1.0,
        };
        let mut mono_prev = Engine::new(sample_rate);
        mono_prev.set_polyphonic(false);
        mono_prev.render_block(
            Some(audio),
            &pattern,
            false,
            audible,
            0.0,
            bps,
            0.5,
            Some(preview),
            2000,
            |_| 1.0,
            |_, _, _| {},
        );
        mono_prev.render_block(
            Some(audio),
            &pattern,
            false,
            audible,
            0.0,
            bps,
            0.5,
            Some(preview),
            600,
            |_| 1.0,
            |_, _, _| {},
        );
        assert_eq!(
            mono_prev.preview.iter().filter(|v| v.active).count(),
            1,
            "Mono preview should choke previous preview voice"
        );

        let mut poly_prev = Engine::new(sample_rate);
        poly_prev.set_polyphonic(true);
        poly_prev.render_block(
            Some(audio),
            &pattern,
            false,
            audible,
            0.0,
            bps,
            0.5,
            Some(preview),
            2000,
            |_| 1.0,
            |_, _, _| {},
        );
        poly_prev.render_block(
            Some(audio),
            &pattern,
            false,
            audible,
            0.0,
            bps,
            0.5,
            Some(preview),
            600,
            |_| 1.0,
            |_, _, _| {},
        );
        assert_eq!(
            poly_prev.preview.iter().filter(|v| v.active).count(),
            2,
            "Poly preview should let repeated clicks on the same slice overlap"
        );
    }

    #[test]
    fn poly_mode_audibly_overlaps_previous_slice_tail_with_new_hit() {
        let sample_rate = 44_100.0;
        let step_frames = 5513usize; // 125ms = 1 sixteenth at 120 BPM
        let len = step_frames * 4;
        // First 125ms = 220 Hz, second 125ms = 1760 Hz (distinct tail frequency).
        let wave: Vec<f32> = (0..len)
            .map(|i| {
                let freq = if i < step_frames { 220.0 } else { 1760.0 };
                (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate).sin() * 0.5
            })
            .collect();
        let audio = Audio {
            sample_rate,
            left: &wave,
            right: &wave,
        };
        let mut pattern = Pattern::default();
        pattern.steps = 16;
        pattern.lanes[0].start = 0;
        pattern.lanes[0].end = len;
        pattern.lanes[0].decay = 0.95;
        pattern.lanes[0].gain = 1.0;
        pattern.lanes[0].tone = 1.0;
        pattern.lanes[0].velocity[0] = 0.9;
        pattern.lanes[0].velocity[1] = 0.9;

        let audible = crate::score::LaneMix::default().audible_mask();
        let bps = 2.0 / sample_rate as f64;

        let run = |poly: bool| -> f32 {
            let mut engine = Engine::new(sample_rate);
            engine.set_polyphonic(poly);
            engine.render_block(
                Some(audio),
                &pattern,
                true,
                audible,
                0.0,
                bps,
                0.5,
                None,
                step_frames,
                |_| 1.0,
                |_, _, _| {},
            );
            let mut out = vec![0.0f32; step_frames];
            engine.render_block(
                Some(audio),
                &pattern,
                true,
                audible,
                step_frames as f64 * bps,
                bps,
                0.5,
                None,
                step_frames,
                |_| 1.0,
                |i, l, _| out[i] = l,
            );
            // Goertzel / DFT magnitude at 1760 Hz over samples 1000..4500 (after 8ms choke).
            let mut re = 0.0f64;
            let mut im = 0.0f64;
            for (k, &s) in out[1000..4500].iter().enumerate() {
                let phase = 2.0 * std::f64::consts::PI * 1760.0 * k as f64 / sample_rate as f64;
                re += s as f64 * phase.cos();
                im += s as f64 * phase.sin();
            }
            ((re * re + im * im).sqrt() / 3500.0) as f32
        };

        let mono_tail = run(false);
        let poly_tail = run(true);
        println!("mono 1760Hz tail={mono_tail:.6}, poly 1760Hz tail={poly_tail:.6}");
        assert!(mono_tail < 0.002, "mono should choke tail: {mono_tail}");
        assert!(
            poly_tail > mono_tail * 20.0 && poly_tail > 0.03,
            "poly should overlap tail with new hit: mono={mono_tail}, poly={poly_tail}"
        );
    }

    #[test]
    fn full_decay_plays_large_slice_from_start_to_end_and_overlaps_in_poly() {
        let sample_rate = 44_100.0;
        // 2-second slice (like ~10% sensitivity)
        let len = (sample_rate * 2.0) as usize;
        let wave: Vec<f32> = (0..len)
            .map(|i| (2.0 * std::f32::consts::PI * 330.0 * i as f32 / sample_rate).sin() * 0.5)
            .collect();
        let audio = Audio {
            sample_rate,
            left: &wave,
            right: &wave,
        };
        let mut pattern = Pattern::default();
        pattern.steps = 16;
        pattern.lanes[0].start = 0;
        pattern.lanes[0].end = len;
        pattern.lanes[0].decay = 1.0;
        pattern.lanes[0].gain = 1.0;
        pattern.lanes[0].tone = 1.0;
        pattern.lanes[0].velocity[0] = 0.9;

        let audible = crate::score::LaneMix::default().audible_mask();
        // Slow enough that step 0 does not retrigger during the 2.1s render.
        let bps = 0.1 / sample_rate as f64;
        let mut engine = Engine::new(sample_rate);
        engine.set_polyphonic(false);
        let mut out = vec![0.0f32; len + 4096];
        engine.render_block(
            Some(audio),
            &pattern,
            true,
            audible,
            0.0,
            bps,
            0.5,
            None,
            out.len(),
            |_| 1.0,
            |i, l, _| out[i] = l,
        );
        // Near the end of the 2s slice (~1.9s), it should still be at full volume.
        let late_peak = out[(len - 4410)..(len - 200)]
            .iter()
            .fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(
            late_peak > 0.2,
            "100% decay should play full 2s slice to the end without fading out, got {late_peak}"
        );
        // After the slice ends, the voice should stop cleanly.
        assert!(
            !engine.voices[0].iter().any(|v| v.active),
            "100% decay should stop cleanly at slice end"
        );

        // Verify smooth, progressive decay across 50% -> 75% -> 90% -> 98% -> 100%
        // (no sudden cliff between 98% and 100%).
        let energy_for = |decay: f32| -> f32 {
            let mut p = pattern;
            p.lanes[0].decay = decay;
            let mut eng = Engine::new(sample_rate);
            let mut buf = vec![0.0f32; len];
            eng.render_block(
                Some(audio),
                &p,
                true,
                audible,
                0.0,
                bps,
                0.5,
                None,
                buf.len(),
                |_| 1.0,
                |i, l, _| buf[i] = l,
            );
            buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32
        };
        let e50 = energy_for(0.50);
        let e75 = energy_for(0.75);
        let e90 = energy_for(0.90);
        let e98 = energy_for(0.98);
        let e100 = energy_for(1.00);
        assert!(e50 < e75 && e75 < e90 && e90 < e98 && e98 <= e100,
            "decay energy should increase monotonically: 50%={e50}, 75%={e75}, 90%={e90}, 98%={e98}, 100%={e100}");
        assert!(
            e98 > e100 * 0.85,
            "98% decay should be close to 100% without a cliff: 98%={e98}, 100%={e100}"
        );
    }
}
