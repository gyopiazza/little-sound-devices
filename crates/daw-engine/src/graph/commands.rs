//! Changes sent by the app, applied between blocks.

use super::*;

/// What a track keeps when the app sends its state anew.
pub(super) struct SavedTrack {
    id: TrackId,
    devices: DeviceChain,
    active_notes: [u64; 2],
    mute_gain: f32,
    route_gain: f32,
    meter: Meter,
}

impl AudioGraph {
    pub(super) fn sync_track_list(
        dest: &mut Vec<TrackNode>,
        incoming: &mut Vec<TrackRuntimeState>,
        saved: &mut Vec<SavedTrack>,
        drop_tx: &mut RetireQueue,
    ) {
        saved.clear();
        // 1. Extract existing device chains and ramp/note state into `saved`, keeping old
        //    `TrackRuntimeState`s in `dest` temporarily so we can swap them into `incoming`.
        for node in dest.iter_mut() {
            let devices = std::mem::replace(&mut node.devices, DeviceChain::new());
            if saved.len() < saved.capacity() {
                saved.push(SavedTrack {
                    id: node.state.id,
                    devices,
                    active_notes: node.active_notes,
                    mute_gain: node.mute_gain,
                    route_gain: node.route_gain,
                    meter: node.meter,
                });
            } else {
                let mut devs = devices;
                devs.retire_all(drop_tx);
            }
        }

        // 2. Swap incoming states into `dest` and move old states into `incoming` (reusing
        //    `incoming`'s heap buffer so the entire batch retires in one `SyncPayload` push).
        let common = dest.len().min(incoming.len());
        for i in 0..common {
            std::mem::swap(&mut dest[i].state, &mut incoming[i]);
            dest[i].clear_automation();
            dest[i].live_midi_len = 0;
            dest[i].routed_midi_len = 0;
            dest[i].last_midi_len = 0;
            dest[i].resolved = ResolvedRouting::default();
        }
        if incoming.len() > common {
            for state in incoming.drain(common..) {
                if dest.len() < dest.capacity() {
                    dest.push(TrackNode::new(state));
                } else {
                    drop_tx.retire_track(state);
                }
            }
        } else {
            while dest.len() > common {
                if let Some(old_node) = dest.pop() {
                    if incoming.len() < incoming.capacity() {
                        incoming.push(old_node.state);
                    } else {
                        drop_tx.retire_track(old_node.state);
                    }
                }
            }
        }

        // 3. Re-attach preserved device chains and smooth gain/note state by TrackId.
        for node in dest.iter_mut() {
            let default_gain = if node.state.muted { 0.0 } else { 1.0 };
            if let Some(pos) = saved.iter().position(|old| old.id == node.state.id) {
                let old = saved.swap_remove(pos);
                node.devices = old.devices;
                node.active_notes = old.active_notes;
                node.mute_gain = old.mute_gain;
                node.route_gain = old.route_gain;
                node.meter = old.meter;
            } else {
                node.meter = Meter::default();
                node.active_notes = [0, 0];
                node.mute_gain = default_gain;
                node.route_gain = default_gain;
            }
        }

        // 4. Retire any processors that belonged to removed tracks.
        while let Some(mut old) = saved.pop() {
            old.devices.retire_all(drop_tx);
        }
    }

