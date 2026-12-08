use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};

use nice_plug::context::gui::GuiContext;
use nice_plug::prelude::*;

use crate::document::{self, PatternDocument};
use crate::edits::{self, PatternEdits};
use crate::engine::Preview;
use crate::excluded::Excluded;
use crate::features::SliceInfo;
use crate::grooves;
use crate::locked::{Locked, LockedSlice, effective_slices};
use crate::params::{
    ParamValues, SEED_MAX, SEED_MIN, SonomoriParams, set_bool, set_float, set_int,
};
use crate::profile::{self, Watch};
use crate::sample::{IMPORT_EXTENSIONS, SampleData};
use crate::score::{Lane, Pattern};
use crate::session::{LoadStatus, Shared, Snapshot};
use crate::ui::{
    BadgeIcon, Breadth, Button, Color, Icon, Painter, Point, Rect, Sense, Surface,
};

pub(crate) fn lane_color(lane: Lane) -> Color {
    match lane {
        Lane::Low => Color::rgb(112, 212, 196),
        Lane::Mid => Color::rgb(122, 186, 224),
        Lane::High => Color::rgb(228, 184, 128),
        Lane::Extra => Color::rgb(196, 218, 216),
    }
}

fn lane_mute_hint(lane: Lane) -> &'static str {
    match lane {
        Lane::Low => "Mute Low — Silence the Low lane",
        Lane::Mid => "Mute Mid — Silence the Mid lane",
        Lane::High => "Mute High — Silence the High lane",
        Lane::Extra => "Mute Extra — Silence the Extra lane",
    }
}

