//! Random projects, changed at random while they play, to tell whether two versions of the engine
//! sound exactly the same. Everything the graph puts out is compared bit for bit: audio, meters,
//! recordings, MIDI and the transport.
//!
//! To compare two versions, write the fingerprints of both and diff the files:
//! `DAW_FINGERPRINTS=/path/to/file cargo test -p daw-engine --release fingerprints -- --ignored`
//! With `DAW_AUDIO_THREADS=4`, that many threads render each project.

use std::fmt::Write as _;

use super::*;
use daw_core::{CountIn, ExpressionKind, MetronomeConfig, SetTrackRoutingPayload};

const STEPS: usize = 80;
const PARAM: u32 = 7;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(1);
        splitmix64(self.0)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// FNV-1a over 64-bit words.
#[derive(Clone, Copy)]
struct Fingerprint(u64);

impl Fingerprint {
    fn new() -> Self {
        Self(0xCBF2_9CE4_8422_2325)
    }

    fn add(&mut self, word: u64) {
        self.0 = (self.0 ^ word).wrapping_mul(0x100_0000_01B3);
        self.0 ^= self.0 >> 29;
    }

    fn samples(&mut self, samples: &[f32]) {
        for s in samples {
            self.add(s.to_bits() as u64);
        }
    }

    fn midi(&mut self, event: MidiEventKind) {
        let (kind, channel, a, b) = match event {
            MidiEventKind::NoteOn { channel, note, velocity } => (1, channel, note, velocity),
            MidiEventKind::NoteOff { channel, note, velocity } => (2, channel, note, velocity),
            MidiEventKind::ControlChange { channel, controller, value } => {
                (3, channel, controller, value)
            }
            MidiEventKind::PitchBend { channel, value } => {
                let [low, high] = value.to_le_bytes();
                (4, channel, low, high)
            }
            MidiEventKind::ChannelPressure { channel, value } => (5, channel, value, 0),
            MidiEventKind::PolyPressure { channel, note, value } => (6, channel, note, value),
        };
        self.add(u64::from_le_bytes([kind, channel, a, b, 0, 0, 0, 0]));
    }

    fn meter(&mut self, id: TrackId, level: MeterLevel) {
        self.add(id.0);
        for channel in [level.left, level.right] {
            self.samples(&[channel.peak, channel.held, channel.rms]);
        }
    }
}

/// Eight voices whose phase, like everything else in a plugin, depends on all blocks before.
struct Synth {
    phase: [f32; 8],
    held: [Option<u8>; 8],
    next: usize,
}

impl AudioProcessor for Synth {
    fn prepare(&mut self, _: f64, _: usize) {}

    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi: &[MidiEvent],
        _: &mut MidiBuffer,
        context: &ProcessContext,
    ) {
        let mut events = midi.iter().peekable();
        for i in 0..left.len() {
            while let Some(event) = events.next_if(|e| e.sample_offset as usize <= i) {
                match event.kind {
                    MidiEventKind::NoteOn { note, velocity, channel } if velocity > 0 => {
                        self.held[self.next] = Some(note.wrapping_add(channel));
                        self.next = (self.next + 1) % self.held.len();
                    }
                    MidiEventKind::NoteOn { note, channel, .. }
                    | MidiEventKind::NoteOff { note, channel, .. } => {
                        for held in &mut self.held {
                            if *held == Some(note.wrapping_add(channel)) {
                                *held = None;
                            }
                        }
                    }
                    MidiEventKind::ControlChange { controller: 123, .. } => self.held = [None; 8],
                    MidiEventKind::ControlChange { .. } => {}
                    MidiEventKind::PitchBend { channel, value } => {
                        self.phase[usize::from(channel % 8)] += f32::from(value) * 1e-5;
                    }
                    MidiEventKind::ChannelPressure { channel, value }
                    | MidiEventKind::PolyPressure { channel, value, .. } => {
                        self.phase[usize::from(channel % 8)] += f32::from(value) * 1e-3;
                    }
                }
            }
            for (phase, held) in self.phase.iter_mut().zip(&self.held) {
                if let Some(note) = held {
                    *phase = (*phase + 0.001 * (*note as f32 + 1.0)).fract();
                    let s = (*phase - 0.5) * 0.1;
                    left[i] += s;
                    right[i] -= s * 0.5;
                }
            }
        }
        if context.is_playing {
            left[0] += (context.sample_position % 97) as f32 * 1e-5;
        }
    }
}

