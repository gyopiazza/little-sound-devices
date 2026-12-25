//! Where the tracks come together: returns, the master and everything that leaves the graph.

use super::*;

impl AudioGraph {
    /// Pass on what the tracks rendered, in their order: to the master and hardware outputs, to
    /// recordings, and to tracks that come before the one feeding them.
    pub(super) fn deliver_tracks(&mut self, out: &mut [f32], channels: usize, block: &Block) {
        let frames = block.frames;
        for order_pos in 0..self.track_order_len {
            let idx = self.track_order[order_pos];
            let track = &self.tracks[idx];
            let output = track.output;
            let track_id = track.state.id;

            if output.records_audio {
                if let Some(tx) = &mut self.rec_audio_tx {
                    let (left, right) = self.track_buses.input.get(idx, frames);
                    push_recorded_audio(tx, track_id, block.start, left, right);
                }
            }
            if output.records_midi {
                if let Some(tx) = &mut self.rec_midi_tx {
                    for ev in &self.track_midi[idx].recorded {
                        let _ = tx.push(RecordedMidiEvent {
                            track_id,
                            sample_position: block.start + ev.sample_offset as u64,
                            event: ev.kind,
                        });
                    }
                }
            }
            if output.midi_to_device {
                if let (Some(port_idx), Some(tx)) =
                    (track.state.midi_out_port, &mut self.midi_out_tx)
                {
                    let channel = track.midi_out_channel();
                    for ev in &self.track_midi[idx].events {
                        let event = ev.kind.with_channel(channel);
                        let _ = tx.push(OutgoingMidiEvent { port_idx, event });
                    }
                }
            }
            if output.to_main {
                let (left, right) = self.track_buses.signal.get(idx, frames);
                let routing = &track.state.routing;
                match routing.audio_out {
                    AudioOutputDest::Master => {
                        add(&mut self.master_left[..frames], left);
                        add(&mut self.master_right[..frames], right);
                    }
                    AudioOutputDest::ExtOut => add_to_hw_out(
                        out,
                        channels,
                        routing.audio_out_channel,
                        left,
                        right,
                        frames,
                    ),
                    // Bypasses the master; the sends still get it.
                    AudioOutputDest::SendsOnly => {}
                    AudioOutputDest::Track(_) => {}
                }
            }

            // In a routing loop, some track has to come before one that feeds it. It gets that
            // signal in the next block.
            let resolved = &track.resolved;
            let midi_dest = resolved.midi_out_track_idx.filter(|_| resolved.midi_out_is_late);
            if let Some(dest) = resolved.audio_out_track_idx.filter(|_| resolved.audio_out_is_late) {
                self.track_buses.pass_audio_on(track, idx, dest, frames);
            }
            if let Some(dest) = midi_dest {
                self.pass_midi_on(idx, dest);
            }
        }
    }

    pub(super) fn render_return(&mut self, ret_idx: usize, any_soloed: bool, block: &Block) {
        let frames = block.frames;
        let mut signal = self.return_buses.of(ret_idx, frames);

        let mut has_audio = false;
        for &track_idx in &self.track_order[..self.track_order_len] {
            let track = &self.tracks[track_idx];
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
                let (left, right) = self.track_buses.signal.get(track_idx, frames);
                add_scaled(signal.left, left, amount);
                add_scaled(signal.right, right, amount);
            }
        }

