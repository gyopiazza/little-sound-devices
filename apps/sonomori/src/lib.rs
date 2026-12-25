mod document;
mod editor;
mod edits;
mod engine;
mod excluded;
mod features;
mod grooves;
mod json;
mod locked;
mod params;
mod pattern;
mod profile;
mod sample;
mod score;
mod session;
mod slice;
pub mod ui;

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use nice_plug::prelude::*;

use editor::SonomoriEditor;
use edits::PatternEdits;
use engine::{Audio, Engine, Preview};
use excluded::Excluded;
use locked::Locked;
use params::{SonomoriParams, gen_params};
use pattern::{GenParams, cache_key};
use score::{LANES, MAX_STEPS, Pattern, cursor_f32, step_at, step_cursor};
use session::{
    BeatCursor, Clock, LanePlayhead, LoadStatus, METER_ACTIVE, Shared, Snapshot, beats_from_samples,
};
use slice::sensitivity_bucket;

pub(crate) const WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(960.0, 638.0);
pub(crate) const MIN_WINDOW_SIZE: nice_plug::editor::dpi::LogicalSize<f32> =
    nice_plug::editor::dpi::LogicalSize::new(760.0, 638.0);
const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;
const RESIZE_HINT: ResizeHint = ResizeHint::resizable().with_min_logical_size(MIN_WINDOW_SIZE);

pub struct Sonomori {
    params: Arc<SonomoriParams>,
    shared: Shared,
    editor_state: Arc<ui::EditorState>,
    repaint_notifier: ui::Repaint,
    initial_editor: Option<SonomoriEditor>,
    preview_rx: rtrb::Consumer<Preview>,
    snapshot_tx: triple_buffer::Input<Snapshot>,
    engine: Engine,
    /// Groove from the seed, before click overrides.
    generated: Pattern,
    /// What the engine plays. Generated groove with overrides applied.
    pattern: Pattern,
    edits: PatternEdits,
    pattern_edit_src: String,
    rebuild_playing: bool,
    pattern_key: Option<(Option<u64>, usize, GenParams, u64, u64)>,
    excluded: Excluded,
    excluded_src: String,
    /// Bumps when `excluded` changes, so the pattern key sees it.
    excluded_serial: u64,
    locked: Locked,
    locked_src: String,
    /// Bumps when `locked` changes, so the pattern key sees it.
    locked_serial: u64,
    beats: BeatCursor,
    attempted_path: String,
    /// Bumps when the pattern is rebuilt, so the editor can wake without a
    /// byte-wise compare of the score on the audio thread.
    pattern_serial: u64,
    ui_view: UiView,
    /// Last block was animating. The edge starts and stops the frame pump.
    ui_hot: bool,
}

impl Default for Sonomori {
    fn default() -> Self {
        // The phrase table is parsed once, before the audio thread exists.
        grooves::warm();
        let params = Arc::new(SonomoriParams::default());
        let shared = Shared::new();
        let (preview_tx, preview_rx) = rtrb::RingBuffer::new(32);
        let (snapshot_tx, snapshot_rx) = triple_buffer::triple_buffer(&Snapshot::default());
        let editor = SonomoriEditor::new(params.clone(), shared.clone(), preview_tx, snapshot_rx);

        Self {
            params,
            shared,
            editor_state: ui::new_state(WINDOW_SIZE),
            repaint_notifier: ui::new_repaint(),
            initial_editor: Some(editor),
            preview_rx,
            snapshot_tx,
            engine: Engine::new(DEFAULT_SAMPLE_RATE),
            generated: Pattern::default(),
            pattern: Pattern::default(),
            edits: PatternEdits::default(),
            pattern_edit_src: String::new(),
            rebuild_playing: false,
            pattern_key: None,
            excluded: Excluded::default(),
            excluded_src: String::new(),
            excluded_serial: 0,
            locked: Locked::default(),
            locked_src: String::new(),
            locked_serial: 0,
            beats: BeatCursor::default(),
            attempted_path: String::new(),
            pattern_serial: 0,
            ui_view: UiView::default(),
            ui_hot: false,
        }
    }
}

