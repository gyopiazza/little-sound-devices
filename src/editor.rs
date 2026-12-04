use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};

use nice_plug::context::gui::GuiContext;
use nice_plug::prelude::*;

use crate::document::{self, PatternDocument};
use crate::edits::{self, PatternEdits};
use crate::features::SliceInfo;
use crate::grooves;
use crate::params::{ParamValues, SonomoriParams, set_float, set_int};
use crate::profile::{self, Watch};
use crate::sample::{IMPORT_EXTENSIONS, MAX_SECONDS, SampleData, formats_phrase};
use crate::score::{Lane, Pattern};
use crate::session::{LoadStatus, Shared, Snapshot};
use crate::ui::{Breadth, Color, MUTED, Painter, Point, Rect, Sense, Surface, TRACK};

pub(crate) fn lane_color(lane: Lane) -> Color {
    match lane {
        Lane::Low => Color::rgb(232, 168, 74),
        Lane::Mid => Color::rgb(224, 92, 78),
        Lane::High => Color::rgb(96, 170, 236),
        Lane::Extra => Color::rgb(164, 124, 214),
    }
}

fn lane_name(lane: Lane) -> &'static str {
    match lane {
        Lane::Low => "Low",
        Lane::Mid => "Mid",
        Lane::High => "High",
        Lane::Extra => "Extra",
    }
}

/// Loaded waveform. The empty state is shorter. This is the height that has
/// to share the window with the knob cards.
pub(crate) const WAVE_HEIGHT: f32 = 112.0;
const WAVE_EMPTY_HEIGHT: f32 = 96.0;
pub(crate) const LANE_HEIGHT: f32 = 22.0;

/// Space between slice cards, in the fill canvas's virtual width. X is scaled
/// to the laid-out width, so this lands at about three points.
const SLICE_GAP: f32 = 4.0;
/// Card inset from the top and bottom of the well, in points. Y is not scaled.
const SLICE_PAD_Y: f32 = 6.0;
/// Corner radius of a slice card, in points. The quad radius is not scaled.
/// The canvas uses this to tell a slice card from the well behind it.
pub(crate) const SLICE_RADIUS: f32 = 8.0;
/// Distance between waveform strokes, in the virtual width. A 1px stroke at
/// this pitch stays a stroke. The 512 peak columns would otherwise merge.
const WAVE_PITCH: f32 = 4.0;
/// Half-height of the loudest stroke, as a fraction of the card height.
const WAVE_REACH: f32 = 0.36;

const WAVE_WELL: Color = Color::rgb(22, 24, 28);
const WAVE_CARD: Color = Color::rgb(42, 41, 46);
const WAVE_INK: Color = Color::rgb(186, 188, 194);
const WAVE_INK_ON: Color = Color::rgb(255, 255, 255);

struct LoadFinished {
    id: u64,
    result: Result<SampleData, String>,
}

enum PatternMsg {
    Idle,
    Saved(Result<(), String>),
    Loaded(Result<PatternDocument, String>),
}

pub struct SonomoriEditor {
    gui: Option<GuiContext>,
    params: Arc<SonomoriParams>,
    shared: Shared,
    preview_tx: rtrb::Producer<u32>,
    snapshot: triple_buffer::Output<Snapshot>,
    path_input: String,
    undo: Option<GrooveUndo>,
    /// Groove the macros were last centered for. A later change, including a
    /// drag of the Groove knob, puts density, syncopation, and symmetry back
    /// at zero.
    held_groove: i32,
    undo_edits: Option<PatternEdits>,
    edits: PatternEdits,
    edits_src: String,
    load_tx: Sender<LoadFinished>,
    load_rx: Receiver<LoadFinished>,
    next_load_id: u64,
    active_load_id: u64,
    import_tx: Sender<Option<PathBuf>>,
    import_rx: Receiver<Option<PathBuf>>,
    import_open: bool,
    pattern_tx: Sender<PatternMsg>,
    pattern_rx: Receiver<PatternMsg>,
    pattern_open: bool,
    pending_load: Option<PatternDocument>,
    pattern_note: String,
    profile_checked: bool,
    profile: Watch,
}

impl SonomoriEditor {
    pub(crate) fn new(
        params: Arc<SonomoriParams>,
        shared: Shared,
        preview_tx: rtrb::Producer<u32>,
        snapshot: triple_buffer::Output<Snapshot>,
    ) -> Self {
        let (load_tx, load_rx) = mpsc::channel();
        let (import_tx, import_rx) = mpsc::channel();
        let (pattern_tx, pattern_rx) = mpsc::channel();
        let path_input = params.sample_path.lock().clone();
        let held_groove = params.groove.value();
        Self {
            gui: None,
            params,
            shared,
            preview_tx,
            snapshot,
            path_input,
            undo: None,
            held_groove,
            undo_edits: None,
            edits: PatternEdits::default(),
            edits_src: String::new(),
            load_tx,
            load_rx,
            next_load_id: 1,
            active_load_id: 0,
            import_tx,
            import_rx,
            import_open: false,
            pattern_tx,
            pattern_rx,
            pattern_open: false,
            pending_load: None,
            pattern_note: String::new(),
            profile_checked: false,
            profile: Watch::idle(),
        }
    }

