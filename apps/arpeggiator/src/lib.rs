mod editor;
mod engine;
mod params;
mod profile;
mod session;
pub mod ui;

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use nice_plug::midi::{Channel, Key, VoiceID};
use nice_plug::prelude::*;

use editor::ArpEditor;
use engine::{ArpEngine, MidiNoteEvent, StepPattern};
use params::ArpeggiatorParams;
use session::{Clock, Shared, Snapshot, UiCommand};

pub(crate) const WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(780.0, 492.0);
pub(crate) const MIN_WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(680.0, 492.0);
const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;
const RESIZE_HINT: ResizeHint = ResizeHint::resizable().with_min_logical_size(MIN_WINDOW_SIZE);
const MAX_BLOCK_EVENTS: usize = 256;

pub struct Arpeggiator {
    params: Arc<ArpeggiatorParams>,
    shared: Shared,
    editor_state: Arc<ui::EditorState>,
    repaint_notifier: ui::Repaint,
    initial_editor: Option<ArpEditor>,
    cmd_rx: rtrb::Consumer<UiCommand>,
    snapshot_tx: triple_buffer::Input<Snapshot>,
    engine: ArpEngine,
    pattern: StepPattern,
    pattern_src: String,
    pattern_serial: u64,
    has_audio_input: bool,
    ui_view: UiView,
    ui_hot: bool,
}

impl Default for Arpeggiator {
    fn default() -> Self {
        let params = Arc::new(ArpeggiatorParams::default());
        let shared = Shared::new();
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(64);
        let (snapshot_tx, snapshot_rx) = triple_buffer::triple_buffer(&Snapshot::default());
        let editor = ArpEditor::new(params.clone(), shared.clone(), cmd_tx, snapshot_rx);

        Self {
            params,
            shared,
            editor_state: ui::new_state(WINDOW_SIZE),
            repaint_notifier: ui::new_repaint(),
            initial_editor: Some(editor),
            cmd_rx,
            snapshot_tx,
            engine: ArpEngine::new(DEFAULT_SAMPLE_RATE),
            pattern: StepPattern::default(),
            pattern_src: String::new(),
            pattern_serial: 0,
            has_audio_input: true,
            ui_view: UiView::default(),
            ui_hot: false,
        }
    }
}

impl Arpeggiator {
    fn poll_pattern(&mut self) {
        let Some(guard) = self.params.step_pattern.try_lock() else {
            return;
        };
        if *guard == self.pattern_src {
            return;
        }
        self.pattern_src.clone_from(&guard);
        drop(guard);
        self.pattern = StepPattern::from_persist(&self.pattern_src);
        self.pattern_serial = self.pattern_serial.wrapping_add(1);
    }

    fn poll_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                UiCommand::ToggleKey(key) => self.engine.toggle_virtual_key(key),
                UiCommand::PressKey(key) => self.engine.press_virtual_key(key),
                UiCommand::ClearHeld => self.engine.clear_held(),
            }
        }
    }
}

impl Plugin for Arpeggiator {
    const NAME: &'static str = "Arpeggiator";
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
        self.shared.held_low.store(0, Ordering::Relaxed);
        self.shared.held_high.store(0, Ordering::Relaxed);
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        self.poll_pattern();
        self.poll_commands();

        let frames = buffer.samples();
        if !self.has_audio_input {
            for channel in buffer.as_slice().iter_mut() {
                let count = frames.min(channel.len());
                channel[..count].fill(0.0);
            }
        }

        let standalone = context.plugin_api() == PluginApi::Standalone;
        self.shared.standalone.store(standalone, Ordering::Relaxed);

        let transport = context.transport();
        let clock = Clock::from_transport(
            standalone,
            transport.playing,
            transport.tempo,
            self.params.tempo.value() as f64,
        );
        let host_pos_beats = transport.pos_beats();
        let config = self.params.config();

        // Collect incoming note events into a stack-allocated fixed buffer.
        let mut in_events = [MidiNoteEvent {
            timing: 0,
            channel: 0,
            key: 0,
            velocity: 0.0,
            is_note_on: false,
        }; MAX_BLOCK_EVENTS];
        let mut in_len = 0usize;

        while let Some(event) = context.next_event() {
            match event {
                NoteEvent::NoteOn {
                    timing,
                    channel,
                    key,
                    velocity,
                    ..
                } => {
                    if let Some(key_num) = key.number()
                        && in_len < MAX_BLOCK_EVENTS
                    {
                        in_events[in_len] = MidiNoteEvent {
                            timing: timing.min(frames.saturating_sub(1) as u32),
                            channel: channel.number().unwrap_or(0),
                            key: key_num,
                            velocity,
                            is_note_on: velocity > 0.0,
                        };
                        in_len += 1;
                    }
                }
                NoteEvent::NoteOff {
                    timing,
                    channel,
                    key,
                    velocity,
                    ..
                } => {
                    if let Some(key_num) = key.number()
                        && in_len < MAX_BLOCK_EVENTS
                    {
                        in_events[in_len] = MidiNoteEvent {
                            timing: timing.min(frames.saturating_sub(1) as u32),
                            channel: channel.number().unwrap_or(0),
                            key: key_num,
                            velocity,
                            is_note_on: false,
                        };
                        in_len += 1;
                    }
                }
                NoteEvent::Choke { .. } => {
                    self.engine.clear_held();
                }
                other => {
                    let _ = context.try_send_event(other);
                }
            }
        }

