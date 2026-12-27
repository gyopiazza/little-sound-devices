mod editor;
mod engine;
mod line;
mod params;
mod profile;
mod session;
mod sources;
pub mod ui;

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use nice_plug::midi::{Channel, Key, VoiceID};
use nice_plug::prelude::*;

use editor::BassEditor;
use engine::{Engine, MidiNote, Transport};
use line::{Edits, Line, Settings};
use params::BasslineParams;
use session::{Shared, Snapshot, UiCommand};

pub(crate) const WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(920.0, 652.0);
pub(crate) const MIN_WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(860.0, 652.0);
const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;
const RESIZE_HINT: ResizeHint = ResizeHint::resizable().with_min_logical_size(MIN_WINDOW_SIZE);
const MAX_BLOCK_EVENTS: usize = 256;

const SILENT_NOTE: MidiNote = MidiNote {
    timing: 0,
    channel: 0,
    key: 0,
    velocity: 0.0,
    on: false,
};

/// Note events of one block, on the stack. Extra events are dropped.
struct Notes {
    notes: [MidiNote; MAX_BLOCK_EVENTS],
    len: usize,
}

impl Notes {
    fn new() -> Self {
        Self {
            notes: [SILENT_NOTE; MAX_BLOCK_EVENTS],
            len: 0,
        }
    }

    fn push(&mut self, note: MidiNote) {
        if let Some(slot) = self.notes.get_mut(self.len) {
            *slot = note;
            self.len += 1;
        }
    }

    fn as_slice(&self) -> &[MidiNote] {
        &self.notes[..self.len]
    }
}

pub struct Bassline {
    params: Arc<BasslineParams>,
    shared: Shared,
    editor_state: Arc<ui::EditorState>,
    repaint_notifier: ui::Repaint,
    initial_editor: Option<BassEditor>,
    cmd_rx: rtrb::Consumer<UiCommand>,
    snapshot_tx: triple_buffer::Input<Snapshot>,
    engine: Engine,
    settings: Settings,
    edits: Edits,
    /// `settings` and `edits` resolved. Redone only when one of them changes.
    line: Line,
    has_audio_input: bool,
    ui_view: UiView,
}

impl Default for Bassline {
    fn default() -> Self {
        let params = Arc::new(BasslineParams::default());
        let shared = Shared::new();
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(64);
        let (snapshot_tx, snapshot_rx) = triple_buffer::triple_buffer(&Snapshot::default());
        let editor = BassEditor::new(params.clone(), shared.clone(), cmd_tx, snapshot_rx);
        let settings = params.selected().settings();
        let edits = Edits::default();

        Self {
            params,
            shared,
            editor_state: ui::new_state(WINDOW_SIZE),
            repaint_notifier: ui::new_repaint(),
            initial_editor: Some(editor),
            cmd_rx,
            snapshot_tx,
            engine: Engine::new(DEFAULT_SAMPLE_RATE),
            settings,
            edits,
            line: Line::resolve(&settings, &edits),
            has_audio_input: true,
            ui_view: UiView::default(),
        }
    }
}

impl Bassline {
    fn refresh_line(&mut self) {
        let pattern = self.params.selected();
        let settings = pattern.settings();
        // The editor holds the lock only to copy. If it does so right now, the
        // edits are picked up in the next block.
        let edits = pattern.edits.try_lock().map_or(self.edits, |edits| *edits);
        if settings != self.settings || edits != self.edits {
            self.settings = settings;
            self.edits = edits;
            self.line = Line::resolve(&settings, &edits);
        }
    }
}