    pub(crate) fn attach_gui(&mut self, gui: GuiContext) {
        self.gui = Some(gui);
    }

    pub(crate) fn detach_gui(&mut self) {
        self.gui = None;
    }

    pub(crate) fn gui(&self) -> Option<GuiContext> {
        self.gui.clone()
    }

    /// Backends that write a parameter after dropping the editor lock read it here.
    #[allow(dead_code)]
    pub(crate) fn params(&self) -> &Arc<SonomoriParams> {
        &self.params
    }

    fn poll_loads(&mut self) {
        while let Ok(finished) = self.load_rx.try_recv() {
            if finished.id != self.active_load_id {
                let _ = self.profile.finish(finished.id, false);
                continue;
            }
            match finished.result {
                Ok(data) => {
                    *self.params.sample_path.lock() = data.path.clone();
                    self.path_input = data.path.clone();
                    self.shared.store_sample(data);
                    if self.profile.finish(finished.id, true) {
                        self.shared.audition.store(true, Ordering::Relaxed);
                    }
                }
                Err(message) => {
                    self.shared.set_status(LoadStatus::Failed { message });
                    let _ = self.profile.finish(finished.id, false);
                }
            }
        }
    }

    fn boot_profile(&mut self) {
        if self.profile_checked {
            return;
        }
        self.profile_checked = true;
        let Some(boot) = profile::boot() else {
            return;
        };
        self.begin_load(boot.path.clone());
        self.profile.arm(self.active_load_id, boot);
    }