impl Sonomori {
    fn poll_edits(&mut self) {
        let Some(guard) = self.params.pattern_edits.try_lock() else {
            return;
        };
        if *guard == self.pattern_edit_src {
            return;
        }
        self.pattern_edit_src.clone_from(&guard);
        drop(guard);
        self.edits = PatternEdits::from_persist(&self.pattern_edit_src).unwrap_or_default();
        self.rebuild_playing = true;
    }

    fn poll_excluded(&mut self) {
        let Some(guard) = self.params.excluded_slices.try_lock() else {
            return;
        };
        if *guard == self.excluded_src {
            return;
        }
        self.excluded_src.clone_from(&guard);
        drop(guard);
        self.excluded = Excluded::from_persist(&self.excluded_src);
        self.excluded_serial = self.excluded_serial.wrapping_add(1);
    }

    fn poll_locked(&mut self) {
        let Some(guard) = self.params.locked_slices.try_lock() else {
            return;
        };
        if *guard == self.locked_src {
            return;
        }
        self.locked_src.clone_from(&guard);
        drop(guard);
        self.locked = Locked::from_persist(&self.locked_src);
        self.locked_serial = self.locked_serial.wrapping_add(1);
    }

    fn maybe_load_persisted(&mut self) {
        let path = self.params.sample_path.lock().clone();
        if path.is_empty() {
            return;
        }
        let current = self.shared.sample.load_full();
        if current.as_ref().is_some_and(|sample| sample.path == path) {
            return;
        }
        if self.attempted_path == path {
            return;
        }
        self.attempted_path = path.clone();
        match sample::load(Path::new(&path)) {
            Ok(data) => self.shared.store_sample(data),
            Err(message) => self.shared.set_status(LoadStatus::Failed { message }),
        }
    }
}