/// An echo: feeds back, and keeps sounding after its input ends.
struct Echo {
    line: Vec<[f32; 2]>,
    at: usize,
    feedback: f32,
}

impl AudioProcessor for Echo {
    fn prepare(&mut self, _: f64, _: usize) {}

    fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        _: &[MidiEvent],
        _: &mut MidiBuffer,
        _: &ProcessContext,
    ) {
        for (l, r) in left.iter_mut().zip(right) {
            let [echo_l, echo_r] = self.line[self.at];
            self.line[self.at] = [*l + echo_r * self.feedback, *r + echo_l * self.feedback];
            self.at = (self.at + 1) % self.line.len();
            *l += echo_l;
            *r += echo_r;
        }
    }

    fn set_parameter(&mut self, param_id: u32, normalized: f64) {
        assert_eq!(param_id, PARAM);
        self.feedback = normalized as f32 * 0.8;
    }
}

/// Replaces notes with others, like an arpeggiator.
struct Transpose(u8);

impl AudioProcessor for Transpose {
    fn prepare(&mut self, _: f64, _: usize) {}

    fn process(
        &mut self,
        _: &mut [f32],
        _: &mut [f32],
        midi: &[MidiEvent],
        out: &mut MidiBuffer,
        _: &ProcessContext,
    ) {
        out.mark_replaced();
        for event in midi {
            let kind = match event.kind {
                MidiEventKind::NoteOn { channel, note, velocity } => MidiEventKind::NoteOn {
                    channel,
                    note: (note + self.0) & 0x7F,
                    velocity,
                },
                MidiEventKind::NoteOff { channel, note, velocity } => MidiEventKind::NoteOff {
                    channel,
                    note: (note + self.0) & 0x7F,
                    velocity,
                },
                // Lost, as with plugins that only know notes.
                _ => continue,
            };
            out.push(MidiEvent { sample_offset: event.sample_offset, kind });
        }
    }
}

fn random_device(rng: &mut Rng) -> Box<dyn AudioProcessor> {
    match rng.below(4) {
        0 => Box::new(Synth { phase: [0.0; 8], held: [None; 8], next: 0 }),
        1 => Box::new(Transpose(rng.below(12) as u8)),
        2 => Box::new(GainDevice { gain: rng.unit() * 1.5 }),
        _ => Box::new(Echo {
            line: vec![[0.0; 2]; 50 + rng.below(3000)],
            at: 0,
            feedback: rng.unit() * 0.7,
        }),
    }
}

fn random_note_event(rng: &mut Rng) -> MidiEventKind {
    let (channel, note) = (rng.below(3) as u8, 40 + rng.below(20) as u8);
    match rng.below(5) {
        0 | 1 => MidiEventKind::NoteOn { channel, note, velocity: rng.below(128) as u8 },
        2 | 3 => MidiEventKind::NoteOff { channel, note, velocity: 0 },
        _ => MidiEventKind::ControlChange { channel, controller: 1, value: rng.below(128) as u8 },
    }
}

struct Session {
    rng: Rng,
    sample_rate: u32,
    track_ids: Vec<TrackId>,
    return_ids: Vec<TrackId>,
    next_id: u64,
    devices: Vec<(TrackId, DeviceId)>,
    sources: Vec<Arc<AudioBuffer>>,
    options: Options,
}

#[derive(Clone, Copy, Default)]
struct Options {
    /// Whether some tracks play MPE.
    has_mpe: bool,
    /// Whether tracks and returns are moved in the project.
    moves_tracks: bool,
}