    fn begin_load(&mut self, path: PathBuf) {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "audio".to_string());
        self.shared.set_status(LoadStatus::Loading { name });
        let id = self.next_load_id;
        self.next_load_id = self.next_load_id.wrapping_add(1);
        self.active_load_id = id;
        let tx = self.load_tx.clone();
        std::thread::spawn(move || {
            let result = crate::sample::load(&path);
            let _ = tx.send(LoadFinished { id, result });
        });
    }

    fn poll_import(&mut self) {
        while let Ok(path) = self.import_rx.try_recv() {
            self.import_open = false;
            if let Some(path) = path {
                self.begin_load(path);
            }
        }
    }

    fn poll_pattern(&mut self) {
        while let Ok(message) = self.pattern_rx.try_recv() {
            self.pattern_open = false;
            match message {
                PatternMsg::Idle => {}
                PatternMsg::Saved(Ok(())) => {
                    self.pattern_note = "Saved the pattern.".to_string();
                }
                PatternMsg::Saved(Err(message)) | PatternMsg::Loaded(Err(message)) => {
                    self.pattern_note = message;
                }
                PatternMsg::Loaded(Ok(file)) => {
                    self.pattern_note = format!("Loaded {}.", file.pattern.beat.label());
                    self.pending_load = Some(file);
                }
            }
        }
    }

    fn sync_edits(&mut self) {
        let Some(guard) = self.params.pattern_edits.try_lock() else {
            return;
        };
        if *guard == self.edits_src {
            return;
        }
        let src = guard.clone();
        drop(guard);
        self.edits = PatternEdits::from_persist(&src).unwrap_or_default();
        self.edits_src = src;
    }

    fn store_edits(&mut self) {
        let text = self.edits.to_persist();
        *self.params.pattern_edits.lock() = text.clone();
        self.edits_src = text;
    }

    fn shown_pattern(&mut self) -> Pattern {
        let mut shown = self.snapshot.read().pattern;
        self.edits.apply(&mut shown);
        shown
    }

    pub(crate) fn prepare(&mut self) {
        self.boot_profile();
        self.poll_loads();
        self.poll_import();
        self.sync_edits();
        self.poll_pattern();
    }

    pub(crate) fn path_input(&self) -> &str {
        &self.path_input
    }

    pub(crate) fn shared(&self) -> Shared {
        self.shared.clone()
    }

    /// Inputs of the waveform, transport, and knobs. The playhead is not one
    /// of them: it moves every step and is drawn on its own.
    pub(crate) fn chrome_key(&mut self) -> u64 {
        let mut hash = self.params.fingerprint();
        hash = mix(hash, self.shared.standalone.load(Ordering::Relaxed) as u64);
        hash = mix(hash, self.shared.audition.load(Ordering::Relaxed) as u64);
        hash = mix(hash, self.import_open as u64);
        hash = mix(hash, self.pattern_open as u64);
        hash = mix(hash, self.undo.is_some() as u64);
        hash = mix_str(hash, &self.pattern_note);
        hash = mix_str(hash, &self.path_input);
        let loaded = self.shared.sample.load();
        hash = mix(
            hash,
            loaded
                .as_ref()
                .map(|data| Arc::as_ptr(data) as u64)
                .unwrap_or(0),
        );
        let snapshot = self.snapshot.read();
        hash = mix(hash, snapshot.pattern.steps as u64);
        hash = mix(hash, snapshot.pattern.beat.index() as u64);
        for lane in snapshot.pattern.lanes {
            hash = mix(hash, lane.start as u64);
            hash = mix(hash, lane.end as u64);
        }
        hash = mix(hash, snapshot.clock.host_playing as u64);
        hash = mix(hash, snapshot.clock.bpm_tenth() as u64);
        let status = self.shared.status.lock();
        mix_status(hash, &status)
    }

    pub(crate) fn wants_pump(&self) -> bool {
        self.import_open
            || self.pattern_open
            || self.pending_load.is_some()
            || matches!(*self.shared.status.lock(), LoadStatus::Loading { .. })
    }

    /// Whole-screen paint. A backend can paint the pieces below instead, so a
    /// playhead step can skip the waveform.
    #[allow(dead_code)]
    pub(crate) fn show(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        self.prepare();
        self.paint_top(ui, setter);
        self.paint_grid(ui);
        self.paint_controls(ui, setter);
        self.paint_readout(ui);
        if self.wants_pump() {
            ui.request_repaint();
        }
    }

    pub(crate) fn paint_top(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        if let Some(file) = self.pending_load.take() {
            if let Some(values) = file.params {
                values.apply(&self.params, setter);
            } else {
                set_int(setter, &self.params.beat, file.pattern.beat.index());
                let per_bar = file.pattern.beat.steps_per_bar().max(1);
                set_int(
                    setter,
                    &self.params.bars,
                    (file.pattern.steps / per_bar) as i32,
                );
            }
            self.edits.lock_pattern(&file.pattern);
            self.store_edits();
            self.undo = None;
            self.undo_edits = None;
            self.held_groove = self.params.groove.value();
        } else {
            self.settle_groove(setter);
        }

        let sample = self.shared.sample.load_full();
        let snapshot = *self.snapshot.read();
        let mut queued_load = None;
        let mut request_import = false;
        let mut save_json = None;
        let mut request_pattern_load = false;
        let dialog = self.import_open || self.pattern_open;
        let slices = sample
            .as_ref()
            .map(|loaded| loaded.slices(self.params.sensitivity.value()))
            .unwrap_or(&[]);

        ui.heading(crate::Sonomori::NAME);
        ui.label("Import a sound, chop it on transients, and play a generated loop.");

        ui.row(|ui| {
            if ui.button("Import", !dialog) {
                request_import = true;
            }
            if ui.button("Library", true) {
                self.undo_edits = Some(self.edits.clone());
                self.edits.clear();
                self.store_edits();
                library_groove(setter, &self.params, &mut self.undo, &mut self.held_groove);
            }
            if ui.button("Randomize", true) {
                self.undo_edits = Some(self.edits.clone());
                self.edits.clear();
                self.store_edits();
                library_groove(setter, &self.params, &mut self.undo, &mut self.held_groove);
            }
            if ui.button("Undo", self.undo.is_some())
                && let Some(saved) = self.undo.take()
            {
                if let Some(edits) = self.undo_edits.take() {
                    self.edits = edits;
                    self.store_edits();
                }
                set_int(setter, &self.params.seed, saved.seed);
                set_int(setter, &self.params.groove, saved.groove);
                set_float(setter, &self.params.density, saved.density);
                set_float(setter, &self.params.syncopation, saved.syncopation);
                set_float(setter, &self.params.symmetry, saved.symmetry);
                self.held_groove = saved.groove;
            }
            if ui.button("Save", !dialog) {
                match document::to_json(&self.shown_pattern(), &ParamValues::capture(&self.params))
                {
                    Ok(json) => save_json = Some(json),
                    Err(error) => self.pattern_note = error.message().to_string(),
                }
            }
            if ui.button("Load", !dialog) {
                request_pattern_load = true;
            }
            let groove = self.params.groove.value();
            let readout = if groove <= 0 {
                format!("Seed {}", self.params.seed.value())
            } else {
                format!("Groove {groove}")
            };
            ui.label(&readout);
            if !self.pattern_note.is_empty() {
                ui.label(&self.pattern_note);
            }
        });

        ui.row(|ui| {
            let standalone = self.shared.standalone.load(Ordering::Relaxed);
            let audition = self.shared.audition.load(Ordering::Relaxed);
            let label = if audition {
                "Stop"
            } else if standalone {
                "Play"
            } else {
                "Audition"
            };
            if ui.button(label, true) {
                self.shared.audition.store(!audition, Ordering::Relaxed);
            }
            if snapshot.clock.host_playing {
                ui.label(&format!("Host is playing at {:.1} BPM", snapshot.clock.bpm));
            } else if audition {
                ui.label(&format!(
                    "{} at {:.1} BPM",
                    if standalone { "Playing" } else { "Audition" },
                    snapshot.clock.bpm
                ));
            } else if standalone {
                ui.label("Press Play to start the loop.");
            } else {
                ui.label("Press play in the DAW, or Audition while it is stopped.");
            }
        });

        ui.row(|ui| {
            ui.text_field(&mut self.path_input, "or paste a file path", 360.0);
            if ui.button("Load path", true) {
                let path = PathBuf::from(self.path_input.trim());
                if !path.as_os_str().is_empty() {
                    queued_load = Some(path);
                }
            }
        });

        ui.label(&status_line(&self.shared, sample.as_deref(), slices.len()));

        if let Some(loaded) = sample.as_ref() {
            paint_waveform(ui, loaded, slices, &snapshot, &mut self.preview_tx);
        } else {
            ui.canvas(
                Breadth::Fill,
                WAVE_EMPTY_HEIGHT,
                Sense::Hover,
                |rect, painter, _| {
                    painter.fill(rect, 4.0, WAVE_WELL);
                    painter.text_centered(rect.center(), "No sound loaded", 14.0, MUTED);
                },
            );
        }

        ui.label(&format!("Pattern · {}", snapshot.pattern.beat.label()));

        if let Some(path) = queued_load {
            self.begin_load(path);
        }
        if request_import {
            self.import_open = true;
            ui.request_repaint();
            open_import_dialog(self.import_tx.clone());
            // Outside macOS the panel runs before this returns. On macOS it is
            // queued, and a later frame reads the chosen path.
            self.poll_import();
        }
        if let Some(json) = save_json {
            self.pattern_open = true;
            ui.request_repaint();
            open_save_dialog(self.pattern_tx.clone(), json);
            self.poll_pattern();
        }
        if request_pattern_load {
            self.pattern_open = true;
            ui.request_repaint();
            open_load_dialog(self.pattern_tx.clone());
            self.poll_pattern();
        }
    }

    pub(crate) fn paint_grid(&mut self, ui: &mut impl Surface) {
        let mut shown = self.shown_pattern();
        let playhead = self.snapshot.read().playhead;
        let mut edits = self.edits.clone();
        let mut changed = false;
        for lane in Lane::ALL {
            let lane_index = lane.index();
            ui.row(|ui| {
                let color = lane_color(lane);
                ui.canvas(
                    Breadth::Fixed(10.0),
                    10.0,
                    Sense::Hover,
                    |swatch, painter, _| {
                        painter.fill(swatch, 2.0, color);
                    },
                );
                ui.label(lane_name(lane));
            });
            ui.animate_lane(shown.steps as u16);
            ui.canvas(
                Breadth::Fill,
                LANE_HEIGHT,
                Sense::Click,
                |rect, painter, click| {
                    if let Some(pointer) = click
                        && shown.steps > 0
                    {
                        let step = step_index(pointer.x, rect, shown.steps);
                        let next = edits::next_velocity(shown.lanes[lane_index].velocity[step]);
                        edits.set(lane_index, step, next);
                        shown.lanes[lane_index].velocity[step] = next;
                        changed = true;
                    }
                    paint_lane(painter, rect, &shown, lane, playhead);
                },
            );
        }
        if changed {
            self.edits = edits;
            self.store_edits();
        }
    }

    /// Two cards. The first shapes the groove. The second shapes the sound,
    /// the clock, and the level.
    pub(crate) fn paint_controls(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        self.settle_groove(setter);
        let params = &self.params;
        ui.group(|ui| {
            ui.param_knob("Groove", &params.groove, setter);
            ui.param_knob("Density", &params.density, setter);
            ui.param_knob("Syncopation", &params.syncopation, setter);
            ui.param_knob("Symmetry", &params.symmetry, setter);
            ui.param_knob("Pattern variation", &params.pattern_var, setter);
            ui.param_knob("Swing", &params.swing, setter);
            ui.param_knob("Bars", &params.bars, setter);
            ui.param_knob("Beat", &params.beat, setter);
        });
        ui.group(|ui| {
            ui.param_knob("Sound variation", &params.sound_var, setter);
            ui.param_knob("Decay", &params.decay, setter);
            ui.param_knob("Pitch", &params.pitch, setter);
            ui.param_knob("Tone", &params.tone, setter);
            ui.param_knob("Slice sensitivity", &params.sensitivity, setter);
            let tempo_label = if self.shared.standalone.load(Ordering::Relaxed) {
                "Tempo"
            } else {
                "Audition tempo"
            };
            ui.param_knob(tempo_label, &params.tempo, setter);
            ui.param_knob("Output", &params.output, setter);
        });
    }

    pub(crate) fn paint_readout(&mut self, ui: &mut impl Surface) {
        let meter = self.shared.meter.load(Ordering::Relaxed);
        let db = if meter > 1.0e-8 {
            20.0 * meter.log10()
        } else {
            -80.0
        };
        let normalized = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        ui.progress(normalized, &format!("{db:.1} dB"));
        ui.hint(
            "Click a step to cycle its velocity. Library and Randomize pick another stored groove and keep the slices. The Groove knob chooses one, or Free.",
            12.0,
        );
    }
}