        let midi = &mut self.return_midi[ret_idx];
        self.returns[ret_idx].render_return(signal, midi, has_audio, any_soloed, block);
    }

    pub(super) fn deliver_returns(&mut self, out: &mut [f32], channels: usize, block: &Block) {
        let frames = block.frames;
        for (idx, ret) in self.returns.iter().enumerate().take(MAX_RETURNS) {
            if !ret.output.to_main {
                continue;
            }
            let (left, right) = self.return_buses.get(idx, frames);
            match ret.state.routing.audio_out {
                AudioOutputDest::Master => {
                    add(&mut self.master_left[..frames], left);
                    add(&mut self.master_right[..frames], right);
                }
                AudioOutputDest::ExtOut => add_to_hw_out(
                    out,
                    channels,
                    ret.state.routing.audio_out_channel,
                    left,
                    right,
                    frames,
                ),
                AudioOutputDest::SendsOnly | AudioOutputDest::Track(_) => {}
            }
        }
    }

    pub(super) fn render_master(&mut self, out: &mut [f32], channels: usize, block: &Block) {
        let frames = block.frames;
        let master = &mut self.master;
        let m_l = &mut self.master_left[..frames];
        let m_r = &mut self.master_right[..frames];

        if master.devices.has_active() {
            let midi = &mut self.master_midi;
            midi.events.clear();
            master.devices.process_in_place(
                m_l,
                m_r,
                &mut midi.events,
                &mut midi.from_device,
                &block.context,
                false,
            );
        }

        let mut peak_l = 0.0f32;
        let mut peak_r = 0.0f32;
        let audible = !master.eff_muted();
        let target = if audible { 1.0f32 } else { 0.0f32 };
        let mut cur_mute = master.mute_gain;

        if audible || cur_mute > 0.0 {
            let (mut gain_l, mut gain_r, step_l, step_r) = master.gain_ramp(frames);
            if step_l == 0.0 && step_r == 0.0 && cur_mute == target {
                let eff_gl = gain_l * cur_mute;
                let eff_gr = gain_r * cur_mute;
                if (eff_gl - 1.0).abs() > f32::EPSILON || (eff_gr - 1.0).abs() > f32::EPSILON {
                    for i in 0..frames {
                        let l = m_l[i] * eff_gl;
                        let r = m_r[i] * eff_gr;
                        m_l[i] = l;
                        m_r[i] = r;
                        peak_l = peak_l.max(l.abs());
                        peak_r = peak_r.max(r.abs());
                    }
                } else {
                    for i in 0..frames {
                        peak_l = peak_l.max(m_l[i].abs());
                        peak_r = peak_r.max(m_r[i].abs());
                    }
                }
            } else {
                for i in 0..frames {
                    cur_mute = step_ramp(cur_mute, target, block.ramp_step);
                    gain_l += step_l;
                    gain_r += step_r;
                    let l = m_l[i] * gain_l * cur_mute;
                    let r = m_r[i] * gain_r * cur_mute;
                    m_l[i] = l;
                    m_r[i] = r;
                    peak_l = peak_l.max(l.abs());
                    peak_r = peak_r.max(r.abs());
                }
                master.mute_gain = cur_mute;
            }

            let channel = master.state.routing.audio_out_channel;
            add_to_hw_out(out, channels, channel, m_l, m_r, frames);
        }

        master.output.meter = if audible || cur_mute > 0.0 {
            master.update_meter(peak_l, peak_r, block.meter_decay)
        } else {
            master.reset_meter();
            MeterLevel::default()
        };
    }

    /// The metronome and the sample preview go straight to the output, so the master fader,
    /// effects and meters ignore them.
    pub(super) fn add_click_and_preview(
        &mut self,
        out: &mut [f32],
        channels: usize,
        block: &Block,
    ) {
        let frames = block.frames;
        let channel = self.master.state.routing.audio_out_channel;
        let left = &mut self.scratch_left[..frames];
        let right = &mut self.scratch_right[..frames];

        let config = self.metronome.config;
        let counting_in = self.count_in_left > 0;
        let ticking = config.enabled
            && (counting_in
                || (self.is_playing && (self.is_recording || !config.only_while_recording)));
        if ticking || self.metronome.is_sounding() {
            let start = ticking.then(|| block.start as i64 - self.count_in_left as i64);
            self.metronome
                .render(left, start, block.context.sample_rate, block.context.bpm);
            add_to_hw_out(out, channels, channel, left, left, frames);
        }

        if self.preview.is_active() {
            self.preview.render(left, right, self.sample_rate, &mut self.drop_tx);
            add_to_hw_out(out, channels, channel, left, right, frames);
        }
    }

    pub(super) fn publish_meters(&mut self) {
        let meters = self.meter_tx.input_buffer_mut();
        meters.track_meters.clear();
        meters.return_meters.clear();
        for &idx in &self.track_order[..self.track_order_len] {
            let track = &self.tracks[idx];
            if meters.track_meters.len() < meters.track_meters.capacity() {
                meters.track_meters.push((track.state.id, track.output.meter));
            }
        }
        for ret in self.returns.iter().take(MAX_RETURNS) {
            if meters.return_meters.len() < meters.return_meters.capacity() {
                meters.return_meters.push((ret.state.id, ret.output.meter));
            }
        }
        meters.master_meter = self.master.output.meter;
        self.meter_tx.publish();
    }
}