impl Plugin for Sonomori {
    const NAME: &'static str = "Sonomori";
    const VENDOR: &'static str = "Sonomori";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        // Default: stereo Master mix of all 4 lanes + 4 stereo auxiliary lane outputs.
        AudioIOLayout {
            main_input_channels: None,
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: &[],
            aux_output_ports: &[
                new_nonzero_u32(2),
                new_nonzero_u32(2),
                new_nonzero_u32(2),
                new_nonzero_u32(2),
            ],
            names: PortNames {
                layout: Some("Stereo + 4 Lane Outs"),
                main_input: None,
                main_output: Some("Master"),
                aux_inputs: &[],
                aux_outputs: &["Low", "Mid", "High", "Extra"],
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
                main_output: Some("Master"),
                aux_inputs: &[],
                aux_outputs: &[],
            },
        },
        AudioIOLayout {
            main_input_channels: None,
            main_output_channels: NonZeroU32::new(1),
            aux_input_ports: &[],
            aux_output_ports: &[],
            names: PortNames {
                layout: Some("Mono"),
                main_input: None,
                main_output: Some("Master"),
                aux_inputs: &[],
                aux_outputs: &[],
            },
        },
    ];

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
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        context: &mut impl ActivateContext<Self>,
    ) -> bool {
        self.engine.set_sample_rate(buffer_config.sample_rate);
        self.shared.standalone.store(
            context.plugin_api() == PluginApi::Standalone,
            Ordering::Relaxed,
        );
        self.maybe_load_persisted();
        true
    }

    fn reset(&mut self) {
        self.engine.reset();
        self.beats = BeatCursor::default();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let guard = self.shared.sample.load();
        let sample = match &*guard {
            Some(loaded) => Some(loaded.as_ref()),
            None => None,
        };

        let mut pending_preview = None;
        while let Ok(preview) = self.preview_rx.pop() {
            pending_preview = Some(preview);
        }

        self.poll_edits();
        self.poll_excluded();
        self.poll_locked();
        let sensitivity = self.params.sensitivity.value();
        let generation = sample.map(|loaded| loaded.generation);
        let settings = cache_key(&gen_params(&self.params));
        let key = (
            generation,
            sensitivity_bucket(sensitivity),
            settings,
            self.excluded_serial,
            self.locked_serial,
        );
        if self.pattern_key != Some(key) {
            let slices = sample
                .map(|loaded| loaded.slices(sensitivity))
                .unwrap_or(&[]);
            let excluded = self.excluded.mask(slices);
            self.generated =
                pattern::generate_with_locks(slices, &settings, excluded, &self.locked);
            self.pattern_key = Some(key);
            self.rebuild_playing = true;
        }
        if self.rebuild_playing {
            self.pattern = self.generated;
            self.edits.apply(&mut self.pattern);
            self.rebuild_playing = false;
            self.pattern_serial = self.pattern_serial.wrapping_add(1);
        }

        let transport = context.transport();
        // Standalone always marks the transport as playing and ignores the tempo slider.
        let standalone = context.plugin_api() == PluginApi::Standalone;
        self.shared.standalone.store(standalone, Ordering::Relaxed);
        let audition = self.params.audition.value();
        let clock = Clock::from_transport(
            standalone,
            transport.playing,
            transport.tempo,
            self.params.tempo.value() as f64,
        );
        let playing = clock.running(audition);
        let sample_rate = self.engine.sample_rate();

        let block = self.beats.begin(
            clock,
            audition,
            transport.pos_beats,
            transport.pos_samples,
            sample_rate as f64,
        );
        if block.disarm {
            self.engine.disarm_step();
        }

        let bpm = f64::from(clock.bpm);
        let start_beats = block.start;

        let swing = self.params.swing.value();
        self.engine.set_polyphonic(self.params.polyphonic.value());
        let frames = buffer.samples();
        let channels = buffer.channels();
        let beats_per_sample = beats_from_samples(1.0, bpm, sample_rate as f64);
        let outputs = buffer.as_slice();
        let audio = sample.map(|loaded| Audio {
            sample_rate: loaded.sample_rate,
            left: &loaded.left,
            right: &loaded.right,
        });

        // A stopped block used to walk every sample, including a waveshaper
        // on silence. That alone held the process near a percent.
        let idle = !playing && pending_preview.is_none() && !self.engine.any_active();
        let peak = if idle {
            for channel in outputs.iter_mut() {
                let count = frames.min(channel.len());
                channel[..count].fill(0.0);
            }
            if !standalone {
                for aux_buf in aux.outputs.iter_mut().take(LANES) {
                    for channel in aux_buf.as_slice().iter_mut() {
                        let count = frames.min(channel.len());
                        channel[..count].fill(0.0);
                    }
                }
            }
            if frames > 0 {
                let _ = self.params.output.smoothed.next_step(frames as u32);
            }
            self.engine.decay_dc(frames as u32);
            0.0
        } else {
            let smoothing = self.params.output.smoothed.is_smoothing();
            let steady_gain = if smoothing || frames == 0 {
                0.0
            } else {
                self.params.output.smoothed.next_step(frames as u32)
            };
            let params = &self.params;
            let audible_mask = self.params.lane_mix().audible_mask();
            let mut aux_mask = 0u8;
            if !standalone {
                for (lane, aux_buf) in aux.outputs.iter_mut().enumerate().take(LANES) {
                    let slices = aux_buf.as_slice();
                    if !slices.is_empty() && slices.iter().all(|ch| ch.len() >= frames) {
                        aux_mask |= 1 << lane;
                    }
                }
            }
            let aux_outputs = &mut aux.outputs;
            self.engine.render_block_multi(
                audio,
                &self.pattern,
                playing,
                audible_mask,
                aux_mask,
                start_beats,
                beats_per_sample,
                swing as f64,
                pending_preview,
                frames,
                move |_| {
                    if smoothing {
                        params.output.smoothed.next()
                    } else {
                        steady_gain
                    }
                },
                |frame, left, right| {
                    if channels == 1 {
                        outputs[0][frame] = 0.5 * (left + right);
                    } else if channels >= 2 {
                        outputs[0][frame] = left;
                        outputs[1][frame] = right;
                        for extra in outputs.iter_mut().skip(2) {
                            extra[frame] = 0.0;
                        }
                    }
                },
                |lane, frame, left, right| {
                    if let Some(aux_buf) = aux_outputs.get_mut(lane) {
                        let slices = aux_buf.as_slice();
                        if slices.len() == 1 {
                            slices[0][frame] = 0.5 * (left + right);
                        } else if slices.len() >= 2 {
                            slices[0][frame] = left;
                            slices[1][frame] = right;
                            for extra in slices.iter_mut().skip(2) {
                                extra[frame] = 0.0;
                            }
                        }
                    }
                },
            )
        };

        let advanced = frames as f64 * beats_per_sample;
        self.beats.commit(&block, advanced);

        let held = self.shared.meter.load(Ordering::Relaxed);
        let next_meter = if peak > held {
            self.shared.meter.store(peak, Ordering::Relaxed);
            peak
        } else if held > 0.0 {
            let decayed = held * meter_fall(frames, sample_rate);
            let next = if decayed < 1.0e-7 { 0.0 } else { decayed };
            self.shared.meter.store(next, Ordering::Relaxed);
            next
        } else {
            0.0
        };

        let steps = self.pattern.steps.clamp(1, MAX_STEPS);
        let per_quarter = self.pattern.steps_per_quarter();
        if playing || self.ui_hot {
            let cursor = if playing {
                cursor_f32(step_cursor(
                    start_beats + advanced,
                    swing as f64,
                    steps,
                    per_quarter,
                ))
            } else {
                -1.0
            };
            self.shared
                .cursor
                .store(cursor.to_bits(), Ordering::Relaxed);
            self.shared.playing.store(playing, Ordering::Relaxed);
            let frames_loaded = sample.map(|loaded| loaded.len()).unwrap_or(0);
            for (slot, playhead) in self
                .shared
                .lanes
                .iter()
                .zip(self.engine.lane_playheads(frames_loaded))
            {
                slot.store(LanePlayhead::pack_option(playhead), Ordering::Relaxed);
            }
        }

        let next_view = UiView {
            host_playing: clock.host_playing,
            host_tempo: clock.host_tempo,
            audition,
            standalone,
            bpm_tenth: clock.bpm_tenth(),
            pattern: self.pattern_serial,
            params: self.params.fingerprint(),
        };
        // The playhead and the meter move from these atomics. Wake the editor
        // only when the picture's structure changes, or when that motion starts
        // or stops. A steady loop must not rebuild the widget tree.
        let hot = playing || next_meter >= METER_ACTIVE;
        if ui_wake(self.ui_view, next_view, self.ui_hot, hot) {
            if self.ui_view != next_view {
                let playhead = if playing {
                    Some(step_at(start_beats, swing as f64, steps, per_quarter))
                } else {
                    None
                };
                self.snapshot_tx.write(Snapshot {
                    // The editor paints click overrides itself, so a cleared
                    // edit shows on this frame instead of waiting for audio.
                    pattern: self.generated,
                    playhead,
                    clock,
                });
            }
            self.ui_view = next_view;
            self.ui_hot = hot;
            if ui::is_open(&self.editor_state) {
                ui::request_repaint(&self.repaint_notifier);
            }
        }

        if playing || self.engine.any_active() {
            ProcessStatus::KeepAlive
        } else {
            ProcessStatus::Normal
        }
    }
}