/// Open the file panel outside the editor's display-link callback.
///
/// macOS aborts if `NSSavePanel.runModal` is called from the display-link
/// callback that paints this window.
fn open_import_dialog(tx: Sender<Option<PathBuf>>) {
    off_display_link(move || {
        let path = rfd::FileDialog::new()
            .set_title("Import a sound")
            .add_filter("Audio", IMPORT_EXTENSIONS)
            .pick_file();
        let _ = tx.send(path);
    });
}

fn open_save_dialog(tx: Sender<PatternMsg>, json: String) {
    off_display_link(move || {
        let path = rfd::FileDialog::new()
            .set_title("Save pattern")
            .add_filter("Pattern", &["json"])
            .set_file_name("pattern.json")
            .save_file();
        let message = match path {
            None => PatternMsg::Idle,
            Some(path) => {
                let path = if path.extension().is_some() {
                    path
                } else {
                    path.with_extension("json")
                };
                PatternMsg::Saved(
                    std::fs::write(&path, json)
                        .map_err(|_| format!("Could not write {}.", path.display())),
                )
            }
        };
        let _ = tx.send(message);
    });
}

fn open_load_dialog(tx: Sender<PatternMsg>) {
    off_display_link(move || {
        let path = rfd::FileDialog::new()
            .set_title("Load pattern")
            .add_filter("Pattern", &["json"])
            .pick_file();
        let message = match path {
            None => PatternMsg::Idle,
            Some(path) => {
                let message = match std::fs::read_to_string(&path) {
                    Ok(text) => match document::from_json(&text) {
                        Ok(file) => PatternMsg::Loaded(Ok(file)),
                        Err(error) => PatternMsg::Loaded(Err(error.message().to_string())),
                    },
                    Err(_) => {
                        PatternMsg::Loaded(Err(format!("Could not read {}.", path.display())))
                    }
                };
                message
            }
        };
        let _ = tx.send(message);
    });
}