impl TrackNode {
    /// `signal` has the sum of the sends if `has_audio`, or else what the previous block left.
    fn render_return(
        &mut self,
        mut signal: StereoMut<'_>,
        midi: &mut TrackMidi,
        has_audio: bool,
        any_soloed: bool,
        block: &Block,
    ) {
        self.output = TrackOutput::default();
        let audible = !self.eff_muted() && (!any_soloed || self.state.soloed);
        let target_mute = if audible { 1.0f32 } else { 0.0f32 };
        let has_devices = self.devices.has_active();

        if !has_audio && !has_devices {
            self.mute_gain =
                advance_ramp(self.mute_gain, target_mute, block.ramp_step, block.frames);
            self.sync_gain_targets();
            if audible || self.mute_gain > 0.0 {
                self.output.meter = self.update_meter(0.0, 0.0, block.meter_decay);
            } else {
                self.reset_meter();
            }
            return;
        }

        if !has_audio {
            signal.clear();
        }
        if has_devices {
            midi.events.clear();
            self.devices.process_in_place(
                signal.left,
                signal.right,
                &mut midi.events,
                &mut midi.from_device,
                &block.context,
                false,
            );
        }

        let mut cur_mute = self.mute_gain;
        if !audible && cur_mute <= 0.0 {
            self.reset_meter();
            return;
        }

        let mut peak_l = 0.0f32;
        let mut peak_r = 0.0f32;
        let (mut gain_l, mut gain_r, step_l, step_r) = self.gain_ramp(block.frames);
        let settled = step_l == 0.0 && step_r == 0.0 && cur_mute == target_mute;
        let samples = signal.left.iter_mut().zip(signal.right.iter_mut());
        if settled && matches!(self.state.routing.audio_out, AudioOutputDest::Master) {
            let eff_gl = gain_l * cur_mute;
            let eff_gr = gain_r * cur_mute;
            for (r_l, r_r) in samples {
                let l = *r_l * eff_gl;
                let r = *r_r * eff_gr;
                *r_l = l;
                *r_r = r;
                peak_l = peak_l.max(l.abs());
                peak_r = peak_r.max(r.abs());
            }
        } else {
            for (r_l, r_r) in samples {
                cur_mute = step_ramp(cur_mute, target_mute, block.ramp_step);
                gain_l += step_l;
                gain_r += step_r;
                let l = *r_l * gain_l * cur_mute;
                let r = *r_r * gain_r * cur_mute;
                *r_l = l;
                *r_r = r;
                peak_l = peak_l.max(l.abs());
                peak_r = peak_r.max(r.abs());
            }
            self.mute_gain = cur_mute;
        }
        self.output.to_main = true;
        if audible || cur_mute > 0.0 {
            self.output.meter = self.update_meter(peak_l, peak_r, block.meter_decay);
        } else {
            self.reset_meter();
        }
    }
}

fn push_recorded_audio(
    tx: &mut rtrb::Producer<RecordedAudioChunk>,
    track_id: TrackId,
    start: u64,
    left: &[f32],
    right: &[f32],
) {
    let frames = left.len();
    let mut off = 0usize;
    while off < frames {
        let n = (frames - off).min(RECORD_AUDIO_CHUNK_FRAMES);
        if let Ok(mut chunk) = tx.write_chunk_uninit(1) {
            let (first, _) = chunk.as_mut_slices();
            let slot_ptr = first[0].as_mut_ptr();
            // Initialize RecordedAudioChunk directly inside the ring buffer
            // to avoid 2 KiB stack zeroing + triple memcpy per chunk.
            // SAFETY: writes every field of the one slot requested, and at most `n` samples from
            // `off` on, which both slices have.
            unsafe {
                std::ptr::addr_of_mut!((*slot_ptr).track_id).write(track_id);
                std::ptr::addr_of_mut!((*slot_ptr).start_sample).write(start + off as u64);
                std::ptr::addr_of_mut!((*slot_ptr).frames).write(n as u16);
                let dst_l = std::ptr::addr_of_mut!((*slot_ptr).left) as *mut f32;
                let dst_r = std::ptr::addr_of_mut!((*slot_ptr).right) as *mut f32;
                std::ptr::copy_nonoverlapping(left[off..off + n].as_ptr(), dst_l, n);
                std::ptr::copy_nonoverlapping(right[off..off + n].as_ptr(), dst_r, n);
                if n < RECORD_AUDIO_CHUNK_FRAMES {
                    let rem = RECORD_AUDIO_CHUNK_FRAMES - n;
                    std::ptr::write_bytes(dst_l.add(n), 0, rem);
                    std::ptr::write_bytes(dst_r.add(n), 0, rem);
                }
                chunk.commit_all();
            }
        }
        off += n;
    }
}