        let mut out_events = [MidiNoteEvent {
            timing: 0,
            channel: 0,
            key: 0,
            velocity: 0.0,
            is_note_on: false,
        }; MAX_BLOCK_EVENTS];
        let mut out_len = 0usize;

        self.engine.process_block(
            frames,
            f64::from(clock.bpm),
            clock.host_playing,
            host_pos_beats,
            config,
            &self.pattern,
            &in_events[..in_len],
            |ev| {
                if out_len < MAX_BLOCK_EVENTS {
                    out_events[out_len] = ev;
                    out_len += 1;
                }
            },
        );

        for ev in &out_events[..out_len] {
            let note_event = if ev.is_note_on {
                NoteEvent::NoteOn {
                    timing: ev.timing,
                    voice_id: VoiceID::Wildcard,
                    channel: Channel::Number(ev.channel),
                    key: Key::Number(ev.key),
                    velocity: ev.velocity,
                }
            } else {
                NoteEvent::NoteOff {
                    timing: ev.timing,
                    voice_id: VoiceID::Wildcard,
                    channel: Channel::Number(ev.channel),
                    key: Key::Number(ev.key),
                    velocity: ev.velocity,
                }
            };
            let _ = context.try_send_event(note_event);
        }

        let running = config.enabled && self.engine.has_active_notes();
        let (held_low, held_high) = self.engine.held_bitmask();
        let held_count = self.engine.active_note_count().min(255) as u8;
        let has_clearable = self.engine.has_latched_or_virtual();

        if running || self.ui_hot {
            self.shared.running.store(running, Ordering::Relaxed);
            self.shared
                .active_step
                .store(self.engine.active_step(), Ordering::Relaxed);
            self.shared.active_note.store(
                self.engine.sounding_note().map(i32::from).unwrap_or(-1),
                Ordering::Relaxed,
            );
        }
        self.shared.held_low.store(held_low, Ordering::Relaxed);
        self.shared.held_high.store(held_high, Ordering::Relaxed);

        let next_view = UiView {
            host_playing: clock.host_playing,
            host_tempo: clock.host_tempo,
            standalone,
            bpm_tenth: clock.bpm_tenth(),
            pattern: self.pattern_serial,
            params: self.params.fingerprint(),
            held_low,
            held_high,
            has_clearable,
        };

        // Live step playhead and active sounding key animate via Core Animation
        // from Shared atomics. Wake the editor only on structural changes or run/stop edges.
        if ui_wake(self.ui_view, next_view, self.ui_hot, running) {
            if self.ui_view != next_view {
                self.snapshot_tx.write(Snapshot {
                    clock,
                    held_low,
                    held_high,
                    held_count,
                    has_clearable,
                });
            }
            self.ui_view = next_view;
            self.ui_hot = running;
            if ui::is_open(&self.editor_state) {
                ui::request_repaint(&self.repaint_notifier);
            }
        }

        if running || !self.engine.is_idle() {
            ProcessStatus::KeepAlive
        } else {
            ProcessStatus::Normal
        }
    }
}

impl ClapPlugin for Arpeggiator {
    const CLAP_ID: &'static str = "com.littlesounddevices.arpeggiator";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Tempo-synced MIDI arpeggiator");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::NoteEffect, ClapFeature::Utility];
}

impl Vst3Plugin for Arpeggiator {
    const VST3_CLASS_ID: [u8; 16] = *b"LsdMidiArpPlug01";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Tools];
}

/// Structural editor view fingerprint. Live step & sounding output note are
/// deliberately excluded so steady arpeggiation never triggers a window present.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct UiView {
    host_playing: bool,
    host_tempo: bool,
    standalone: bool,
    bpm_tenth: i16,
    pattern: u64,
    params: u64,
    held_low: u64,
    held_high: u64,
    has_clearable: bool,
}

fn ui_wake(previous: UiView, next: UiView, was_hot: bool, hot: bool) -> bool {
    previous != next || was_hot != hot
}

nice_export_clap!(Arpeggiator);
nice_export_vst3!(Arpeggiator);

#[cfg(test)]
mod ui_wake_tests {
    use super::*;

    fn view() -> UiView {
        UiView {
            host_playing: false,
            host_tempo: false,
            standalone: true,
            bpm_tenth: 1200,
            pattern: 1,
            params: 42,
            held_low: 1u64 << 60,
            held_high: 0,
            has_clearable: true,
        }
    }

    #[test]
    fn steady_arpeggiation_does_not_wake_editor() {
        let steady = view();
        assert!(!ui_wake(steady, steady, true, true));
        assert!(!ui_wake(steady, steady, false, false));
    }

    #[test]
    fn run_edge_and_chord_change_wake_once() {
        let base = view();
        assert!(ui_wake(base, base, false, true));
        assert!(ui_wake(base, base, true, false));
        let mut chord_changed = base;
        chord_changed.held_high |= 1u64 << 0;
        assert!(ui_wake(base, chord_changed, true, true));
    }
}