/// macOS aborts if a file panel runs inside the display-link callback that paints this window.
fn off_display_link(task: impl FnOnce() + Send + 'static) {
    #[cfg(target_os = "macos")]
    dispatch2::DispatchQueue::main().exec_async(task);
    #[cfg(not(target_os = "macos"))]
    task();
}

fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}

fn mix_str(mut hash: u64, text: &str) -> u64 {
    for byte in text.bytes() {
        hash = mix(hash, byte as u64);
    }
    hash
}

fn mix_status(hash: u64, status: &LoadStatus) -> u64 {
    match status {
        LoadStatus::Idle => mix(hash, 1),
        LoadStatus::Loading { name } => mix_str(mix(hash, 2), name),
        LoadStatus::Failed { message } => mix_str(mix(hash, 3), message),
    }
}

struct GrooveUndo {
    seed: i32,
    groove: i32,
    density: f32,
    syncopation: f32,
    symmetry: f32,
}

fn remember(params: &SonomoriParams, undo: &mut Option<GrooveUndo>) {
    *undo = Some(GrooveUndo {
        seed: params.seed.value(),
        groove: params.groove.value(),
        density: params.density.value(),
        syncopation: params.syncopation.value(),
        symmetry: params.symmetry.value(),
    });
}

fn macros_centered(params: &SonomoriParams) -> bool {
    params.density.value() == 0.0
        && params.syncopation.value() == 0.0
        && params.symmetry.value() == 0.0
}

fn center_macros(setter: &ParamSetter<'_>, params: &SonomoriParams) {
    set_float(setter, &params.density, 0.0);
    set_float(setter, &params.syncopation, 0.0);
    set_float(setter, &params.symmetry, 0.0);
}

impl SonomoriEditor {
    /// A groove change from the knob or the host puts the three macros back
    /// at zero. Library and Undo update `held_groove` themselves, so a change
    /// they just made does not get stashed twice.
    fn settle_groove(&mut self, setter: &ParamSetter<'_>) {
        let groove = self.params.groove.value();
        if groove == self.held_groove {
            return;
        }
        if !macros_centered(&self.params) {
            remember(&self.params, &mut self.undo);
            if let Some(saved) = self.undo.as_mut() {
                saved.groove = self.held_groove;
            }
            center_macros(setter, &self.params);
        }
        self.held_groove = groove;
    }
}