    /// Precompute resolved per-track routing indices, topological processing order, and which
    /// tracks have to wait for each other.
    /// Called only on topology changes (`SyncTracks` / `SetTrackRouting`), zero heap allocations.
    pub(super) fn rebuild_routing_plan(&mut self) {
        let track_count = self.tracks.len().min(MAX_TRACKS);
        let active_returns = self.returns.len().min(MAX_RETURNS);
        let mut in_degree = [0u16; MAX_TRACKS];
        for t in &mut self.tracks {
            t.resolved = ResolvedRouting::default();
        }

        // 1. Resolve all track-index, return-send, and hardware-slot references once.
        for i in 0..track_count {
            let mut send_return_idx = [None; MAX_RETURNS];
            for (s_idx, send) in self.tracks[i].state.sends.iter().take(MAX_RETURNS).enumerate() {
                send_return_idx[s_idx] = self.returns[..active_returns]
                    .iter()
                    .position(|r| r.state.id == send.return_id)
                    .map(|idx| idx as u8);
            }
            let tid = self.tracks[i].state.id;
            let audio_in_slot = match self.tracks[i].state.routing.audio_in {
                RtAudioInputSource::ExtIn => Some(
                    self.tracks[i]
                        .state
                        .audio_in_slot
                        .unwrap_or(0)
                        .min(MAX_AUDIO_IN_SLOTS - 1),
                ),
                RtAudioInputSource::Device => self.tracks[i]
                    .state
                    .audio_in_slot
                    .filter(|&s| s < MAX_AUDIO_IN_SLOTS),
                RtAudioInputSource::NoInput | RtAudioInputSource::Track(_) => None,
            };
            let audio_in_track_idx = match self.tracks[i].state.routing.audio_in {
                RtAudioInputSource::Track(src_id) if src_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == src_id),
                _ => None,
            };
            let audio_out_track_idx = match self.tracks[i].state.routing.audio_out {
                AudioOutputDest::Track(dst_id) if dst_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == dst_id),
                _ => None,
            };
            let midi_in_track_idx = match self.tracks[i].state.routing.midi_in {
                RtMidiInputSource::Track(src_id) if src_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == src_id),
                _ => None,
            };
            let midi_out_track_idx = match self.tracks[i].state.routing.midi_out {
                RtMidiOutputDest::Track(dst_id) if dst_id != tid => self.tracks[..track_count]
                    .iter()
                    .position(|t| t.state.id == dst_id),
                _ => None,
            };

            // Not replaced as a whole: tracks before this one may have set its taps.
            let resolved = &mut self.tracks[i].resolved;
            resolved.audio_in_slot = audio_in_slot;
            resolved.audio_in_track_idx = audio_in_track_idx;
            resolved.audio_out_track_idx = audio_out_track_idx;
            resolved.midi_in_track_idx = midi_in_track_idx;
            resolved.midi_out_track_idx = midi_out_track_idx;
            resolved.send_return_idx = send_return_idx;

            if let Some(src_idx) = audio_in_track_idx {
                in_degree[i] = in_degree[i].saturating_add(1);
                let tap = self.tracks[i].state.routing.audio_in_tap;
                let src = &mut self.tracks[src_idx].resolved;
                match tap {
                    TrackTapPoint::PreFx => src.pre_fx_tapped = true,
                    TrackTapPoint::PostFx => src.post_fx_tapped = true,
                    TrackTapPoint::PostMixer => src.post_mixer_tapped = true,
                }
            }
            if let Some(src_idx) = midi_in_track_idx {
                in_degree[i] = in_degree[i].saturating_add(1);
                self.tracks[src_idx].resolved.midi_tapped = true;
            }
            if let Some(dst_idx) = audio_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_add(1);
                self.tracks[dst_idx].resolved.has_in_bus_source = true;
                self.tracks[i].resolved.post_mixer_tapped = true;
            }
            if let Some(dst_idx) = midi_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_add(1);
                self.tracks[i].resolved.midi_tapped = true;
            }
        }

        // 2. Kahn's topological sort into `self.track_order` (breaks cycles deterministically).
        let mut visited = [false; MAX_TRACKS];
        let mut order_len = 0usize;
        while order_len < track_count {
            let next = (0..track_count)
                .find(|&i| !visited[i] && in_degree[i] == 0)
                .or_else(|| (0..track_count).find(|&i| !visited[i]));
            let Some(u) = next else {
                break;
            };
            visited[u] = true;
            self.track_order[order_len] = u;
            order_len += 1;

            for v in 0..track_count {
                if visited[v] {
                    continue;
                }
                let rv = self.tracks[v].resolved;
                if rv.audio_in_track_idx == Some(u) {
                    in_degree[v] = in_degree[v].saturating_sub(1);
                }
                if rv.midi_in_track_idx == Some(u) {
                    in_degree[v] = in_degree[v].saturating_sub(1);
                }
            }
            let ru = self.tracks[u].resolved;
            if let Some(dst_idx) = ru.audio_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_sub(1);
            }
            if let Some(dst_idx) = ru.midi_out_track_idx {
                in_degree[dst_idx] = in_degree[dst_idx].saturating_sub(1);
            }
        }
        self.track_order_len = order_len;

        // 3. Link the tracks that feed each track. From the last to the first, so that each list
        //    ends up in the order they are rendered.
        let mut position = [0usize; MAX_TRACKS];
        for (pos, &u) in self.track_order[..order_len].iter().enumerate() {
            position[u] = pos;
        }
        for &u in self.track_order[..order_len].iter().rev() {
            let resolved = self.tracks[u].resolved;
            if let Some(dst) = resolved.audio_out_track_idx {
                if position[u] < position[dst] {
                    let first = self.tracks[dst].resolved.first_audio_feed.replace(u);
                    self.tracks[u].resolved.next_audio_feed = first;
                } else {
                    self.tracks[u].resolved.audio_out_is_late = true;
                }
            }
            if let Some(dst) = resolved.midi_out_track_idx {
                if position[u] < position[dst] {
                    let first = self.tracks[dst].resolved.first_midi_feed.replace(u);
                    self.tracks[u].resolved.next_midi_feed = first;
                } else {
                    self.tracks[u].resolved.midi_out_is_late = true;
                }
            }
        }

        // 4. Have tracks and returns wait for those they need. In a routing loop, the order above
        //    counts: a track reads what one after it left from the last block, so that one has to
        //    wait before it writes something new.
        self.schedule.tasks.reset(order_len + active_returns);
        self.schedule.senders = Default::default();
        for (pos, &u) in self.track_order[..order_len].iter().enumerate() {
            let resolved = &self.tracks[u].resolved;
            for linked in [
                resolved.audio_in_track_idx,
                resolved.audio_out_track_idx,
                resolved.midi_in_track_idx,
                resolved.midi_out_track_idx,
            ] {
                if let Some(other) = linked.map(|idx| position[idx]) {
                    self.schedule.tasks.add(pos.min(other), pos.max(other));
                }
            }
            for ret_idx in resolved.send_return_idx.into_iter().flatten() {
                let ret_idx = ret_idx as usize;
                self.schedule.senders[ret_idx].insert(pos);
                self.schedule.tasks.add(pos, order_len + ret_idx);
            }
        }
    }

    pub(super) fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                EngineCommand::Play => self.start_playing(),
                EngineCommand::PlayAfterCountIn { bars } => {
                    if self.is_playing {
                        self.is_playing = false;
                        self.mark_all_midi_notes_off();
                    }
                    self.count_in_left = self.metronome.count_in_samples(
                        bars,
                        self.sample_position,
                        self.sample_rate as f64,
                        self.bpm,
                    );
                    if self.count_in_left == 0 {
                        self.start_playing();
                    }
                }
                EngineCommand::Stop => {
                    self.count_in_left = 0;
                    self.is_recording = false;
                    self.stop_at_sample = None;
                    if self.is_playing {
                        self.is_playing = false;
                        self.mark_all_midi_notes_off();
                    }
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SetStopAtSample(stop_at) => {
                    self.stop_at_sample = stop_at;
                }
                EngineCommand::SetRecording(recording) => {
                    self.is_recording = recording;
                }
                EngineCommand::SeekSamples(pos) => {
                    self.sample_position = pos;
                    self.mark_all_midi_notes_off();
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SetBpm(bpm) => {
                    if bpm.is_finite() && bpm > 0.0 {
                        let previous = self.bpm;
                        self.bpm = bpm.clamp(Project::MIN_BPM, Project::MAX_BPM);
                        if self.count_in_left > 0 && self.bpm != previous {
                            let left = self.count_in_left as f64 * previous / self.bpm;
                            self.count_in_left = (left.round() as u64).max(1);
                        }
                    }
                }
                EngineCommand::SetBeatsPerBar(beats) => {
                    self.metronome.beats_per_bar = beats.max(1);
                }
                EngineCommand::SetMetronome(config) => {
                    self.metronome.config = config;
                }
                EngineCommand::PlayPreview {
                    buffer,
                    start_frame,
                } => {
                    self.preview.play(buffer, start_frame, &mut self.drop_tx);
                }
                EngineCommand::StopPreview => self.preview.stop(&mut self.drop_tx),
                EngineCommand::SetPreviewGain(gain) => self.preview.gain = gain,
                EngineCommand::SetLoop {
                    enabled,
                    start_beat,
                    end_beat,
                } => {
                    self.loop_enabled = enabled;
                    if start_beat.is_finite() && end_beat.is_finite() {
                        let start = start_beat.max(0.0);
                        let end = end_beat.max(start);
                        self.loop_start_beat = start;
                        self.loop_end_beat = end;
                    }
                }
                EngineCommand::SyncTracks(mut payload) => {
                    std::mem::swap(&mut self.master.state, &mut payload.master);
                    self.master.clear_automation();

                    Self::sync_track_list(
                        &mut self.tracks,
                        &mut payload.tracks,
                        &mut self.saved_tracks,
                        &mut self.drop_tx,
                    );
                    Self::sync_track_list(
                        &mut self.returns,
                        &mut payload.returns,
                        &mut self.saved_tracks,
                        &mut self.drop_tx,
                    );
                    self.drop_tx.retire(RetiredResource::SyncPayload(payload));
                    self.rebuild_routing_plan();
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SyncTrackClips { track_id, clips } => {
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.state.id == track_id) {
                        let old = std::mem::replace(&mut t.state.clips, clips);
                        self.drop_tx.retire(RetiredResource::Clips(old));
                    } else {
                        self.drop_tx.retire(RetiredResource::Clips(clips));
                    }
                }
                EngineCommand::SetVolume { track_id, volume } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.volume = volume.max(0.0);
                    }
                }
                EngineCommand::SetPan { track_id, pan } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.pan = pan.clamp(-1.0, 1.0);
                    }
                }
                EngineCommand::SetMute { track_id, muted } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.muted = muted;
                    }
                }
                EngineCommand::SetSolo { track_id, soloed } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.soloed = soloed;
                    }
                }
                EngineCommand::SetArmed { track_id, armed } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.armed = armed;
                    }
                }
                EngineCommand::SetMonitorMode { track_id, monitor } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.state.routing.monitor = monitor;
                    }
                }
                EngineCommand::SetTrackRouting(payload) => {
                    if let Some(t) = self.find_track_mut(payload.track_id) {
                        t.state.routing = payload.routing;
                        t.state.audio_in_slot = payload.audio_in_slot;
                        t.state.midi_in_port = payload.midi_in_port;
                        t.state.midi_out_port = payload.midi_out_port;
                    }
                    self.drop_tx.retire(RetiredResource::TrackRouting(payload));
                    self.rebuild_routing_plan();
                    self.idle_zero_meter_publishes = 0;
                }
                EngineCommand::SetAudioInputSlot {
                    slot,
                    rx,
                    channels,
                    sample_rate,
                } => {
                    self.set_audio_input_slot(slot, rx, channels, sample_rate);
                }
                EngineCommand::SetSend {
                    track_id,
                    return_id,
                    amount,
                } => {
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.state.id == track_id) {
                        if let Some(send) =
                            t.state.sends.iter_mut().find(|s| s.return_id == return_id)
                        {
                            send.amount = amount.clamp(0.0, 1.0);
                        }
                    }
                }
                EngineCommand::InsertDevice {
                    track_id,
                    device_id,
                    processor,
                } => {
                    // `processor.prepare(...)` is executed on the UI thread in `AudioEngine::send`
                    // so the real-time audio thread never locks, allocates, or activates plugins.
                    let node = DeviceNode {
                        id: device_id,
                        bypassed: false,
                        processor,
                    };
                    let rejected = if let Some(t) = self.find_track_mut(track_id) {
                        t.devices.insert(node)
                    } else {
                        Some(node.processor)
                    };
                    if let Some(proc) = rejected {
                        self.drop_tx.retire(RetiredResource::Processor(proc));
                    }
                }
                EngineCommand::RemoveDevice {
                    track_id,
                    device_id,
                } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        if let Some(removed) = t.devices.remove(device_id) {
                            self.drop_tx
                                .retire(RetiredResource::Processor(removed.processor));
                        }
                    }
                }
                EngineCommand::MoveDevice {
                    track_id,
                    device_id,
                    index,
                } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.devices.move_to(device_id, index);
                    }
                }
                EngineCommand::SetDeviceBypass {
                    track_id,
                    device_id,
                    bypassed,
                } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.devices.set_bypass(device_id, bypassed);
                    }
                }
                EngineCommand::SetTrackAutomation { track_id, lanes } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        let old = std::mem::replace(&mut t.state.automation, lanes);
                        t.clear_automation();
                        self.drop_tx.retire(RetiredResource::Automation(old));
                    } else {
                        self.drop_tx.retire(RetiredResource::Automation(lanes));
                    }
                }
                EngineCommand::LiveMidiEvent { track_id, event } => {
                    if let Some(t) = self.find_track_mut(track_id) {
                        t.push_live_midi(event);
                    }
                }
            }
        }
    }
}