impl Plugin for Bassline {
    const NAME: &'static str = "Bassline";
    const VENDOR: &'static str = "Little Sound Devices";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    // Provide stereo pass-through first for maximum host compatibility (Ableton Live,
    // Reaper, Bitwig, Cubase, etc.), plus output-only and mono fallbacks.
    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: &[],
            aux_output_ports: &[],
            names: PortNames {
                layout: Some("Stereo Pass-Through"),
                main_input: Some("In"),
                main_output: Some("Out"),
                aux_inputs: &[],
                aux_outputs: &[],
            },
        },
        AudioIOLayout {
            main_input_channels: None,
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: &[],
            aux_output_ports: &[],
            names: PortNames {
                layout: Some("Stereo"),
                main_input: None,
                main_output: Some("Out"),
                aux_inputs: &[],
                aux_outputs: &[],
            },
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(1),
            aux_input_ports: &[],
            aux_output_ports: &[],
            names: PortNames {
                layout: Some("Mono Pass-Through"),
                main_input: Some("In"),
                main_output: Some("Out"),
                aux_inputs: &[],
                aux_outputs: &[],
            },
        },
    ];

    const MIDI_INPUT: MidiConfig = MidiConfig::Basic;
    const MIDI_OUTPUT: MidiConfig = MidiConfig::Basic;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type Editor = ui::PluginEditor;
    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        let editor = self.initial_editor.take()?;
        ui::open(
            self.editor_state.clone(),
            self.repaint_notifier.clone(),
            Self::NAME,
            RESIZE_HINT,
            editor,
        )
    }

    fn activate(
        &mut self,
        audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        context: &mut impl ActivateContext<Self>,
    ) -> bool {
        self.engine.set_sample_rate(buffer_config.sample_rate);
        self.has_audio_input = audio_io_layout.main_input_channels.is_some();
        self.shared.standalone.store(
            context.plugin_api() == PluginApi::Standalone,
            Ordering::Relaxed,
        );
        true
    }

    fn reset(&mut self) {
        self.engine.reset();
        self.shared.running.store(false, Ordering::Relaxed);
        self.shared.active_step.store(-1, Ordering::Relaxed);
        self.shared.active_note.store(-1, Ordering::Relaxed);
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        self.refresh_line();
        while let Ok(command) = self.cmd_rx.pop() {
            match command {
                UiCommand::ToggleRun => self.engine.toggle_run(),
            }
        }

        let frames = buffer.samples();
        if !self.has_audio_input {
            for channel in buffer.as_slice().iter_mut() {
                let count = frames.min(channel.len());
                channel[..count].fill(0.0);
            }
        }

        // The standalone wrapper's transport always plays, so there only Run
        // starts the pattern and the BPM parameter sets the tempo.
        let standalone = context.plugin_api() == PluginApi::Standalone;
        self.shared.standalone.store(standalone, Ordering::Relaxed);
        let host = context.transport();
        let host_playing = host.playing && !standalone;
        let host_tempo = host.tempo.filter(|_| !standalone);
        let transport = Transport {
            bpm: host_tempo.unwrap_or_else(|| f64::from(self.params.tempo.value())),
            playing: host_playing,
            beats: host.pos_beats(),
        };

        let last_frame = frames.saturating_sub(1) as u32;
        let mut inputs = Notes::new();
        while let Some(event) = context.next_event() {
            match event {
                NoteEvent::NoteOn {
                    timing,
                    channel,
                    key,
                    velocity,
                    ..
                } => {
                    if let Some(key) = key.number() {
                        inputs.push(MidiNote {
                            timing: timing.min(last_frame),
                            channel: channel.number().unwrap_or(0),
                            key,
                            velocity,
                            on: velocity > 0.0,
                        });
                    }
                }
                NoteEvent::NoteOff {
                    timing,
                    channel,
                    key,
                    velocity,
                    ..
                } => {
                    if let Some(key) = key.number() {
                        inputs.push(MidiNote {
                            timing: timing.min(last_frame),
                            channel: channel.number().unwrap_or(0),
                            key,
                            velocity,
                            on: false,
                        });
                    }
                }
                NoteEvent::Choke { .. } => self.engine.release_keys(),
                other => {
                    let _ = context.try_send_event(other);
                }
            }
        }

        let mut outputs = Notes::new();
        self.engine.process(
            frames,
            transport,
            &self.params.config(),
            &self.line,
            inputs.as_slice(),
            |note| outputs.push(note),
        );
        for note in outputs.as_slice() {
            let _ = context.try_send_event(note_event(note));
        }

        let running = self.engine.running();
        let position = self.engine.position().map_or(-1, |step| step as i32);
        let sounding = self.engine.sounding().map_or(-1, i32::from);
        self.shared.running.store(running, Ordering::Relaxed);
        self.shared.active_step.store(position, Ordering::Relaxed);
        self.shared.active_note.store(sounding, Ordering::Relaxed);

        // The playhead and the sounding note are drawn by the overlay from
        // `Shared`. Wake the editor only when anything else changes.
        let view = UiView {
            snapshot: Snapshot {
                running,
                host_playing,
                host_tempo: host_tempo.is_some(),
                // A tenth is all that is shown, so a drifting host tempo stays quiet.
                bpm: (transport.bpm as f32 * 10.0).round() / 10.0,
                played_root: self.engine.played_root(),
            },
            params: self.params.fingerprint(),
        };
        if view != self.ui_view {
            self.snapshot_tx.write(view.snapshot);
            self.ui_view = view;
            if ui::is_open(&self.editor_state) {
                ui::request_repaint(&self.repaint_notifier);
            }
        }

        if running {
            ProcessStatus::KeepAlive
        } else {
            ProcessStatus::Normal
        }
    }
}

fn note_event(note: &MidiNote) -> NoteEvent<()> {
    let voice_id = VoiceID::Wildcard;
    let channel = Channel::Number(note.channel);
    let key = Key::Number(note.key);
    if note.on {
        NoteEvent::NoteOn {
            timing: note.timing,
            voice_id,
            channel,
            key,
            velocity: note.velocity,
        }
    } else {
        NoteEvent::NoteOff {
            timing: note.timing,
            voice_id,
            channel,
            key,
            velocity: note.velocity,
        }
    }
}

/// What the editor shows. The step and note that play now are left out on
/// purpose, so steady playback never presents a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct UiView {
    snapshot: Snapshot,
    params: u64,
}

impl ClapPlugin for Bassline {
    const CLAP_ID: &'static str = "com.littlesounddevices.bassline";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Tempo-synced MIDI bassline generator");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::NoteEffect, ClapFeature::Utility];
}

impl Vst3Plugin for Bassline {
    const VST3_CLASS_ID: [u8; 16] = *b"LsdMidiBassline1";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Tools];
}

nice_export_clap!(Bassline);
nice_export_vst3!(Bassline);