fn library_groove(
    setter: &ParamSetter<'_>,
    params: &SonomoriParams,
    undo: &mut Option<GrooveUndo>,
    held: &mut i32,
) {
    remember(params, undo);
    let count = grooves::COUNT as i32;
    let current = params.groove.value();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(1);
    let mut next = (nanos % count as u128) as i32 + 1;
    if next == current {
        next = if current >= count { 1 } else { current + 1 };
    }
    set_int(setter, &params.groove, next);
    center_macros(setter, params);
    *held = next;
}

fn status_line(shared: &Shared, sample: Option<&SampleData>, slice_count: usize) -> String {
    let status = shared.status.lock();
    match &*status {
        LoadStatus::Loading { name } => format!("Loading {name}..."),
        LoadStatus::Failed { message } => message.clone(),
        LoadStatus::Idle => match sample {
            Some(loaded) => {
                let trimmed = if loaded.trimmed {
                    format!("  ·  using the first {MAX_SECONDS:.0} seconds")
                } else {
                    String::new()
                };
                format!(
                    "{}  ·  {} slices  ·  {:.1}s{trimmed}",
                    loaded.name, slice_count, loaded.seconds
                )
            }
            None => format!(
                "Import a {} file. Longer files use the first {MAX_SECONDS:.0} seconds.",
                formats_phrase()
            ),
        },
    }
}

fn paint_waveform(
    ui: &mut impl Surface,
    sample: &SampleData,
    slices: &[SliceInfo],
    snapshot: &Snapshot,
    preview_tx: &mut rtrb::Producer<u32>,
) {
    ui.animate_wave(sample.len() as u32);
    ui.canvas(
        Breadth::Fill,
        WAVE_HEIGHT,
        Sense::Click,
        |rect, painter, click| {
            painter.fill(rect, 4.0, WAVE_WELL);
            if sample.len() > 0 && rect.width() >= 2.0 {
                paint_waveform_contents(painter, rect, sample, slices, snapshot, click, preview_tx);
            }
        },
    );
}

struct WaveCard {
    rect: Rect,
    lane: Option<Lane>,
}

/// One rounded card per slice. The gap is shared by neighbors, and the first
/// and last cards also inset from the well so the outer margin matches.
fn wave_cards(bounds: Rect, slices: &[SliceInfo], pattern: &Pattern, frames: f32) -> Vec<WaveCard> {
    let count = slices.len();
    let mut cards = Vec::with_capacity(count);
    if frames <= 0.0 || count == 0 {
        return cards;
    }
    let top = bounds.top() + SLICE_PAD_Y;
    let height = (bounds.height() - SLICE_PAD_Y * 2.0).max(1.0);
    for (index, slice) in slices.iter().enumerate() {
        let left = bounds.left() + bounds.width() * slice.start as f32 / frames;
        let right = bounds.left() + bounds.width() * slice.end as f32 / frames;
        let inset_l = if index == 0 {
            SLICE_GAP
        } else {
            SLICE_GAP * 0.5
        };
        let inset_r = if index + 1 == count {
            SLICE_GAP
        } else {
            SLICE_GAP * 0.5
        };
        let span = right - left;
        let (x0, x1) = if right - inset_r - (left + inset_l) >= 1.0 {
            (left + inset_l, right - inset_r)
        } else if span >= 1.0 {
            (left, right)
        } else {
            continue;
        };
        cards.push(WaveCard {
            rect: Rect::from_min_size(Point { x: x0, y: top }, x1 - x0, height),
            lane: lane_on_slice(slice, pattern),
        });
    }
    cards
}

fn lane_on_slice(slice: &SliceInfo, pattern: &Pattern) -> Option<Lane> {
    Lane::ALL.into_iter().find(|lane| {
        let played = pattern.lanes[lane.index()];
        played.end > played.start && played.start < slice.end && slice.start < played.end
    })
}

fn paint_waveform_contents(
    painter: &mut impl Painter,
    rect: Rect,
    sample: &SampleData,
    slices: &[SliceInfo],
    snapshot: &Snapshot,
    click: Option<Point>,
    preview_tx: &mut rtrb::Producer<u32>,
) {
    let frames = sample.len() as f32;
    let cards = wave_cards(rect, slices, &snapshot.pattern, frames);
    for card in &cards {
        let color = card.lane.map(lane_color).unwrap_or(WAVE_CARD);
        painter.fill(card.rect, SLICE_RADIUS, color);
    }
    paint_wave_strokes(painter, rect, sample, &cards);

    if let Some(pointer) = click {
        let position = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 0.999);
        let frame = (position * frames) as usize;
        if let Some(index) = slices
            .iter()
            .position(|slice| frame >= slice.start && frame < slice.end)
        {
            let _ = preview_tx.push(index as u32);
        }
    }
}