impl ClapPlugin for Sonomori {
    const CLAP_ID: &'static str = "com.sonomori.sonomori";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Slice an imported sound and play a generated loop");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::Instrument,
        ClapFeature::Sampler,
        ClapFeature::Stereo,
        ClapFeature::Mono,
    ];
}

impl Vst3Plugin for Sonomori {
    const VST3_CLASS_ID: [u8; 16] = *b"SonomoriLoopGen1";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[
        Vst3SubCategory::Instrument,
        Vst3SubCategory::Sampler,
        Vst3SubCategory::Drum,
    ];
}

/// What the open editor is currently showing. Compared on the audio thread
/// so a steady loop does not wake the window on every block. The playhead
/// step is not here: the editor reads it from `Shared` while it animates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UiView {
    host_playing: bool,
    host_tempo: bool,
    audition: bool,
    standalone: bool,
    bpm_tenth: i16,
    pattern: u64,
    params: u64,
}

impl Default for UiView {
    fn default() -> Self {
        Self {
            host_playing: false,
            host_tempo: false,
            audition: false,
            standalone: false,
            bpm_tenth: 0,
            pattern: 0,
            params: 0,
        }
    }
}

/// What is left of a level on the meter after `frames` of anything quieter. It falls by 35 dB per
/// second, as in the mixer of the DAW: slowly enough that the editor, which reads it 60 times per
/// second, is never more than 0.6 dB below a peak it did not see.
fn meter_fall(frames: usize, sample_rate: f32) -> f32 {
    10.0f32.powf(-35.0 / 20.0 * frames as f32 / sample_rate.max(1.0))
}