fn lane_solo_hint(lane: Lane) -> &'static str {
    match lane {
        Lane::Low => "Solo Low — Isolate the Low lane",
        Lane::Mid => "Solo Mid — Isolate the Mid lane",
        Lane::High => "Solo High — Isolate the High lane",
        Lane::Extra => "Solo Extra — Isolate the Extra lane",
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

/// Waveform canvas height, shared by the loaded and empty states so loading a
/// sound does not shift the controls underneath it.
pub(crate) const WAVE_HEIGHT: f32 = 132.0;
pub(crate) const LANE_HEIGHT: f32 = 30.0;
/// Inset of lane step cells from every edge of their recessed well, in points.
/// Top and bottom are applied in `paint_lane`; left and right are applied in
/// points by the canvas so all four sides match at any window width.
pub(crate) const LANE_PAD: f32 = 3.0;
/// Corner radius of a lane's recessed well and its matching tag pill.
pub(crate) const LANE_WELL_RADIUS: f32 = 6.0;
/// Corner radius of a lane step cell. Distinct from `SLICE_RADIUS` and the
/// well radius so the canvas recognizes cells for hover lift and click flash.
pub(crate) const LANE_CELL_RADIUS: f32 = 3.5;
/// Gap between adjacent step cells, as a fraction of the inner track width.
/// Shared by `paint_lane` (virtual space) and the playhead layers (points).
const LANE_GAP_FRAC: f32 = 0.003;
pub(crate) const LANE_PLAYHEAD: Color = Color::rgba(255, 255, 255, 72);

/// Space between slice cards, in the fill canvas's virtual width. X is scaled
/// to the laid-out width, so this lands a little under two points.
const SLICE_GAP: f32 = 2.0;
/// Inset of the waveform content from every edge of the well, in points.
/// Top and bottom are applied here; left and right are applied in points by
/// the waveform canvas so all four sides match at any window width.
pub(crate) const WAVE_PAD: f32 = 6.0;
/// Corner radius of a slice card, in points. The quad radius is not scaled.
/// The canvas uses this to tell a slice card from the well behind it.
pub(crate) const SLICE_RADIUS: f32 = 5.0;
/// Distance between waveform strokes, in the virtual width. A 1px stroke at
/// this pitch still leaves a visible gap, so the strokes do not merge.
const WAVE_PITCH: f32 = 2.5;
/// Half-height of the loudest stroke, as a fraction of the card height.
const WAVE_REACH: f32 = 0.38;
/// Shortest stroke, in points, so silence still reads as a line of dots.
const WAVE_MIN_STROKE: f32 = 3.0;
/// Side of a slice card's badge hit area: canvas units across, points down.
const BADGE_HIT: f32 = 20.0;
/// Badge inset from the card's top and right edges.
const BADGE_INSET: f32 = 3.0;

pub(crate) const WAVE_WELL: Color = Color::rgb(76, 133, 131);
const WAVE_CARD: Color = Color::rgb(85, 144, 143);
/// An excluded slice keeps its outline but recedes into the verdigris well.
const WAVE_CARD_OFF: Color = Color::rgb(63, 109, 108);
const WAVE_INK: Color = Color::rgb(23, 59, 57);
const WAVE_INK_ON: Color = Color::rgb(12, 26, 26);
const WAVE_INK_OFF: Color = Color::rgb(47, 88, 86);
const WAVE_PROMPT: Color = Color::rgb(22, 47, 46);
pub(crate) const LANE_WELL: Color = Color::rgb(23, 25, 24);
const LANE_CELL: Color = Color::rgb(36, 40, 39);
const LANE_CELL_BEAT: Color = Color::rgb(44, 50, 49);
const LANE_CELL_BAR: Color = Color::rgb(52, 61, 60);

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
    repaint: Option<crate::ui::Repaint>,
    params: Arc<SonomoriParams>,
    shared: Shared,
    preview_tx: rtrb::Producer<Preview>,
    snapshot: triple_buffer::Output<Snapshot>,
    undo: Option<GrooveUndo>,
    /// Groove the macros were last centered for. A later change, including a
    /// drag of the Groove knob, puts density, syncopation, and symmetry back
    /// at zero.
    held_groove: i32,
    undo_edits: Option<PatternEdits>,
    edits: PatternEdits,
    edits_src: String,
    excluded: Excluded,
    excluded_src: String,
    locked: Locked,
    locked_src: String,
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
        preview_tx: rtrb::Producer<Preview>,
        snapshot: triple_buffer::Output<Snapshot>,
    ) -> Self {
        let (load_tx, load_rx) = mpsc::channel();
        let (import_tx, import_rx) = mpsc::channel();
        let (pattern_tx, pattern_rx) = mpsc::channel();
        let held_groove = params.groove.value();
        Self {
            gui: None,
            repaint: None,
            params,
            shared,
            preview_tx,
            snapshot,
            undo: None,
            held_groove,
            undo_edits: None,
            edits: PatternEdits::default(),
            edits_src: String::new(),
            excluded: Excluded::default(),
            excluded_src: String::new(),
            locked: Locked::default(),
            locked_src: String::new(),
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

    pub(crate) fn attach_repaint(&mut self, repaint: crate::ui::Repaint) {
        self.repaint = Some(repaint);
    }

    pub(crate) fn detach_gui(&mut self) {
        self.gui = None;
        self.repaint = None;
    }

    pub(crate) fn gui(&self) -> Option<GuiContext> {
        self.gui.clone()
    }

    pub(crate) fn toggle_standalone_play(&mut self) -> bool {
        if !self.shared.standalone.load(Ordering::Relaxed)
            || self.import_open
            || self.pattern_open
        {
            return false;
        }
        let Some(gui) = self.gui.as_ref() else {
            return false;
        };
        let setter = gui.param_setter();
        let audition = self.params.audition.value();
        set_bool(&setter, &self.params.audition, !audition);
        true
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
                    self.shared.store_sample(data);
                    // Exclusions and locks name frame ranges of the old sound.
                    self.excluded.clear();
                    self.store_excluded();
                    self.locked.clear();
                    self.store_locked();
                    if self.profile.finish(finished.id, true)
                        && let Some(gui) = self.gui.as_ref()
                    {
                        set_bool(&gui.param_setter(), &self.params.audition, true);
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
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let result = crate::sample::load(&path);
            let _ = tx.send(LoadFinished { id, result });
            if let Some(repaint) = repaint {
                crate::ui::request_repaint(&repaint);
            }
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

    fn sync_excluded(&mut self) {
        let Some(guard) = self.params.excluded_slices.try_lock() else {
            return;
        };
        if *guard == self.excluded_src {
            return;
        }
        self.excluded_src.clone_from(&guard);
        drop(guard);
        self.excluded = Excluded::from_persist(&self.excluded_src);
    }

    fn store_excluded(&mut self) {
        let text = self.excluded.to_persist();
        *self.params.excluded_slices.lock() = text.clone();
        self.excluded_src = text;
    }

    fn sync_locked(&mut self) {
        let Some(guard) = self.params.locked_slices.try_lock() else {
            return;
        };
        if *guard == self.locked_src {
            return;
        }
        self.locked_src.clone_from(&guard);
        drop(guard);
        self.locked = Locked::from_persist(&self.locked_src);
    }

    fn store_locked(&mut self) {
        let text = self.locked.to_persist();
        *self.params.locked_slices.lock() = text.clone();
        self.locked_src = text;
    }

    fn shown_pattern(&mut self) -> Pattern {
        let mut shown = self.snapshot.read().pattern;
        self.edits.apply(&mut shown);
        shown
    }

    fn poll_drops(&mut self) {
        if let Some(path) = self.shared.take_dropped_file() {
            self.begin_load(path);
        }
    }

    pub(crate) fn prepare(&mut self) {
        self.boot_profile();
        self.poll_loads();
        self.poll_import();
        self.poll_drops();
        if self.shared.take_space_toggle() {
            self.toggle_standalone_play();
        }
        self.sync_edits();
        self.sync_excluded();
        self.sync_locked();
        self.poll_pattern();
    }

    pub(crate) fn shared(&self) -> Shared {
        self.shared.clone()
    }

    /// Inputs of the waveform, transport, and knobs. The playhead is not one
    /// of them: it moves every step and is drawn on its own.
    pub(crate) fn chrome_key(&mut self) -> u64 {
        let mut hash = self.params.fingerprint();
        hash = mix(hash, self.shared.standalone.load(Ordering::Relaxed) as u64);
        hash = mix(hash, self.shared.drag_hover() as u64);
        hash = mix(hash, self.import_open as u64);
        hash = mix(hash, self.pattern_open as u64);
        hash = mix(hash, self.undo.is_some() as u64);
        hash = mix_str(hash, &self.pattern_note);
        hash = mix_str(hash, &self.excluded_src);
        hash = mix_str(hash, &self.locked_src);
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
            hash = mix(hash, lane.slot_count as u64);
            let slots = usize::from(lane.slot_count).min(crate::score::MAX_LANE_SLICES);
            for slot in &lane.slots[..slots] {
                hash = mix(hash, slot.start as u64);
                hash = mix(hash, slot.end as u64);
            }
        }
        hash = mix(hash, snapshot.clock.host_playing as u64);
        hash = mix(hash, snapshot.clock.host_tempo as u64);
        hash = mix(hash, snapshot.clock.bpm_tenth() as u64);
        let status = self.shared.status.lock();
        mix_status(hash, &status)
    }

    pub(crate) fn wants_pump(&self) -> bool {
        self.pending_load.is_some()
    }

    /// Whole-screen paint. A backend can paint the pieces below instead, so a
    /// playhead step can skip the waveform.
    #[allow(dead_code)]
    pub(crate) fn show(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        self.prepare();
        self.paint_toolbar(ui, setter);
        self.paint_waveform_section(ui);
        self.paint_controls(ui, setter);
        self.paint_grid(ui, setter);
        self.paint_footer(ui);
        if self.wants_pump() {
            ui.request_repaint();
        }
    }

    pub(crate) fn paint_toolbar(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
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

        let snapshot = *self.snapshot.read();
        let sample = self.shared.sample.load_full();
        let sample_name = sample
            .as_ref()
            .map(|s| s.name.as_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("Drop audio or import");
        let mut request_import = false;
        let mut save_json = None;
        let mut request_pattern_load = false;
        let dialog = self.import_open || self.pattern_open;

        let groove_val = self.params.groove.value();
        let groove_max = grooves::COUNT as i32;
        let groove_label = if groove_val <= 0 {
            "Free".to_string()
        } else {
            format!("Groove #{groove_val}")
        };
        let meter = self.shared.meter.load(Ordering::Relaxed);
        let db = if meter > 1.0e-8 {
            20.0 * meter.log10()
        } else {
            -80.0
        };
        let meter_norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let meter_text = format!("{db:.1} dB");

        let load_note = match &*self.shared.status.lock() {
            LoadStatus::Loading { name } => Some(format!("Loading {name}...")),
            LoadStatus::Failed { message } => Some(message.clone()),
            LoadStatus::Idle => None,
        };
        let status = if let Some(note) = load_note {
            Some(note)
        } else if !self.pattern_note.is_empty() {
            Some(self.pattern_note.clone())
        } else {
            None
        };

        let mut groove_step = 0i32;
        let mut do_randomize = false;
        let mut do_undo = false;
        let mut do_save = false;

        ui.header_split(
            |ui| {
                let audition = self.params.audition.value();
                let playing = snapshot.clock.running(audition);
                let icon = if playing { Icon::Stop } else { Icon::Play };
                let play_hint = if snapshot.clock.host_playing {
                    "Transport — Synced to host DAW playback"
                } else if playing {
                    "Stop — Stop auditioning the pattern (Space to toggle)"
                } else {
                    "Play — Audition the pattern (Space to toggle)"
                };
                ui.hint(play_hint);
                if ui.button(Button::round_icon(icon).active(playing))
                    && !snapshot.clock.host_playing
                {
                    set_bool(setter, &self.params.audition, !audition);
                }
                ui.hint("Import Audio — Load an audio file or drag & drop it onto the window");
                if ui.button(Button::rect_icon(Icon::Import).enabled(!dialog)) {
                    request_import = true;
                }
                ui.sample_title("SAMPLE", sample_name);

                ui.hint("Groove — Step through preset rhythm templates or Free generative mode");
                groove_step = ui.inline_stepper(
                    &groove_label,
                    groove_val > 0,
                    groove_val < groove_max,
                );
                ui.hint("Randomize — Pick a new groove or seed and clear manual step edits");
                if ui.button(Button::rect_icon(Icon::Randomize)) {
                    do_randomize = true;
                }
                ui.hint("Undo — Restore the previous groove and manual step edits");
                if ui.button(Button::rect_icon(Icon::Undo).enabled(self.undo.is_some())) {
                    do_undo = true;
                }
                ui.header_meter(meter_norm, &meter_text);
            },
            |ui| {
                ui.hint("Save Pattern — Export the current pattern and parameters to JSON");
                if ui.dark_button(Button::rect_icon_text(Icon::Save, "Save").enabled(!dialog)) {
                    do_save = true;
                }
                ui.hint("Load Pattern — Import a saved pattern and parameters from JSON");
                if ui.dark_button(Button::rect_icon_text(Icon::Load, "Load").enabled(!dialog)) {
                    request_pattern_load = true;
                }
                if let Some(status) = status.as_deref() {
                    ui.status_right(status);
                } else {
                    ui.brand_right();
                }
            },
        );

        if groove_step != 0 {
            let next = (groove_val + groove_step).clamp(0, groove_max);
            set_int(setter, &self.params.groove, next);
        }
        if do_randomize {
            self.undo_edits = Some(self.edits.clone());
            self.edits.clear();
            self.store_edits();
            randomize_groove(setter, &self.params, &mut self.undo, &mut self.held_groove);
        }
        if do_undo && let Some(saved) = self.undo.take() {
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
        if do_save {
            match document::to_json(&self.shown_pattern(), &ParamValues::capture(&self.params)) {
                Ok(json) => save_json = Some(json),
                Err(error) => self.pattern_note = error.message().to_string(),
            }
        }

        if request_import {
            self.trigger_import(ui);
        }
        if let Some(json) = save_json {
            self.pattern_open = true;
            ui.request_repaint();
            open_save_dialog(self.pattern_tx.clone(), json, self.repaint.clone());
            self.poll_pattern();
        }
        if request_pattern_load {
            self.pattern_open = true;
            ui.request_repaint();
            open_load_dialog(self.pattern_tx.clone(), self.repaint.clone());
            self.poll_pattern();
        }
    }

    pub(crate) fn paint_waveform_section(&mut self, ui: &mut impl Surface) {
        let sample = self.shared.sample.load_full();
        let snapshot = *self.snapshot.read();
        let slices = sample
            .as_ref()
            .map(|loaded| loaded.slices(self.params.sensitivity.value()))
            .unwrap_or(&[]);

        let drag_hover = self.shared.drag_hover();
        if let Some(loaded) = sample.as_ref() {
            match paint_waveform(
                ui,
                loaded,
                slices,
                &self.excluded,
                &self.locked,
                &snapshot,
                &mut self.preview_tx,
                drag_hover,
            ) {
                Some(WaveClick::ToggleExclude(start)) => {
                    self.excluded.toggle(start);
                    self.store_excluded();
                    ui.request_repaint();
                }
                Some(WaveClick::ToggleLock(lane, slice)) => {
                    self.locked.toggle(lane, slice);
                    self.store_locked();
                    ui.request_repaint();
                }
                Some(WaveClick::Preview(_)) | None => {}
            }
        } else {
            let dialog = self.import_open || self.pattern_open;
            ui.hint("Import Audio — Click here or drag & drop an audio file to load");
            let clicked = ui.canvas(
                Breadth::Fill,
                WAVE_HEIGHT,
                Sense::Click,
                |rect, painter, click| {
                    let fill = if drag_hover {
                        WAVE_WELL.mix(WAVE_INK_ON, 0.14)
                    } else {
                        WAVE_WELL
                    };
                    painter.fill(rect, 0.0, fill);
                    let (label, color) = if drag_hover {
                        ("Drop audio to import", WAVE_INK_ON)
                    } else {
                        ("Drop an audio file or click to import", WAVE_PROMPT)
                    };
                    painter.text_centered(rect.center(), label, 14.0, color);
                    click.is_some()
                },
            );
            if clicked && !dialog {
                self.trigger_import(ui);
            }
        }
    }

    fn trigger_import(&mut self, ui: &mut impl Surface) {
        self.import_open = true;
        ui.request_repaint();
        open_import_dialog(self.import_tx.clone(), self.repaint.clone());
        self.poll_import();
    }

    pub(crate) fn paint_grid(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        let mut shown = self.shown_pattern();
        let playhead = self.snapshot.read().playhead;
        let mut edits = self.edits.clone();
        let mut changed = false;
        let mix = self.params.lane_mix();
        for lane in Lane::ALL {
            let lane_index = lane.index();
            ui.row(|ui| {
                ui.lane_tag(lane_color(lane), lane_name(lane), |ui| {
                    let muted = mix.is_muted(lane);
                    ui.hint(lane_mute_hint(lane));
                    if ui.dark_button(Button::small_rect("M").active(muted)) {
                        set_bool(setter, self.params.lane_mute(lane), !muted);
                    }
                    let soloed = mix.is_soloed(lane);
                    ui.hint(lane_solo_hint(lane));
                    if ui.dark_button(Button::small_rect("S").active(soloed)) {
                        set_bool(setter, self.params.lane_solo(lane), !soloed);
                    }
                });
                let audible = mix.is_audible(lane);
                let shift = ui.shift_held();
                ui.animate_lane(shown.steps as u16);
                ui.hint("Click: velocity  ·  Shift+Click: flam");
                ui.canvas(
                    Breadth::Fill,
                    LANE_HEIGHT,
                    Sense::Click,
                    |rect, painter, click| {
                        if let Some(pointer) = click
                            && shown.steps > 0
                        {
                            let step = step_index(pointer.x, rect, shown.steps);
                            if shift {
                                let vel = shown.lanes[lane_index].velocity[step];
                                if vel <= 0.0 {
                                    // Shift+Clicking an empty cell activates it with a 2x flam.
                                    edits.set(lane_index, step, 0.75);
                                    edits.set_flam(lane_index, step, 1);
                                    shown.lanes[lane_index].velocity[step] = 0.75;
                                    shown.lanes[lane_index].flam[step] = 1;
                                } else {
                                    let next_flam =
                                        edits::next_flam(shown.lanes[lane_index].flam[step]);
                                    edits.set_flam(lane_index, step, next_flam);
                                    shown.lanes[lane_index].flam[step] = next_flam;
                                }
                            } else {
                                let next =
                                    edits::next_velocity(shown.lanes[lane_index].velocity[step]);
                                edits.set(lane_index, step, next);
                                shown.lanes[lane_index].velocity[step] = next;
                                if next <= 0.0 {
                                    edits.set_flam(lane_index, step, 0);
                                    shown.lanes[lane_index].flam[step] = 0;
                                }
                            }
                            changed = true;
                        }
                        paint_lane(painter, rect, &shown, lane, playhead, audible);
                    },
                );
            });
        }
        if changed {
            self.edits = edits;
            self.store_edits();
        }
    }

    /// Tactile verdigris control deck organized into 4 distinct musical modules:
    /// SLICE (hero dial + sensitivity + shift stepper), GROOVE (2×2 sculptors),
    /// TIMING (BPM/Swing + Bars segmented toggle + Beat stepper), and SOUND
    /// (5-channel vertical fader bank).
    pub(crate) fn paint_controls(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        self.settle_groove(setter);
        let snapshot = *self.snapshot.read();
        let sample = self.shared.sample.load_full();
        let params = &self.params;

        let slice_meta = sample
            .as_ref()
            .map(|s| format!("{} slices", s.slices(params.sensitivity.value()).len()))
            .unwrap_or_default();
        let groove = params.groove.value();
        let groove_meta = if groove <= 0 {
            format!("Seed {}", params.seed.value())
        } else {
            format!("#{groove}")
        };
        let timing_meta = if snapshot.clock.host_tempo {
            "HOST"
        } else {
            ""
        };

        let shift_val = params.slice_shift.value();
        let shift_text = if shift_val == 0 {
            "0".to_string()
        } else {
            format!("+{shift_val}")
        };
        let bars_val = params.bars.value();
        let bars_idx = if bars_val <= 1 { 0 } else { 1 };
        let beat_idx = params.beat.value();
        let beat_label = crate::score::Beat::from_index(beat_idx).label();

        let mut shift_step = 0i32;
        let mut bars_click = None;
        let mut beat_step = 0i32;
        let poly = params.polyphonic.value();
        let mut poly_toggle = None;

        ui.deck_row(|ui| {
            ui.deck_section(3, "SLICE", &slice_meta, |ui| {
                ui.knob_row(|ui| {
                    ui.hint("Position — Select which slices are assigned to lanes  ·  Drag to adjust, double-click to reset");
                    ui.hero_knob("Position", &params.slice_position, setter);
                    ui.col(|ui| {
                        ui.hint("Sensitivity — Transient threshold for slicing  ·  Drag to adjust, double-click to reset");
                        ui.param_knob("Sensitivity", &params.sensitivity, setter);
                        ui.hint("Shift — Rotate which slices are assigned to each lane");
                        shift_step = ui.stepper(
                            "Shift",
                            &shift_text,
                            shift_val > 0,
                            shift_val < crate::params::SLICE_SHIFT_MAX,
                        );
                    });
                });
            });

            ui.deck_section(3, "GROOVE", &groove_meta, |ui| {
                ui.col(|ui| {
                    ui.knob_row(|ui| {
                        ui.hint("Density — Add or remove hits in the groove  ·  Drag to adjust, double-click to reset");
                        ui.param_knob("Density", &params.density, setter);
                        ui.hint("Syncopation — Push hits onto off-beats or back to the grid  ·  Drag to adjust, double-click to reset");
                        ui.param_knob("Syncopation", &params.syncopation, setter);
                    });
                    ui.knob_row(|ui| {
                        ui.hint("Symmetry — Balance repetition vs. contrast across the bar  ·  Drag to adjust, double-click to reset");
                        ui.param_knob("Symmetry", &params.symmetry, setter);
                        ui.hint("Variation — Add rhythmic fills and alternate hits  ·  Drag to adjust, double-click to reset");
                        ui.param_knob("Variation", &params.pattern_var, setter);
                    });
                });
            });

            ui.deck_section(3, "TIMING", timing_meta, |ui| {
                ui.col(|ui| {
                    ui.knob_row(|ui| {
                        if snapshot.clock.host_tempo {
                            let bpm = snapshot.clock.bpm;
                            let fraction = params.tempo.preview_normalized(bpm);
                            let readout = format_bpm(bpm);
                            ui.hint("BPM — Tempo is synced to your host DAW");
                            ui.disabled_knob("BPM", fraction, &readout);
                        } else {
                            ui.hint("BPM — Playback tempo  ·  Drag to adjust, double-click to reset");
                            ui.param_knob("BPM", &params.tempo, setter);
                        }
                        ui.hint("Swing — Delay off-beat steps for a shuffled groove  ·  Drag to adjust, double-click to reset");
                        ui.param_knob("Swing", &params.swing, setter);
                    });
                    ui.knob_row(|ui| {
                        ui.hint("Bars — Set the pattern length to 1 or 2 bars");
                        bars_click = ui.segmented("Bars", &["1", "2"], bars_idx);
                        ui.hint("Beat — Choose the time signature and step subdivision");
                        beat_step = ui.stepper(
                            "Beat",
                            beat_label,
                            beat_idx > 0,
                            beat_idx < crate::score::Beat::COUNT - 1,
                        );
                    });
                });
            });

            ui.deck_section_with_header(
                4,
                "SOUND",
                |ui| {
                    ui.hint("Voice Mode — Mono chokes previous hits in each lane; Poly lets slices ring out through their full decay");
                    poly_toggle = ui.switch(poly, "Mono", "Poly");
                },
                |ui| {
                    ui.fader_row(|ui| {
                        ui.hint("Pitch — Transpose slice playback in semitones  ·  Drag to adjust, double-click to reset");
                        ui.param_fader("Pitch", &params.pitch, true, setter);
                        ui.hint("Decay — Control the envelope length of each hit  ·  Drag to adjust, double-click to reset");
                        ui.param_fader("Decay", &params.decay, false, setter);
                        ui.hint("Tone — Tilt filter shaping brightness and warmth  ·  Drag to adjust, double-click to reset");
                        ui.param_fader("Tone", &params.tone, false, setter);
                        ui.hint("Sound Variation — Per-hit pitch, decay, and tone humanization  ·  Drag to adjust, double-click to reset");
                        ui.param_fader("Var", &params.sound_var, false, setter);
                        ui.hint("Output — Master output gain  ·  Drag to adjust, double-click to reset");
                        ui.param_fader("Out", &params.output, false, setter);
                    });
                },
            );
        });

        if shift_step != 0 {
            let next = (shift_val + shift_step).clamp(0, crate::params::SLICE_SHIFT_MAX);
            set_int(setter, &params.slice_shift, next);
        }
        if let Some(idx) = bars_click {
            let next = if idx == 0 { 1 } else { 2 };
            set_int(setter, &params.bars, next);
        }
        if beat_step != 0 {
            let next = (beat_idx + beat_step).clamp(0, crate::score::Beat::COUNT - 1);
            set_int(setter, &params.beat, next);
        }
        if let Some(next) = poly_toggle {
            set_bool(setter, &params.polyphonic, next);
        }
    }

    pub(crate) fn paint_footer(&mut self, ui: &mut impl Surface) {
        let snapshot = *self.snapshot.read();
        let sample = self.shared.sample.load_full();
        let left = match sample.as_ref() {
            Some(s) => {
                let count = s.slices(self.params.sensitivity.value()).len();
                format!("{count} Slices  ·  {:.1}s", s.seconds)
            }
            None => "No sample loaded".to_string(),
        };
        let beat_label = snapshot.pattern.beat.label();
        let bpm = if snapshot.clock.host_tempo {
            snapshot.clock.bpm
        } else {
            self.params.tempo.value()
        };
        let center = format!(
            "{} Steps  ·  {}  ·  {}",
            snapshot.pattern.steps,
            beat_label,
            format_bpm(bpm)
        );
        ui.footer(&left, &center, "");
    }
}

fn format_bpm(bpm: f32) -> String {
    if (bpm - bpm.round()).abs() < 0.05 {
        format!("{:.0} BPM", bpm.round())
    } else {
        format!("{bpm:.1} BPM")
    }
}

/// Open the file panel outside the editor's display-link callback.
///
/// macOS aborts if `NSSavePanel.runModal` is called from the display-link
/// callback that paints this window.
fn open_import_dialog(tx: Sender<Option<PathBuf>>, repaint: Option<crate::ui::Repaint>) {
    off_display_link(move || {
        let path = rfd::FileDialog::new()
            .set_title("Import a sound")
            .add_filter("Audio", IMPORT_EXTENSIONS)
            .pick_file();
        let _ = tx.send(path);
        if let Some(repaint) = repaint {
            crate::ui::request_repaint(&repaint);
        }
    });
}

fn open_save_dialog(tx: Sender<PatternMsg>, json: String, repaint: Option<crate::ui::Repaint>) {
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
        if let Some(repaint) = repaint {
            crate::ui::request_repaint(&repaint);
        }
    });
}

fn open_load_dialog(tx: Sender<PatternMsg>, repaint: Option<crate::ui::Repaint>) {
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
        if let Some(repaint) = repaint {
            crate::ui::request_repaint(&repaint);
        }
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
        let had_flams = self.edits.has_flams();
        if !macros_centered(&self.params) {
            self.undo_edits = Some(self.edits.clone());
            remember(&self.params, &mut self.undo);
            if let Some(saved) = self.undo.as_mut() {
                saved.groove = self.held_groove;
            }
            center_macros(setter, &self.params);
        }
        if had_flams {
            self.edits.clear_flams();
            self.store_edits();
        }
        self.held_groove = groove;
    }
}

fn randomize_groove(
    setter: &ParamSetter<'_>,
    params: &SonomoriParams,
    undo: &mut Option<GrooveUndo>,
    held: &mut i32,
) {
    remember(params, undo);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(1);
    let current = params.groove.value();
    if current <= 0 {
        let span = (SEED_MAX - SEED_MIN + 1) as u128;
        let current_seed = params.seed.value();
        let mixed = nanos ^ ((current_seed as u128).wrapping_mul(0x9e37_79b9));
        let mut next = SEED_MIN + (mixed % span) as i32;
        if next == current_seed {
            next = if current_seed >= SEED_MAX {
                SEED_MIN
            } else {
                current_seed + 1
            };
        }
        set_int(setter, &params.seed, next);
        return;
    }
    let count = grooves::COUNT as i32;
    let mut next = (nanos % count as u128) as i32 + 1;
    if next == current {
        next = if current >= count { 1 } else { current + 1 };
    }
    set_int(setter, &params.groove, next);
    center_macros(setter, params);
    *held = next;
}

/// Action triggered by clicking on the waveform canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
enum WaveClick {
    Preview(Preview),
    ToggleExclude(usize),
    ToggleLock(Lane, LockedSlice),
}

/// Paints the waveform and returns any badge toggle action.
#[allow(clippy::too_many_arguments)]
fn paint_waveform(
    ui: &mut impl Surface,
    sample: &SampleData,
    slices: &[SliceInfo],
    excluded: &Excluded,
    locked: &Locked,
    snapshot: &Snapshot,
    preview_tx: &mut rtrb::Producer<Preview>,
    drag_hover: bool,
) -> Option<WaveClick> {
    ui.animate_wave(sample.len() as u32);
    ui.hint("Slice — Click to preview  ·  Hover top corners to lock or exclude");
    ui.canvas(
        Breadth::Fill,
        WAVE_HEIGHT,
        Sense::Click,
        |rect, painter, click| {
            painter.fill(rect, 0.0, WAVE_WELL);
            if sample.len() == 0 || rect.width() < 2.0 {
                return None;
            }
            let result = match paint_waveform_contents(
                painter, rect, sample, slices, excluded, locked, snapshot, click,
            ) {
                Some(WaveClick::Preview(preview)) => {
                    let _ = preview_tx.push(preview);
                    None
                }
                other => other,
            };
            if drag_hover {
                painter.fill(rect, 0.0, WAVE_WELL.fade(0.75));
                painter.text_centered(rect.center(), "Drop audio to replace", 14.0, WAVE_INK_ON);
            }
            result
        },
    )
}

struct WaveCard {
    rect: Rect,
    start: usize,
    end: usize,
    norm_gain: f32,
    /// Original index in the sensitivity bucket, if this card matches one.
    bucket_index: Option<usize>,
    lane: Option<Lane>,
    excluded: bool,
    locked: bool,
}

/// One rounded card per slice. The gap is shared by neighbors; outer padding
/// around the well is applied in points by the waveform canvas.
fn wave_cards(
    bounds: Rect,
    slices: &[SliceInfo],
    bucket: &[SliceInfo],
    excluded: &Excluded,
    locked: &Locked,
    pattern: &Pattern,
    frames: f32,
) -> Vec<WaveCard> {
    let count = slices.len();
    let mut cards = Vec::with_capacity(count);
    if frames <= 0.0 || count == 0 {
        return cards;
    }
    let top = bounds.top() + WAVE_PAD;
    let height = (bounds.height() - WAVE_PAD * 2.0).max(1.0);
    for (index, slice) in slices.iter().enumerate() {
        let left = bounds.left() + bounds.width() * slice.start as f32 / frames;
        let right = bounds.left() + bounds.width() * slice.end as f32 / frames;
        let inset_l = if index == 0 { 0.0 } else { SLICE_GAP * 0.5 };
        let inset_r = if index + 1 == count {
            0.0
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
        let locked_lane = locked.lane_at(slice.start, slice.end);
        let bucket_index = bucket
            .iter()
            .position(|b| b.start == slice.start && b.end == slice.end);
        let out = locked_lane.is_none()
            && bucket_index.is_some_and(|i| i < crate::features::MAX_SLICES)
            && excluded.contains(slice.start);
        cards.push(WaveCard {
            rect: Rect::from_min_size(Point { x: x0, y: top }, x1 - x0, height),
            start: slice.start,
            end: slice.end,
            norm_gain: slice.norm_gain,
            bucket_index,
            // An excluded slice can still be on a lane for the one frame
            // before the audio thread rebuilds the pattern.
            lane: if out {
                None
            } else {
                locked_lane.or_else(|| lane_on_slice(slice, pattern))
            },
            excluded: out,
            locked: locked_lane.is_some(),
        });
    }
    cards
}

fn lane_on_slice(slice: &SliceInfo, pattern: &Pattern) -> Option<Lane> {
    Lane::ALL
        .into_iter()
        .find(|lane| pattern.lanes[lane.index()].contains_span(slice.start, slice.end))
}

/// Minimum card width (in virtual X units) to place Lock and Exclude side by
/// side in the top corners instead of centering them vertically.
const BADGE_PAIR_MIN_WIDTH: f32 = BADGE_HIT * 2.0 + BADGE_INSET * 2.0 + 2.0;

/// Clickable area of a card's exclude/restore badge: X in canvas units, Y in
/// points. Top-right corner on cards wide enough for a pair, or centered
/// horizontally on narrower cards.
fn badge_hit(card: Rect) -> Rect {
    let width = card.width();
    let x = if width >= BADGE_PAIR_MIN_WIDTH {
        card.left() + width - BADGE_INSET - BADGE_HIT
    } else {
        card.left() + (width - BADGE_HIT) * 0.5
    };
    Rect::from_min_size(
        Point {
            x,
            y: card.top() + BADGE_INSET,
        },
        BADGE_HIT,
        BADGE_HIT,
    )
}

/// Clickable area of a card's lock/unlock badge. Sits in the top-left corner
/// when the card fits both badges side by side, or stacks directly below the
/// centered top badge on narrower cards so toggling lock never jumps out from
/// under the pointer.
fn lock_badge_hit(card: Rect) -> Rect {
    let width = card.width();
    if width >= BADGE_PAIR_MIN_WIDTH {
        Rect::from_min_size(
            Point {
                x: card.left() + BADGE_INSET,
                y: card.top() + BADGE_INSET,
            },
            BADGE_HIT,
            BADGE_HIT,
        )
    } else {
        let top = badge_hit(card);
        Rect::from_min_size(
            Point {
                x: top.left(),
                y: top.top() + BADGE_HIT + 2.0,
            },
            BADGE_HIT,
            BADGE_HIT,
        )
    }
}

fn contains(rect: Rect, point: Point) -> bool {
    point.x >= rect.left()
        && point.x <= rect.left() + rect.width()
        && point.y >= rect.top()
        && point.y <= rect.top() + rect.height()
}

/// Exclude/restore badge for a card, or `None` when clicking would do nothing
/// (locked slice, past pickable limit, or last slice still in the pick).
fn exclude_badge(card: &WaveCard, pickable: usize, kept: u32) -> Option<BadgeIcon> {
    if card.locked {
        return None;
    }
    let bucket_index = card.bucket_index?;
    if bucket_index >= pickable {
        return None;
    }
    if card.excluded {
        Some(BadgeIcon::Restore)
    } else if kept > 1 {
        Some(BadgeIcon::Exclude)
    } else {
        None
    }
}

/// Lock/unlock badge for a selected (or locked) card.
fn lock_badge(card: &WaveCard) -> Option<BadgeIcon> {
    if card.locked {
        Some(BadgeIcon::Lock)
    } else if card.lane.is_some() && !card.excluded {
        Some(BadgeIcon::Unlock)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_waveform_contents(
    painter: &mut impl Painter,
    rect: Rect,
    sample: &SampleData,
    slices: &[SliceInfo],
    excluded: &Excluded,
    locked: &Locked,
    snapshot: &Snapshot,
    click: Option<Point>,
) -> Option<WaveClick> {
    let frames = sample.len() as f32;
    let pickable = slices.len().min(crate::features::MAX_SLICES);
    let mut excluded = *excluded;
    let mut locked = *locked;
    let mut excluded_mask = excluded.mask(slices) & crate::excluded::pickable(pickable);
    let mut kept = pickable as u32 - excluded_mask.count_ones();
    let mut display = effective_slices(slices, &locked);
    let mut cards = wave_cards(
        rect,
        &display,
        slices,
        &excluded,
        &locked,
        &snapshot.pattern,
        frames,
    );

    let action = click.and_then(|pointer| {
        // The card under the pointer wins, so a centered badge that hangs over a
        // neighbor does not take that neighbor's click.
        let under = cards.iter().position(|card| contains(card.rect, pointer));
        let order: Vec<usize> = under.into_iter().chain(0..cards.len()).collect();

        if let Some(&index) = order.iter().find(|&&index| {
            lock_badge(&cards[index]).is_some()
                && contains(lock_badge_hit(cards[index].rect), pointer)
        }) {
            let card = &cards[index];
            if let Some(lane) = card.lane {
                let slice = LockedSlice {
                    start: card.start,
                    end: card.end,
                    norm_gain: card.norm_gain,
                };
                locked.toggle(lane, slice);
                display = effective_slices(slices, &locked);
                cards = wave_cards(
                    rect,
                    &display,
                    slices,
                    &excluded,
                    &locked,
                    &snapshot.pattern,
                    frames,
                );
                return Some(WaveClick::ToggleLock(lane, slice));
            }
        }

        if let Some(&index) = order.iter().find(|&&index| {
            exclude_badge(&cards[index], pickable, kept).is_some()
                && contains(badge_hit(cards[index].rect), pointer)
        }) {
            let start = cards[index].start;
            excluded.toggle(start);
            excluded_mask = excluded.mask(slices) & crate::excluded::pickable(pickable);
            kept = pickable as u32 - excluded_mask.count_ones();
            cards = wave_cards(
                rect,
                &display,
                slices,
                &excluded,
                &locked,
                &snapshot.pattern,
                frames,
            );
            return Some(WaveClick::ToggleExclude(start));
        }

        let position = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 0.999);
        let frame = (position * frames) as usize;
        display
            .iter()
            .find(|slice| frame >= slice.start && frame < slice.end)
            .map(|slice| {
                WaveClick::Preview(Preview {
                    start: slice.start,
                    end: slice.end,
                    norm_gain: slice.norm_gain,
                })
            })
    });

    for card in &cards {
        let color = if card.excluded {
            WAVE_CARD_OFF
        } else {
            card.lane.map(lane_color).unwrap_or(WAVE_CARD)
        };
        painter.fill(card.rect, SLICE_RADIUS, color);
    }
    paint_wave_strokes(painter, rect, sample, &cards);
    for (index, card) in cards.iter().enumerate() {
        if let Some(icon) = lock_badge(card) {
            painter.badge(index, lock_badge_hit(card.rect), icon);
        }
        if let Some(icon) = exclude_badge(card, pickable, kept) {
            painter.badge(index, badge_hit(card.rect), icon);
        }
    }
    action
}

fn stroke_ink(card: &WaveCard) -> Color {
    if card.excluded {
        WAVE_INK_OFF
    } else if card.lane.is_some() {
        WAVE_INK_ON
    } else {
        WAVE_INK
    }
}

fn paint_wave_strokes(
    painter: &mut impl Painter,
    rect: Rect,
    sample: &SampleData,
    cards: &[WaveCard],
) {
    let card_h = (rect.height() - WAVE_PAD * 2.0).max(1.0);
    let wave = Wave {
        rect,
        sample,
        scale: card_h * WAVE_REACH / sample.display_peak.max(0.001),
        mid_y: rect.center().y,
    };
    let end = rect.left() + rect.width();
    let mut covered = vec![false; cards.len()];
    let mut x = rect.left() + WAVE_PITCH * 0.5;
    while x < end {
        if cards.is_empty() {
            wave.stroke(painter, x, WAVE_PITCH, WAVE_INK);
        } else if let Some(index) = card_at(cards, x) {
            covered[index] = true;
            wave.stroke(painter, x, WAVE_PITCH, stroke_ink(&cards[index]));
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
        wave.stroke(painter, (left + right) * 0.5, right - left, stroke_ink(card));
    }
}

fn card_at(cards: &[WaveCard], x: f32) -> Option<usize> {
    cards.iter().position(|card| {
        let left = card.rect.left();
        let right = left + card.rect.width();
        x >= left + 1.0 && x <= right - 1.0
    })
}

struct Wave<'a> {
    rect: Rect,
    sample: &'a SampleData,
    scale: f32,
    mid_y: f32,
}

impl Wave<'_> {
    /// One vertical stroke at `x`. It reads every peak column under `span`,
    /// so a transient between two strokes still lands on one of them, and it
    /// keeps the positive and negative excursions apart.
    fn stroke(&self, painter: &mut impl Painter, x: f32, span: f32, color: Color) {
        let (high, low) = self.peak_under(x, span);
        let mut top = self.mid_y - high.max(0.0) * self.scale;
        let mut bottom = self.mid_y - low.min(0.0) * self.scale;
        if bottom - top < WAVE_MIN_STROKE {
            let center = (top + bottom) * 0.5;
            top = center - WAVE_MIN_STROKE * 0.5;
            bottom = center + WAVE_MIN_STROKE * 0.5;
        }
        painter.line(Point { x, y: top }, Point { x, y: bottom }, 1.0, color);
    }

    fn peak_under(&self, x: f32, span: f32) -> (f32, f32) {
        let peaks = &self.sample.peaks;
        if peaks.is_empty() {
            return (0.0, 0.0);
        }
        let columns = peaks.len() as f32;
        let to_column = |at: f32| (at - self.rect.left()) / self.rect.width() * columns;
        let half = span.max(0.0) * 0.5;
        let first = (to_column(x - half).floor().max(0.0) as usize).min(peaks.len() - 1);
        let last = (to_column(x + half).ceil() as usize).clamp(first + 1, peaks.len());
        peaks[first..last]
            .iter()
            .fold((0.0f32, 0.0f32), |(high, low), peak| {
                (high.max(peak.max), low.min(peak.min))
            })
    }
}

fn step_index(x: f32, rect: Rect, steps: usize) -> usize {
    let steps = steps.max(1);
    let width = rect.width().max(1.0);
    let t = ((x - rect.left()) / width).clamp(0.0, 0.999_999);
    ((t * steps as f32) as usize).min(steps - 1)
}

/// Horizontal `(left, width)` of one step cell inside a track of `width`.
/// Outer cells sit flush against the track's `LANE_PAD` inset; interior gaps
/// are split evenly between neighbors, matching `wave_cards`.
pub(crate) fn lane_cell_span(width: f32, steps: usize, step: usize) -> (f32, f32) {
    let steps = steps.max(1);
    let cell = width / steps as f32;
    let left = cell * step as f32;
    let right = cell * (step + 1) as f32;
    let gap = width * LANE_GAP_FRAC;
    let inset_l = if step == 0 { 0.0 } else { gap * 0.5 };
    let inset_r = if step + 1 >= steps { 0.0 } else { gap * 0.5 };
    let w = (right - inset_r) - (left + inset_l);
    if w >= 1.0 {
        (left + inset_l, w)
    } else {
        (left, (right - left).max(1.0))
    }
}

fn paint_lane(
    painter: &mut impl Painter,
    rect: Rect,
    pattern: &Pattern,
    lane: Lane,
    playhead: Option<usize>,
    audible: bool,
) {
    painter.fill(rect, LANE_WELL_RADIUS, LANE_WELL);
    let steps = pattern.steps.max(1);
    let top = rect.top() + LANE_PAD;
    let height = (rect.height() - LANE_PAD * 2.0).max(1.0);
    let active_ink = lane_color(lane);
    for step in 0..pattern.steps {
        let (offset_x, cell_w) = lane_cell_span(rect.width(), steps, step);
        let cell_rect = Rect::from_min_size(
            Point {
                x: rect.left() + offset_x,
                y: top,
            },
            cell_w,
            height,
        );
        let velocity = pattern.lanes[lane.index()].velocity[step];
        let flam = pattern.lanes[lane.index()].flam[step];
        let place = pattern.beat.place(step);
        let color = if velocity > 0.0 {
            let strength = 0.22 + 0.78 * velocity.clamp(0.0, 1.0);
            LANE_CELL.mix(active_ink, if audible { strength } else { strength * 0.35 })
        } else if place.pos == 0 {
            LANE_CELL_BAR
        } else if place.downbeat {
            LANE_CELL_BEAT
        } else {
            LANE_CELL
        };
        painter.fill(cell_rect, LANE_CELL_RADIUS, color);
        if velocity > 0.0 && flam > 0 {
            let parts = usize::from(flam.min(3)) + 1;
            let bar_w = (cell_w * 0.08).clamp(1.2, 2.2);
            let notch_inset = 6.0;
            let notch_h = (height - notch_inset * 2.0).max(1.0);
            for split in 1..parts {
                let x = cell_rect.left() + cell_w * (split as f32 / parts as f32) - bar_w * 0.5;
                let notch = Rect::from_min_size(
                    Point {
                        x,
                        y: cell_rect.top() + notch_inset,
                    },
                    bar_w,
                    notch_h,
                );
                painter.fill(notch, 0.5, LANE_WELL);
            }
        }
        if playhead == Some(step) {
            painter.highlight(cell_rect, LANE_CELL_RADIUS, LANE_PLAYHEAD);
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
        let mut ink = Ink::default();
        super::paint_waveform_contents(
            &mut ink,
            rect,
            &sample,
            &slices,
            &crate::excluded::Excluded::default(),
            &crate::locked::Locked::default(),
            &snapshot,
            None,
        );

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
        assert!((first.0.top() - super::WAVE_PAD).abs() < 0.01);
        assert!(first.0.left().abs() < 0.01);
        assert!((second.0.left() + second.0.width() - rect.width()).abs() < 0.01);

        let card_h = 112.0 - super::WAVE_PAD * 2.0;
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
        // Card 0 is unselected (Exclude); card 1 is selected on High (Unlock + Exclude).
        let icons: Vec<_> = ink.badges.iter().map(|badge| (badge.0, badge.2)).collect();
        assert_eq!(
            icons,
            vec![
                (0, crate::ui::BadgeIcon::Exclude),
                (1, crate::ui::BadgeIcon::Unlock),
                (1, crate::ui::BadgeIcon::Exclude),
            ]
        );
    }

    fn three_slices() -> (
        crate::ui::Rect,
        Vec<crate::features::SliceInfo>,
        crate::sample::SampleData,
    ) {
        let rect =
            crate::ui::Rect::from_min_size(crate::ui::Point { x: 0.0, y: 0.0 }, 300.0, 112.0);
        let slices = vec![slice_at(0, 100), slice_at(100, 200), slice_at(200, 300)];
        let peaks = vec![
            crate::sample::WaveformPeak {
                min: -0.5,
                max: 0.5
            };
            64
        ];
        (rect, slices, sample_with(300, peaks))
    }

    #[test]
    fn the_badge_toggles_and_the_card_previews() {
        let (rect, slices, sample) = three_slices();
        let snapshot = Snapshot::default();
        let excluded = crate::excluded::Excluded::default();
        let locked = crate::locked::Locked::default();
        let mut ink = Ink::default();
        super::paint_waveform_contents(
            &mut ink, rect, &sample, &slices, &excluded, &locked, &snapshot, None,
        );
        let (card, hit, _) = ink.badges[1];
        assert_eq!(card, 1);
        let on_badge = crate::ui::Point {
            x: hit.center().x,
            y: hit.center().y,
        };
        let clicked = super::paint_waveform_contents(
            &mut Ink::default(),
            rect,
            &sample,
            &slices,
            &excluded,
            &locked,
            &snapshot,
            Some(on_badge),
        );
        assert_eq!(clicked, Some(super::WaveClick::ToggleExclude(100)));
        let low_on_card = crate::ui::Point {
            x: hit.center().x,
            y: 100.0,
        };
        let clicked = super::paint_waveform_contents(
            &mut Ink::default(),
            rect,
            &sample,
            &slices,
            &excluded,
            &locked,
            &snapshot,
            Some(low_on_card),
        );
        assert_eq!(
            clicked,
            Some(super::WaveClick::Preview(crate::engine::Preview {
                start: 100,
                end: 200,
                norm_gain: 1.0,
            }))
        );
    }

    #[test]
    fn an_excluded_card_dims_and_offers_restore() {
        let (rect, slices, sample) = three_slices();
        let mut snapshot = Snapshot::default();
        // A stale pattern still names slice 1 on a lane. Exclusion wins.
        snapshot.pattern.lanes[crate::score::LANE_LOW].start = 100;
        snapshot.pattern.lanes[crate::score::LANE_LOW].end = 200;
        let excluded = crate::excluded::Excluded::from_persist("100");
        let locked = crate::locked::Locked::default();
        let mut ink = Ink::default();
        super::paint_waveform_contents(
            &mut ink, rect, &sample, &slices, &excluded, &locked, &snapshot, None,
        );
        assert_eq!(ink.fills[1].2, super::WAVE_CARD_OFF);
        assert_eq!(ink.badges[1].2, crate::ui::BadgeIcon::Restore);
        assert_eq!(ink.badges[0].2, crate::ui::BadgeIcon::Exclude);
        let middle = ink.fills[1].0;
        for (from, _, _, color) in &ink.lines {
            if from.x > middle.left() && from.x < middle.left() + middle.width() {
                assert_eq!(*color, super::WAVE_INK_OFF);
            }
        }
    }

    #[test]
    fn the_last_slice_in_the_pick_has_no_exclude_badge() {
        let (rect, slices, sample) = three_slices();
        let snapshot = Snapshot::default();
        let excluded = crate::excluded::Excluded::from_persist("0,100");
        let locked = crate::locked::Locked::default();
        let mut ink = Ink::default();
        super::paint_waveform_contents(
            &mut ink, rect, &sample, &slices, &excluded, &locked, &snapshot, None,
        );
        let icons: Vec<_> = ink.badges.iter().map(|badge| (badge.0, badge.2)).collect();
        assert_eq!(
            icons,
            vec![
                (0, crate::ui::BadgeIcon::Restore),
                (1, crate::ui::BadgeIcon::Restore),
            ]
        );
    }

    #[test]
    fn a_selected_slice_can_be_locked_and_unlocked() {
        let (rect, slices, sample) = three_slices();
        let mut snapshot = Snapshot::default();
        snapshot.pattern.lanes[crate::score::LANE_MID].start = 100;
        snapshot.pattern.lanes[crate::score::LANE_MID].end = 200;
        let excluded = crate::excluded::Excluded::default();
        let mut locked = crate::locked::Locked::default();

        let mut ink = Ink::default();
        super::paint_waveform_contents(
            &mut ink, rect, &sample, &slices, &excluded, &locked, &snapshot, None,
        );
        let lock_btn = ink
            .badges
            .iter()
            .find(|badge| badge.0 == 1 && badge.2 == crate::ui::BadgeIcon::Unlock)
            .expect("selected slice should offer an unlock/lock badge");
        let click_pt = lock_btn.1.center();

        let clicked = super::paint_waveform_contents(
            &mut Ink::default(),
            rect,
            &sample,
            &slices,
            &excluded,
            &locked,
            &snapshot,
            Some(click_pt),
        );
        let expected_slice = crate::locked::LockedSlice {
            start: 100,
            end: 200,
            norm_gain: 1.0,
        };
        assert_eq!(
            clicked,
            Some(super::WaveClick::ToggleLock(
                crate::score::Lane::Mid,
                expected_slice
            ))
        );

        locked.toggle(crate::score::Lane::Mid, expected_slice);
        let mut locked_ink = Ink::default();
        super::paint_waveform_contents(
            &mut locked_ink,
            rect,
            &sample,
            &slices,
            &excluded,
            &locked,
            &snapshot,
            None,
        );
        // Locked slice shows Lock badge and hides Exclude badge.
        let card1_badges: Vec<_> = locked_ink
            .badges
            .iter()
            .filter(|badge| badge.0 == 1)
            .map(|badge| badge.2)
            .collect();
        assert_eq!(card1_badges, vec![crate::ui::BadgeIcon::Lock]);
    }

    #[test]
    fn a_stroke_keeps_a_transient_between_grid_lines_and_its_polarity() {
        let (rect, _, mut sample) = three_slices();
        sample.peaks = vec![crate::sample::WaveformPeak { min: 0.0, max: 0.0 }; 300];
        // One loud, lopsided column that a single-column read would miss.
        sample.peaks[151] = crate::sample::WaveformPeak {
            min: -0.25,
            max: 1.0,
        };
        let wave = super::Wave {
            rect,
            sample: &sample,
            scale: 10.0,
            mid_y: 50.0,
        };
        let mut ink = Ink::default();
        wave.stroke(&mut ink, 150.0, 2.5, super::WAVE_INK);
        let (from, to, _, _) = ink.lines[0];
        assert!((from.y - 40.0).abs() < 1.0e-3, "top {}", from.y);
        assert!((to.y - 52.5).abs() < 1.0e-3, "bottom {}", to.y);

        let mut quiet = Ink::default();
        wave.stroke(&mut quiet, 20.0, 2.5, super::WAVE_INK);
        let (from, to, _, _) = quiet.lines[0];
        assert!((to.y - from.y - super::WAVE_MIN_STROKE).abs() < 1.0e-3);
    }

    #[test]
    fn lane_paints_a_recessed_well_and_rounded_step_cells() {
        let rect = crate::ui::Rect::from_min_size(
            crate::ui::Point { x: 0.0, y: 0.0 },
            1000.0,
            super::LANE_HEIGHT,
        );
        let mut pattern = crate::score::Pattern::default();
        pattern.lanes[crate::score::LANE_LOW].velocity[0] = 0.0;
        pattern.lanes[crate::score::LANE_LOW].velocity[4] = 0.0;
        pattern.lanes[crate::score::LANE_LOW].velocity[1] = 0.0;
        pattern.lanes[crate::score::LANE_LOW].velocity[2] = 1.0;
        pattern.lanes[crate::score::LANE_LOW].velocity[3] = 0.5;
        let mut ink = Ink::default();
        super::paint_lane(
            &mut ink,
            rect,
            &pattern,
            crate::score::Lane::Low,
            Some(2),
            true,
        );

        // 1 recessed well + `pattern.steps` step cells, plus 1 playhead highlight.
        assert_eq!(ink.fills.len(), 1 + pattern.steps);
        assert_eq!(ink.highlights.len(), 1);
        let well = &ink.fills[0];
        assert_eq!(well.1, super::LANE_WELL_RADIUS);
        assert_eq!(well.2, super::LANE_WELL);

        let bar_cell = &ink.fills[1];
        let off_cell = &ink.fills[2];
        let full_cell = &ink.fills[3];
        let half_cell = &ink.fills[4];
        let beat_cell = &ink.fills[5];
        assert_eq!(bar_cell.1, super::LANE_CELL_RADIUS);
        assert_eq!(bar_cell.2, super::LANE_CELL_BAR);
        assert_eq!(off_cell.2, super::LANE_CELL);
        assert_eq!(beat_cell.2, super::LANE_CELL_BEAT);
        assert_eq!(full_cell.2, super::lane_color(crate::score::Lane::Low));
        assert_ne!(half_cell.2, super::LANE_CELL);
        assert_ne!(half_cell.2, super::lane_color(crate::score::Lane::Low));
        assert!(bar_cell.0.left().abs() < 0.01);
        assert!((bar_cell.0.top() - super::LANE_PAD).abs() < 0.01);
        let last = &ink.fills[pattern.steps];
        assert!((last.0.left() + last.0.width() - rect.width()).abs() < 0.01);
        assert_eq!(ink.highlights[0].0, full_cell.0);
        assert_eq!(ink.highlights[0].1, super::LANE_CELL_RADIUS);
        assert_eq!(ink.highlights[0].2, super::LANE_PLAYHEAD);
    }

    fn slice_at(start: usize, end: usize) -> crate::features::SliceInfo {
        crate::features::SliceInfo {
            start,
            end,
            brightness: 0.0,
            punch: 0.0,
            norm_gain: 1.0,
            lufs: -14.0,
            rms: 0.0,
            transient: 0.5,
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
        highlights: Vec<(crate::ui::Rect, f32, crate::ui::Color)>,
        lines: Vec<(crate::ui::Point, crate::ui::Point, f32, crate::ui::Color)>,
        badges: Vec<(usize, crate::ui::Rect, crate::ui::BadgeIcon)>,
    }

    impl crate::ui::Painter for Ink {
        fn fill(&mut self, rect: crate::ui::Rect, radius: f32, color: crate::ui::Color) {
            self.fills.push((rect, radius, color));
        }

        fn highlight(&mut self, rect: crate::ui::Rect, radius: f32, color: crate::ui::Color) {
            self.highlights.push((rect, radius, color));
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

        fn badge(&mut self, card: usize, hit: crate::ui::Rect, icon: crate::ui::BadgeIcon) {
            self.badges.push((card, hit, icon));
        }
    }
}