fn paint_wave_strokes(
    painter: &mut impl Painter,
    rect: Rect,
    sample: &SampleData,
    cards: &[WaveCard],
) {
    let card_h = (rect.height() - SLICE_PAD_Y * 2.0).max(1.0);
    let scale = card_h * WAVE_REACH / sample.display_peak.max(0.001);
    let mid_y = rect.center().y;
    let columns = sample.peaks.len().max(1);
    let end = rect.left() + rect.width();
    let mut covered = vec![false; cards.len()];
    let mut x = rect.left() + WAVE_PITCH * 0.5;
    while x < end {
        if cards.is_empty() {
            if x >= rect.left() + SLICE_GAP && x <= end - SLICE_GAP {
                emit_stroke(painter, rect, sample, x, scale, mid_y, columns, false);
            }
        } else if let Some(index) = card_at(cards, x) {
            covered[index] = true;
            emit_stroke(
                painter,
                rect,
                sample,
                x,
                scale,
                mid_y,
                columns,
                cards[index].lane.is_some(),
            );
        }
        x += WAVE_PITCH;
    }
    // A short slice can sit between two grid lines. One stroke keeps it visible.
    for (index, card) in cards.iter().enumerate() {
        if covered[index] {
            continue;
        }
        let left = card.rect.left() + 1.0;
        let right = card.rect.left() + card.rect.width() - 1.0;
        if right - left < 0.5 {
            continue;
        }
        emit_stroke(
            painter,
            rect,
            sample,
            (left + right) * 0.5,
            scale,
            mid_y,
            columns,
            card.lane.is_some(),
        );
    }
}

fn card_at(cards: &[WaveCard], x: f32) -> Option<usize> {
    cards.iter().position(|card| {
        let left = card.rect.left();
        let right = left + card.rect.width();
        x >= left + 1.0 && x <= right - 1.0
    })
}

fn emit_stroke(
    painter: &mut impl Painter,
    rect: Rect,
    sample: &SampleData,
    x: f32,
    scale: f32,
    mid_y: f32,
    columns: usize,
    on: bool,
) {
    let t = ((x - rect.left()) / rect.width()).clamp(0.0, 0.999);
    let index = ((t * columns as f32) as usize).min(columns - 1);
    let peak = sample.peaks[index];
    let amp = peak.max.abs().max(peak.min.abs());
    let half = (amp * scale).max(1.5);
    painter.line(
        Point { x, y: mid_y - half },
        Point { x, y: mid_y + half },
        1.0,
        if on { WAVE_INK_ON } else { WAVE_INK },
    );
}

fn step_index(x: f32, rect: Rect, steps: usize) -> usize {
    let steps = steps.max(1);
    let width = rect.width().max(1.0);
    let t = ((x - rect.left()) / width).clamp(0.0, 0.999_999);
    ((t * steps as f32) as usize).min(steps - 1)
}