impl Session {
    fn new(seed: u64, options: Options) -> Self {
        let mut rng = Rng(seed.wrapping_mul(0x1234_5678_9ABC_DEF1));
        let sample_rate = rng.pick(&[44_100, 48_000]);
        let sources = (0..3)
            .map(|_| {
                let frames = 500 + rng.below(20_000);
                let mut noise = || (0..frames).map(|_| rng.unit() - 0.5).collect::<Vec<_>>();
                let (left, right) = (noise(), noise());
                let rate = rng.pick(&[44_100, 48_000]);
                Arc::new(AudioBuffer::from_stereo(rate, left, right))
            })
            .collect();
        let tracks = 1 + rng.below(16) as u64;
        let returns = rng.below(5) as u64;
        Self {
            rng,
            sample_rate,
            track_ids: (1..=tracks).map(TrackId).collect(),
            return_ids: (101..101 + returns).map(TrackId).collect(),
            next_id: 1_000,
            devices: Vec::new(),
            sources,
            options,
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn any_track(&mut self) -> TrackId {
        let i = self.rng.below(self.track_ids.len());
        self.track_ids[i]
    }

    /// A track, a return or the master.
    fn any_strip(&mut self) -> TrackId {
        let i = self.rng.below(self.track_ids.len() + self.return_ids.len() + 1);
        let strips = self.track_ids.iter().chain(&self.return_ids);
        strips.copied().nth(i).unwrap_or(Project::MASTER_ID)
    }

    fn channel(&mut self) -> AudioChannel {
        let first = 1 + self.rng.below(4) as u16;
        if self.rng.chance(60) {
            AudioChannel::Stereo(first)
        } else {
            AudioChannel::Mono(first)
        }
    }

    fn routing(&mut self, kind: TrackKind) -> RtTrackRouting {
        let mut routing = RtTrackRouting::default_for(kind);
        let audio_out = match self.rng.below(10) {
            0..=4 => AudioOutputDest::Master,
            5 => AudioOutputDest::SendsOnly,
            6 => AudioOutputDest::ExtOut,
            _ => AudioOutputDest::Track(self.any_track()),
        };
        routing.audio_out = audio_out;
        routing.audio_out_channel = self.channel();
        if matches!(kind, TrackKind::Return | TrackKind::Master) {
            if kind == TrackKind::Master || matches!(routing.audio_out, AudioOutputDest::Track(_)) {
                routing.audio_out = AudioOutputDest::Master;
            }
            return routing;
        }
        routing.monitor = self.rng.pick(&[MonitorMode::In, MonitorMode::Auto, MonitorMode::Off]);
        routing.audio_in = match self.rng.below(5) {
            0 => RtAudioInputSource::NoInput,
            1 => RtAudioInputSource::ExtIn,
            2 => RtAudioInputSource::Device,
            _ => RtAudioInputSource::Track(self.any_track()),
        };
        routing.audio_in_channel = self.channel();
        routing.audio_in_tap = self.rng.pick(&[
            TrackTapPoint::PreFx,
            TrackTapPoint::PostFx,
            TrackTapPoint::PostMixer,
        ]);
        routing.midi_in = match self.rng.below(5) {
            0 => RtMidiInputSource::NoInput,
            1 => RtMidiInputSource::AllIns,
            2 => RtMidiInputSource::Device,
            _ => RtMidiInputSource::Track(self.any_track()),
        };
        routing.midi_in_channel = if self.rng.chance(70) {
            MidiChannelFilter::All
        } else {
            MidiChannelFilter::Channel(1 + self.rng.below(3) as u8)
        };
        routing.midi_out = match self.rng.below(4) {
            0 => RtMidiOutputDest::NoOutput,
            1 => RtMidiOutputDest::Device,
            _ => RtMidiOutputDest::Track(self.any_track()),
        };
        routing.midi_out_channel = 1 + self.rng.below(3) as u8;
        routing.mpe = self.options.has_mpe && self.rng.chance(60);
        routing
    }

    fn clips(&mut self, kind: TrackKind) -> Vec<Clip> {
        (0..self.rng.below(4))
            .map(|_| {
                let clip = if kind == TrackKind::Audio {
                    let source = self.rng.below(self.sources.len());
                    let source = Arc::clone(&self.sources[source]);
                    let mut audio = AudioClip::new(source, "clip.wav".into(), None);
                    if self.rng.chance(50) {
                        audio.gain = self.rng.unit() * 2.0;
                        audio.offset_secs = self.rng.unit() as f64 * 0.1;
                    }
                    ClipKind::Audio(audio)
                } else {
                    // Now and then more than what fits in the queue between two tracks.
                    let most = if self.rng.chance(10) { 2_000 } else { 40 };
                    let mut notes: Vec<_> = (0..self.rng.below(most))
                        .map(|_| MidiNote {
                            pitch: 30 + self.rng.below(40) as u8,
                            velocity: 1 + self.rng.below(127) as u8,
                            start_beat: self.rng.unit() as f64 * 2.0,
                            duration_beats: 0.01 + self.rng.unit() as f64 * 0.5,
                            probability: self.rng.pick(&[1.0, 1.0, 0.5]),
                            ..Default::default()
                        })
                        .collect();
                    for note in notes.iter_mut().filter(|_| self.options.has_mpe) {
                        note.edit_expression(|e| {
                            for kind in ExpressionKind::ALL {
                                let value = self.rng.unit() * 2.0 - 0.5;
                                e.insert_point(kind, self.rng.unit().into(), value);
                            }
                        });
                    }
                    ClipKind::Midi(MidiClip::new(notes))
                };
                Clip {
                    id: ClipId(self.id()),
                    name: String::new(),
                    start_beat: self.rng.unit() as f64 * 2.0,
                    length_beats: 0.1 + self.rng.unit() as f64 * 4.0,
                    loop_length_beats: 0.1 + self.rng.unit() as f64 * 2.0,
                    cut_beats: 0.0,
                    kind: clip,
                }
            })
            .collect()
    }

    fn automation(&mut self, track_id: TrackId) -> Vec<AutomationLane> {
        (0..self.rng.below(4))
            .map(|_| {
                let device = self.devices.iter().find(|(track, _)| *track == track_id);
                let send = self.return_ids.first().copied().unwrap_or(TrackId(0));
                let param = self.rng.pick(&[
                    MixerParam::Volume,
                    MixerParam::Pan,
                    MixerParam::Mute,
                    MixerParam::Send(send),
                ]);
                let target = match device {
                    Some(&(_, device_id)) if self.rng.chance(40) => {
                        AutomationTarget::Device { device_id, param_id: PARAM }
                    }
                    _ => AutomationTarget::Mixer(param),
                };
                let mut lane = AutomationLane::new(target, "lane", param.value_kind(), 0.5);
                for _ in 0..1 + self.rng.below(6) {
                    lane.insert_point(self.rng.unit() as f64 * 4.0, self.rng.unit());
                }
                lane
            })
            .collect()
    }

    fn strip(&mut self, id: TrackId, kind: TrackKind) -> TrackRuntimeState {
        let mut state = simple_track(id, kind);
        state.volume = self.rng.unit() * 1.5;
        state.pan = if self.rng.chance(50) { 0.0 } else { self.rng.unit() * 2.0 - 1.0 };
        state.muted = self.rng.chance(15);
        state.routing = self.routing(kind);
        if matches!(kind, TrackKind::Return | TrackKind::Master) {
            return state;
        }
        state.soloed = self.rng.chance(6);
        state.armed = self.rng.chance(20);
        state.audio_in_slot = self.rng.pick(&[None, Some(0), Some(1)]);
        state.midi_in_port = self.rng.pick(&[None, Some(0), Some(1)]);
        state.midi_out_port = self.rng.pick(&[None, Some(0), Some(1)]);
        state.clips = self.clips(kind);
        for _ in 0..self.rng.below(4) {
            // Now and then a return that does not exist, or the same one twice.
            let i = self.rng.below(self.return_ids.len() + 1);
            state.sends.push(SendLevel {
                return_id: self.return_ids.get(i).copied().unwrap_or(TrackId(999)),
                amount: if self.rng.chance(20) { 0.0 } else { self.rng.unit() },
            });
        }
        if self.rng.chance(30) {
            state.automation = self.automation(id);
        }
        state
    }

    fn sync(&mut self) -> EngineCommand {
        let mut tracks: Vec<_> = self
            .track_ids
            .clone()
            .into_iter()
            // The kind of a track never changes.
            .map(|id| {
                let kind = if id.0 % 2 == 0 { TrackKind::Audio } else { TrackKind::Midi };
                self.strip(id, kind)
            })
            .collect();
        let mut returns: Vec<_> = self
            .return_ids
            .clone()
            .into_iter()
            .map(|id| self.strip(id, TrackKind::Return))
            .collect();
        for section in [&mut tracks, &mut returns] {
            let by = self.rng.below(section.len());
            if self.options.moves_tracks {
                section.rotate_left(by);
            }
        }
        let mut master = self.strip(Project::MASTER_ID, TrackKind::Master);
        master.muted = self.rng.chance(3);
        EngineCommand::SyncTracks(Box::new(SyncTracksPayload { tracks, returns, master }))
    }

    fn insert_device(&mut self) -> EngineCommand {
        let track_id = self.any_strip();
        let device_id = DeviceId(self.id());
        self.devices.push((track_id, device_id));
        EngineCommand::InsertDevice {
            track_id,
            device_id,
            processor: random_device(&mut self.rng),
        }
    }

    fn command(&mut self) -> EngineCommand {
        let beat = self.rng.unit() as f64 * 4.0;
        let device = (!self.devices.is_empty()).then(|| {
            let i = self.rng.below(self.devices.len());
            self.devices[i]
        });
        let track_id = self.any_strip();
        match self.rng.below(31) {
            0..=2 => EngineCommand::Play,
            3 => EngineCommand::Stop,
            4 => EngineCommand::PlayAfterCountIn { bars: 1 },
            5 => EngineCommand::SeekSamples((beat * 20_000.0) as u64),
            6 => EngineCommand::SetBpm(60.0 + self.rng.below(200) as f64),
            7 | 8 => EngineCommand::SetLoop {
                enabled: self.rng.chance(70),
                start_beat: beat,
                end_beat: beat + self.rng.unit() as f64 * 0.5,
            },
            9 => EngineCommand::SetStopAtSample(
                self.rng.chance(50).then_some((beat * 20_000.0) as u64),
            ),
            10 | 11 => EngineCommand::SetRecording(self.rng.chance(70)),
            12 => EngineCommand::SetMetronome(MetronomeConfig {
                enabled: self.rng.chance(50),
                count_in: CountIn::None,
                only_while_recording: self.rng.chance(50),
                volume: self.rng.unit(),
            }),
            13 => EngineCommand::PlayPreview {
                buffer: Arc::clone(&self.sources[0]),
                start_frame: self.rng.below(400) as u64,
            },
            14 => EngineCommand::StopPreview,
            15 => EngineCommand::SetVolume { track_id, volume: self.rng.unit() * 1.5 },
            16 => EngineCommand::SetPan { track_id, pan: self.rng.unit() * 2.0 - 1.0 },
            17 | 18 => EngineCommand::SetMute { track_id, muted: self.rng.chance(40) },
            19 | 20 => EngineCommand::SetSolo { track_id, soloed: self.rng.chance(40) },
            21 => EngineCommand::SetArmed { track_id, armed: self.rng.chance(50) },
            22 => {
                let track_id = self.any_track();
                let kind = if track_id.0 % 2 == 0 { TrackKind::Audio } else { TrackKind::Midi };
                EngineCommand::SetTrackRouting(Box::new(SetTrackRoutingPayload {
                    track_id,
                    routing: self.routing(kind),
                    audio_in_slot: self.rng.pick(&[None, Some(0), Some(1)]),
                    midi_in_port: self.rng.pick(&[None, Some(0), Some(1)]),
                    midi_out_port: self.rng.pick(&[None, Some(0), Some(1)]),
                }))
            }
            23 => EngineCommand::SetSend {
                track_id,
                return_id: self.return_ids.first().copied().unwrap_or(TrackId(999)),
                amount: self.rng.unit(),
            },
            24 => self.insert_device(),
            25 => match device {
                Some((track_id, device_id)) => EngineCommand::SetDeviceBypass {
                    track_id,
                    device_id,
                    bypassed: self.rng.chance(50),
                },
                None => EngineCommand::Play,
            },
            26 => match device {
                Some((track_id, device_id)) if self.rng.chance(50) => {
                    EngineCommand::RemoveDevice { track_id, device_id }
                }
                Some((track_id, device_id)) => {
                    EngineCommand::MoveDevice { track_id, device_id, index: self.rng.below(3) }
                }
                None => EngineCommand::Play,
            },
            27 => EngineCommand::SetTrackAutomation {
                track_id,
                lanes: self.automation(track_id),
            },
            28 | 29 => EngineCommand::LiveMidiEvent {
                track_id,
                event: random_note_event(&mut self.rng),
            },
            _ => {
                match self.rng.below(4) {
                    0 => {
                        let id = self.id();
                        self.track_ids.push(TrackId(id));
                    }
                    1 if self.track_ids.len() > 1 => {
                        let i = self.rng.below(self.track_ids.len());
                        self.track_ids.remove(i);
                    }
                    2 => {
                        self.return_ids.pop();
                    }
                    _ => {}
                }
                self.sync()
            }
        }
    }
}

/// Everything that came out, one fingerprint per block, and the loudest sample.
struct Played {
    blocks: Vec<u64>,
    peak: f32,
}

fn play(seed: u64, threads: usize, options: Options) -> Played {
    let mut session = Session::new(seed, options);
    let block = session.rng.pick(&[64, 128, 512]);
    let sample_rate = session.sample_rate;
    let channels = session.rng.pick(&[1, 2, 2, 2, 4, 6]);

    let (mut graph, mut cmd_tx, mut drop_rx, mut meter_rx, transport) =
        make_graph(sample_rate, block);
    if threads > 1 {
        graph.set_workers(Some(Workers::start(threads, false).unwrap()));
        graph.schedule.always_parallel = true;
    }
    let (rec_audio_tx, mut rec_audio_rx) = rtrb::RingBuffer::new(1024);
    let (rec_midi_tx, mut rec_midi_rx) = rtrb::RingBuffer::new(4096);
    graph.set_recording_outputs(rec_audio_tx, rec_midi_tx);
    let (mut midi_in_tx, midi_in_rx) = rtrb::RingBuffer::new(256);
    let (midi_out_tx, mut midi_out_rx) = rtrb::RingBuffer::new(8192);
    graph.set_midi_io(midi_in_rx, midi_out_tx);
    let mut inputs = Vec::new();
    for (slot, input_channels) in [(0, 2), (1, 3)] {
        let (tx, rx) = rtrb::RingBuffer::new(65_536);
        let input_rate = session.rng.pick(&[44_100, 48_000]);
        graph.set_audio_input_slot(slot, Some(rx), input_channels, input_rate);
        inputs.push((tx, input_channels));
    }

    let first = session.sync();
    cmd_tx.push(first).unwrap();
    for _ in 0..session.rng.below(session.track_ids.len() * 2) {
        let insert = session.insert_device();
        cmd_tx.push(insert).unwrap();
    }
    // Watching devices only looks at the sound.
    let watched = session.track_ids[seed as usize % session.track_ids.len()];
    cmd_tx.push(EngineCommand::WatchDevices(watched)).unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();

    let mut played = Played { blocks: Vec::with_capacity(STEPS), peak: 0.0 };
    for _ in 0..STEPS {
        for _ in 0..session.rng.below(4) {
            let command = session.command();
            cmd_tx.push(command).unwrap();
        }
        let frames = match session.rng.below(4) {
            0 => 1 + session.rng.below(block * 2),
            _ => block,
        };
        for (tx, input_channels) in &mut inputs {
            for _ in 0..(frames + session.rng.below(3)) * *input_channels {
                let _ = tx.push(session.rng.unit() - 0.5);
            }
        }
        for _ in 0..session.rng.below(4) {
            let event = random_note_event(&mut session.rng);
            let _ = midi_in_tx.push(IncomingMidiEvent { port_idx: session.rng.below(2), event });
        }

        let mut out = vec![f32::NAN; frames * channels];
        graph.process_block(&mut out, channels);

        let mut print = Fingerprint::new();
        print.samples(&out);
        let meters = meter_rx.read();
        for &(id, level) in meters.track_meters.iter().chain(&meters.return_meters) {
            print.meter(id, level);
        }
        print.meter(Project::MASTER_ID, meters.master_meter);
        while let Ok(chunk) = rec_audio_rx.pop() {
            print.add(chunk.track_id.0);
            print.add(chunk.start_sample);
            print.add(chunk.frames as u64);
            print.samples(&chunk.left);
            print.samples(&chunk.right);
        }
        while let Ok(event) = rec_midi_rx.pop() {
            print.add(event.track_id.0);
            print.add(event.sample_position);
            print.midi(event.event);
        }
        while let Ok(event) = midi_out_rx.pop() {
            print.add(event.port_idx as u64);
            print.midi(event.event);
        }
        while drop_rx.pop().is_ok() {}
        let transport = transport.snapshot();
        print.add(transport.sample_position);
        print.add(transport.is_playing as u64 | (transport.is_recording as u64) << 1);

        played.blocks.push(print.0);
        for s in &out {
            assert!(s.is_finite(), "seed {seed}: put out {s}");
            played.peak = played.peak.max(s.abs());
        }
    }
    played
}

/// Play the projects `seeds` on all cores, in the order of the seeds. `threads` render each.
fn play_all(seeds: std::ops::Range<u64>, threads: usize, options: Options) -> Vec<Played> {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let at_once = cores.div_ceil(threads);
    let next = std::sync::atomic::AtomicU64::new(seeds.start);
    let mut played: Vec<(u64, Played)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..at_once)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if seed >= seeds.end {
                            return mine;
                        }
                        mine.push((seed, play(seed, threads, options)));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    played.sort_by_key(|(seed, _)| *seed);
    played.into_iter().map(|(_, played)| played).collect()
}

/// Neither moving tracks while they play nor the number of threads changes anything, not even in
/// routing loops.
#[test]
fn random_projects_play_the_same_in_any_order_and_on_any_number_of_threads() {
    for has_mpe in [false, true] {
        let alone = play_all(0..60, 1, Options { has_mpe, moves_tracks: false });
        for threads in [1, 2, 8] {
            let together = play_all(0..60, threads, Options { has_mpe, moves_tracks: true });
            for (seed, (a, b)) in alone.iter().zip(&together).enumerate() {
                assert_eq!(a.blocks, b.blocks, "seed {seed} on {threads} threads");
            }
        }
        let audible = alone.iter().filter(|p| p.peak > 0.01).count();
        assert!(audible > 45, "only {audible} of 60 projects make a sound");
    }
}

#[test]
#[ignore = "writes a file, to compare two versions of the engine"]
fn fingerprints() {
    let path = std::env::var("DAW_FINGERPRINTS").expect("DAW_FINGERPRINTS is not set");
    let seeds = std::env::var("DAW_SEEDS").map_or(20_000, |n| n.parse().unwrap());
    let threads = std::env::var("DAW_AUDIO_THREADS").map_or(1, |n| n.parse().unwrap());
    let mut text = String::new();
    for (seed, played) in play_all(0..seeds, threads, Options::default()).iter().enumerate() {
        write!(text, "{seed}").unwrap();
        for block in &played.blocks {
            write!(text, " {block:016x}").unwrap();
        }
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
}