fn ui_wake(previous: UiView, next: UiView, was_hot: bool, hot: bool) -> bool {
    previous != next || was_hot != hot
}

nice_export_clap!(Sonomori);
nice_export_vst3!(Sonomori);

#[cfg(test)]
mod ui_wake_tests {
    use super::*;

    fn view() -> UiView {
        UiView {
            host_playing: false,
            host_tempo: false,
            audition: false,
            standalone: true,
            bpm_tenth: 1200,
            pattern: 1,
            params: 42,
        }
    }

    #[test]
    fn the_meter_falls_as_fast_with_any_block_size() {
        let after_a_second = |frames: usize| {
            (0..48_000 / frames).fold(1.0, |level, _| level * meter_fall(frames, 48_000.0))
        };
        for frames in [32, 480, 4_800] {
            let db = 20.0 * after_a_second(frames).log10();
            assert!((db + 35.0).abs() < 0.05, "{frames}: {db}");
        }
    }

    #[test]
    fn a_steady_loop_does_not_wake() {
        let mut playing = view();
        playing.audition = true;
        assert!(!ui_wake(playing, playing, true, true));
        assert!(!ui_wake(view(), view(), false, false));
    }

    #[test]
    fn playback_and_the_meter_edge_wake_once() {
        let previous = view();
        let mut next = previous;
        next.audition = true;
        assert!(ui_wake(previous, next, false, true));
        assert!(ui_wake(previous, previous, false, true));
        assert!(ui_wake(next, next, true, false));
    }

    #[test]
    fn host_param_automation_wakes_the_editor() {
        let previous = view();
        let mut next = previous;
        next.params = previous.params.wrapping_add(1);
        assert!(ui_wake(previous, next, false, false));
        assert!(ui_wake(previous, next, true, true));
    }

    #[test]
    fn audio_io_layouts_expose_master_and_four_named_lane_outputs() {
        let default = Sonomori::AUDIO_IO_LAYOUTS[0];
        assert_eq!(default.main_output_channels, NonZeroU32::new(2));
        assert_eq!(default.aux_output_ports.len(), LANES);
        assert!(default.aux_output_ports.iter().all(|ch| ch.get() == 2));
        assert_eq!(default.names.main_output, Some("Master"));
        assert_eq!(default.names.aux_outputs, &["Low", "Mid", "High", "Extra"]);
    }
}