fn paint_lane(
    painter: &mut impl Painter,
    rect: Rect,
    pattern: &Pattern,
    lane: Lane,
    playhead: Option<usize>,
) {
    let steps = pattern.steps.max(1);
    let cell = rect.width() / steps as f32;
    for step in 0..pattern.steps {
        let x = rect.left() + cell * step as f32;
        let cell_rect = Rect::from_min_size(
            Point {
                x: x + 1.0,
                y: rect.top(),
            },
            (cell - 2.0).max(1.0),
            rect.height(),
        );
        let velocity = pattern.lanes[lane.index()].velocity[step];
        let color = if velocity > 0.0 {
            lane_color(lane).fade(0.35 + 0.65 * velocity)
        } else if pattern.beat.place(step).downbeat {
            Color::rgb(52, 54, 62)
        } else {
            TRACK
        };
        painter.fill(cell_rect, 2.0, color);
        if playhead == Some(step) {
            painter.highlight(cell_rect.shrink(1.0), 1.0, Color::rgba(255, 255, 255, 70));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nice_plug::params::InternalParamMut;

    use crate::params::SonomoriParams;
    use crate::session::{Shared, Snapshot};

    use super::SonomoriEditor;

    #[test]
    fn chrome_key_ignores_the_playhead() {
        let params = Arc::new(SonomoriParams::default());
        let (mut input, output) = triple_buffer::triple_buffer(&Snapshot::default());
        let (preview_tx, _rx) = rtrb::RingBuffer::new(4);
        let mut editor = SonomoriEditor::new(params, Shared::new(), preview_tx, output);
        let first = editor.chrome_key();

        let mut moved = Snapshot::default();
        moved.playhead = Some(7);
        input.write(moved);
        assert_eq!(editor.chrome_key(), first);

        let mut retimed = Snapshot::default();
        retimed.clock.bpm = 99.0;
        input.write(retimed);
        assert_ne!(editor.chrome_key(), first);
    }

    #[test]
    fn chrome_key_tracks_a_slider() {
        let params = Arc::new(SonomoriParams::default());
        let (_input, output) = triple_buffer::triple_buffer(&Snapshot::default());
        let (preview_tx, _rx) = rtrb::RingBuffer::new(4);
        let mut editor = SonomoriEditor::new(params, Shared::new(), preview_tx, output);
        let first = editor.chrome_key();
        unsafe {
            editor
                .params
                .tempo
                ._internal_set_plain_value(editor.params.tempo.value() + 10.0);
        }
        assert_ne!(editor.chrome_key(), first);
    }

    #[test]
    fn a_click_lands_in_the_step_under_the_pointer() {
        let rect = crate::ui::Rect::from_min_size(crate::ui::Point { x: 0.0, y: 0.0 }, 160.0, 22.0);
        assert_eq!(super::step_index(0.0, rect, 16), 0);
        assert_eq!(super::step_index(10.0, rect, 16), 1);
        assert_eq!(super::step_index(159.0, rect, 16), 15);
        assert_eq!(super::step_index(-4.0, rect, 16), 0);
    }

    #[test]
    fn slice_cards_are_rounded_separated_and_colored_by_lane() {
        let rect =
            crate::ui::Rect::from_min_size(crate::ui::Point { x: 0.0, y: 0.0 }, 200.0, 112.0);
        let slices = vec![slice_at(0, 100), slice_at(100, 200)];
        let mut snapshot = Snapshot::default();
        snapshot.pattern.lanes[crate::score::LANE_HIGH].start = 100;
        snapshot.pattern.lanes[crate::score::LANE_HIGH].end = 200;
        let sample = sample_with(
            200,
            vec![
                crate::sample::WaveformPeak {
                    min: -1.0,
                    max: 1.0
                };
                8
            ],
        );
        let (mut tx, _rx) = rtrb::RingBuffer::new(2);
        let mut ink = Ink::default();
        super::paint_waveform_contents(&mut ink, rect, &sample, &slices, &snapshot, None, &mut tx);

        assert_eq!(ink.fills.len(), 2);
        let (first, second) = (&ink.fills[0], &ink.fills[1]);
        assert_eq!(first.1, super::SLICE_RADIUS);
        assert_eq!(second.1, super::SLICE_RADIUS);
        assert_eq!(first.2, super::WAVE_CARD);
        assert_eq!(second.2, super::lane_color(crate::score::Lane::High));
        let gap = second.0.left() - (first.0.left() + first.0.width());
        assert!(
            (gap - super::SLICE_GAP).abs() < 0.01,
            "gap between cards was {gap}"
        );
        assert!((first.0.top() - super::SLICE_PAD_Y).abs() < 0.01);

        let card_h = 112.0 - super::SLICE_PAD_Y * 2.0;
        let reach = card_h * super::WAVE_REACH;
        assert!(!ink.lines.is_empty());
        for (from, to, width, color) in &ink.lines {
            assert_eq!(*width, 1.0);
            assert!((from.x - to.x).abs() < 0.01);
            let height = (to.y - from.y).abs();
            assert!(
                (height - reach * 2.0).abs() < 0.01,
                "stroke height {height}"
            );
            let in_gap = from.x > first.0.left() + first.0.width() && from.x < second.0.left();
            assert!(!in_gap, "stroke at {} sits in the gap", from.x);
            let on_second =
                from.x >= second.0.left() && from.x <= second.0.left() + second.0.width();
            if on_second {
                assert_eq!(*color, super::WAVE_INK_ON);
            } else {
                assert_eq!(*color, super::WAVE_INK);
            }
        }
    }

    fn slice_at(start: usize, end: usize) -> crate::features::SliceInfo {
        crate::features::SliceInfo {
            start,
            end,
            brightness: 0.0,
            punch: 0.0,
            norm_gain: 1.0,
            low_ratio: 0.0,
            mid_ratio: 0.0,
            high_ratio: 0.0,
            seconds: 0.0,
            attack: 0.0,
        }
    }

    fn sample_with(
        frames: usize,
        peaks: Vec<crate::sample::WaveformPeak>,
    ) -> crate::sample::SampleData {
        crate::sample::SampleData {
            name: String::new(),
            path: String::new(),
            sample_rate: 48_000.0,
            left: vec![0.0; frames],
            right: vec![0.0; frames],
            peaks,
            display_peak: 1.0,
            buckets: Vec::new(),
            generation: 0,
            trimmed: false,
            seconds: 1.0,
        }
    }

    #[derive(Default)]
    struct Ink {
        fills: Vec<(crate::ui::Rect, f32, crate::ui::Color)>,
        lines: Vec<(crate::ui::Point, crate::ui::Point, f32, crate::ui::Color)>,
    }

    impl crate::ui::Painter for Ink {
        fn fill(&mut self, rect: crate::ui::Rect, radius: f32, color: crate::ui::Color) {
            self.fills.push((rect, radius, color));
        }

        fn line(
            &mut self,
            from: crate::ui::Point,
            to: crate::ui::Point,
            width: f32,
            color: crate::ui::Color,
        ) {
            self.lines.push((from, to, width, color));
        }

        fn text_centered(&mut self, _: crate::ui::Point, _: &str, _: f32, _: crate::ui::Color) {}
    }
}
