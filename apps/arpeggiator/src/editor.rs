//! Backend-agnostic editor for the MIDI arpeggiator.
//!
//! Draws through [`Surface`] so the layout, keyboard display, control deck,
//! and step strip stay completely decoupled from any UI library.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use nice_plug::context::gui::GuiContext;
use nice_plug::prelude::*;

use crate::engine::{
    ArpMode, MAX_OCTAVES, MAX_STEPS, StepKind, StepPattern, note_name,
};
use crate::params::{ArpeggiatorParams, set_bool, set_int};
use crate::profile;
use crate::session::{Shared, Snapshot, UiCommand};
use crate::ui::{Breadth, Button, Color, Icon, Painter, Point, Rect, Sense, Surface};

/// Interactive keyboard display range: 3 full octaves (C3 = 48 through C6 = 84).
pub(crate) const KEY_START: u8 = 48;
pub(crate) const KEY_END: u8 = 84;
pub(crate) const WHITE_KEYS: usize = 22;

pub(crate) const KEYS_HEIGHT: f32 = 108.0;
pub(crate) const KEYS_PAD: f32 = 6.0;
pub(crate) const KEY_RADIUS: f32 = 4.0;

pub(crate) const STEP_LANE_HEIGHT: f32 = 34.0;
pub(crate) const LANE_PAD: f32 = 3.0;
pub(crate) const LANE_WELL_RADIUS: f32 = 6.0;
pub(crate) const LANE_CELL_RADIUS: f32 = 3.5;
const LANE_GAP_FRAC: f32 = 0.004;

pub(crate) const KEYS_WELL: Color = Color::rgb(76, 133, 131);
const WHITE_KEY_IDLE: Color = Color::rgb(112, 178, 176);
const WHITE_KEY_HELD: Color = Color::rgb(25, 51, 50);
const WHITE_KEY_LABEL: Color = Color::rgb(28, 62, 60);
const WHITE_KEY_LABEL_HELD: Color = Color::rgb(150, 214, 210);
const BLACK_KEY_IDLE: Color = Color::rgb(28, 56, 55);
const BLACK_KEY_HELD: Color = Color::rgb(131, 196, 197);

pub(crate) const KEY_ACTIVE_HIGHLIGHT: Color = Color::rgba(232, 250, 248, 155);
pub(crate) const LANE_PLAYHEAD: Color = Color::rgba(255, 255, 255, 76);

pub(crate) const LANE_WELL: Color = Color::rgb(23, 25, 24);
const LANE_CELL: Color = Color::rgb(36, 40, 39);
const LANE_CELL_BEAT: Color = Color::rgb(46, 53, 52);
const STEP_NORMAL: Color = Color::rgb(112, 212, 196);
const STEP_ACCENT: Color = Color::rgb(228, 184, 128);
const STEP_TIE: Color = Color::rgb(122, 186, 224);
const STEP_TAG_COLOR: Color = Color::rgb(112, 212, 196);

pub struct ArpEditor {
    gui: Option<GuiContext>,
    repaint: Option<crate::ui::Repaint>,
    params: Arc<ArpeggiatorParams>,
    shared: Shared,
    cmd_tx: rtrb::Producer<UiCommand>,
    snapshot: triple_buffer::Output<Snapshot>,
    pattern: StepPattern,
    pattern_src: String,
    profile_seeded: bool,
}

impl ArpEditor {
    pub(crate) fn new(
        params: Arc<ArpeggiatorParams>,
        shared: Shared,
        cmd_tx: rtrb::Producer<UiCommand>,
        snapshot: triple_buffer::Output<Snapshot>,
    ) -> Self {
        Self {
            gui: None,
            repaint: None,
            params,
            shared,
            cmd_tx,
            snapshot,
            pattern: StepPattern::default(),
            pattern_src: String::new(),
            profile_seeded: false,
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

    pub(crate) fn shared(&self) -> Shared {
        self.shared.clone()
    }

    pub(crate) fn toggle_standalone_play(&mut self) -> bool {
        if !self.shared.standalone.load(Ordering::Relaxed) {
            return false;
        }
        let Some(gui) = self.gui.as_ref() else {
            return false;
        };
        let setter = gui.param_setter();
        let enabled = self.params.enabled.value();
        set_bool(&setter, &self.params.enabled, !enabled);
        true
    }

    fn sync_pattern(&mut self) {
        let Some(guard) = self.params.step_pattern.try_lock() else {
            return;
        };
        if *guard == self.pattern_src {
            return;
        }
        self.pattern_src.clone_from(&guard);
        drop(guard);
        self.pattern = StepPattern::from_persist(&self.pattern_src);
    }

    fn store_pattern(&mut self) {
        let text = self.pattern.to_persist();
        *self.params.step_pattern.lock() = text.clone();
        self.pattern_src = text;
    }

    fn maybe_seed_profile_chord(&mut self) {
        if self.profile_seeded {
            return;
        }
        self.profile_seeded = true;
        if profile::auto_play() {
            // Seed a C-major-7 chord so steady-state CPU & 8 Hz overlay can be benchmarked.
            for key in [60u8, 64, 67, 71] {
                let _ = self.cmd_tx.push(UiCommand::PressKey(key));
            }
        }
    }

    pub(crate) fn prepare(&mut self) {
        self.maybe_seed_profile_chord();
        if self.shared.take_space_toggle() {
            self.toggle_standalone_play();
        }
        self.sync_pattern();
    }

    /// Fingerprint of structural UI state. Live step and sounding output note
    /// are excluded so steady arpeggiation never rebuilds the widget tree.
    pub(crate) fn chrome_key(&mut self) -> u64 {
        let mut hash = self.params.fingerprint();
        hash = mix(hash, self.shared.standalone.load(Ordering::Relaxed) as u64);
        hash = mix_str(hash, &self.pattern_src);
        let snapshot = *self.snapshot.read();
        hash = mix(hash, snapshot.clock.host_playing as u64);
        hash = mix(hash, snapshot.clock.host_tempo as u64);
        hash = mix(hash, snapshot.clock.bpm_tenth() as u64);
        hash = mix(hash, snapshot.held_low);
        hash = mix(hash, snapshot.held_high);
        hash = mix(hash, snapshot.has_clearable as u64);
        hash
    }

    pub(crate) fn paint_toolbar(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        let snapshot = *self.snapshot.read();
        let enabled = self.params.enabled.value();
        let latch = self.params.latch.value();
        let chord_text = format_held_chord(snapshot.held_low, snapshot.held_high);

        let mut do_toggle_active = false;
        let mut do_toggle_latch = false;
        let mut do_clear = false;
        let mut do_reset = false;

        ui.header_split(
            |ui| {
                let power_icon = if enabled { Icon::Stop } else { Icon::Play };
                let power_hint = if enabled {
                    "Active — Click to bypass the arpeggiator and pass MIDI straight through"
                } else {
                    "Bypassed — Click to enable the arpeggiator"
                };
                ui.hint(power_hint);
                if ui.button(Button::round_icon(power_icon).active(enabled)) {
                    do_toggle_active = true;
                }

                let latch_icon = if latch { Icon::Latch } else { Icon::Unlatch };
                ui.hint("Latch — Keep arpeggiating after keys are released; a new chord replaces the old one");
                if ui.button(Button::rect_icon_text(latch_icon, "Latch").active(latch)) {
                    do_toggle_latch = true;
                }

                ui.hint("Clear — Release all latched and clicked keyboard notes immediately");
                if ui.button(Button::rect_icon(Icon::Clear).enabled(snapshot.has_clearable)) {
                    do_clear = true;
                }

                ui.chord_title("CHORD", &chord_text);
                ui.note_badge();
            },
            |ui| {
                ui.hint("Reset — Restore all arpeggiator parameters and steps to defaults");
                if ui.dark_button(Button::rect_icon_text(Icon::Reset, "Reset")) {
                    do_reset = true;
                }
                ui.brand_right();
            },
        );

        if do_toggle_active {
            set_bool(setter, &self.params.enabled, !enabled);
        }
        if do_toggle_latch {
            set_bool(setter, &self.params.latch, !latch);
        }
        if do_clear {
            let _ = self.cmd_tx.push(UiCommand::ClearHeld);
            ui.request_repaint();
        }
        if do_reset {
            self.params.reset_defaults(setter);
            self.pattern = StepPattern::default();
            self.store_pattern();
            let _ = self.cmd_tx.push(UiCommand::ClearHeld);
            ui.request_repaint();
        }
    }

    pub(crate) fn paint_keyboard_section(&mut self, ui: &mut impl Surface) {
        let snapshot = *self.snapshot.read();
        let mut clicked_key = None;

        ui.animate_keys();
        ui.hint("Keyboard — Click keys to toggle held chord notes for instant auditioning");
        ui.canvas(
            Breadth::Fill,
            KEYS_HEIGHT,
            Sense::Click,
            |rect, painter, click| {
                if let Some(pointer) = click {
                    clicked_key = key_at_point(pointer.x, pointer.y, rect.width(), rect.height());
                }
                paint_keyboard(painter, rect, &snapshot);
            },
        );

        if let Some(key) = clicked_key {
            let _ = self.cmd_tx.push(UiCommand::ToggleKey(key));
            ui.request_repaint();
        }
    }

    pub(crate) fn paint_controls(&mut self, ui: &mut impl Surface, setter: &ParamSetter<'_>) {
        let snapshot = *self.snapshot.read();
        let params = &self.params;

        let mode_idx = params.mode.value();
        let mode_label = ArpMode::from_index(mode_idx).label();
        let steps_val = params.steps.value().clamp(1, MAX_STEPS as i32);
        let steps_text = steps_val.to_string();
        let octaves_val = params.octaves.value().clamp(1, MAX_OCTAVES as i32);
        let octaves_idx = (octaves_val - 1) as usize;
        let retrigger = params.retrigger.value();
        let vel_fixed = params.velocity_fixed.value();
        let timing_meta = if snapshot.clock.host_tempo {
            "HOST"
        } else {
            ""
        };

        let mut mode_step = 0i32;
        let mut steps_step = 0i32;
        let mut octaves_click = None;
        let mut retrig_toggle = None;
        let mut vel_mode_toggle = None;

        ui.deck_row(|ui| {
            ui.deck_section_with_header(
                4,
                "PATTERN",
                |ui| {
                    ui.hint("Retrigger — Note restarts the pattern on each new chord; Free stays locked to the grid");
                    retrig_toggle = ui.switch(retrigger, "Free", "Note");
                },
                |ui| {
                    ui.col(|ui| {
                        ui.knob_row(|ui| {
                            ui.hint("Mode — Arpeggio note playback direction (Up, Down, Up/Dn, Order, Rand)");
                            mode_step = ui.stepper(
                                "Mode",
                                mode_label,
                                mode_idx > 0,
                                mode_idx < ArpMode::COUNT - 1,
                            );
                            ui.hint("Steps — Length of the rhythmic step pattern (1–16 steps)");
                            steps_step = ui.stepper(
                                "Steps",
                                &steps_text,
                                steps_val > 1,
                                steps_val < MAX_STEPS as i32,
                            );
                        });
                        ui.knob_row(|ui| {
                            ui.hint("Octaves — Number of octaves the arpeggio spans (1–4)");
                            octaves_click =
                                ui.segmented("Octaves", &["1", "2", "3", "4"], octaves_idx);
                        });
                    });
                },
            );

            ui.deck_section(4, "TIMING", timing_meta, |ui| {
                ui.col(|ui| {
                    ui.knob_row(|ui| {
                        ui.hint("Rate — Tempo-synced note division (1/4 to 1/32, including dotted & triplets)");
                        ui.param_knob("Rate", &params.rate, setter);
                        ui.hint("Swing — Delay off-beat steps for a shuffled groove");
                        ui.param_knob("Swing", &params.swing, setter);
                    });
                    ui.knob_row(|ui| {
                        if snapshot.clock.host_tempo {
                            let bpm = snapshot.clock.bpm;
                            let fraction = params.tempo.preview_normalized(bpm);
                            let readout = format_bpm(bpm);
                            ui.hint("BPM — Tempo is synced to your host DAW");
                            ui.disabled_knob("BPM", fraction, &readout);
                        } else {
                            ui.hint("BPM — Internal tempo used when standalone or unsynced");
                            ui.param_knob("BPM", &params.tempo, setter);
                        }
                        ui.hint("Gate — Note length as a percentage of each step");
                        ui.param_knob("Gate", &params.gate, setter);
                    });
                });
            });

            ui.deck_section_with_header(
                3,
                "NOTE",
                |ui| {
                    ui.hint("Velocity Mode — In scales incoming MIDI velocity; Fix outputs a constant velocity");
                    vel_mode_toggle = ui.switch(vel_fixed, "In", "Fix");
                },
                |ui| {
                    ui.fader_row(|ui| {
                        ui.hint("Transpose — Shift output notes by -12 to +12 semitones");
                        ui.param_fader("Trans", &params.transpose, true, setter);
                        ui.hint("Velocity — Scale incoming velocity (In) or set output velocity (Fix)");
                        ui.param_fader("Vel", &params.velocity, false, setter);
                        ui.hint("Accent — Velocity boost applied on accented steps");
                        ui.param_fader("Acc", &params.accent, false, setter);
                    });
                },
            );
        });

        if mode_step != 0 {
            let next = (mode_idx + mode_step).clamp(0, ArpMode::COUNT - 1);
            set_int(setter, &params.mode, next);
        }
        if steps_step != 0 {
            let next = (steps_val + steps_step).clamp(1, MAX_STEPS as i32);
            set_int(setter, &params.steps, next);
        }
        if let Some(idx) = octaves_click {
            let next = (idx as i32 + 1).clamp(1, MAX_OCTAVES as i32);
            set_int(setter, &params.octaves, next);
        }
        if let Some(next) = retrig_toggle {
            set_bool(setter, &params.retrigger, next);
        }
        if let Some(next) = vel_mode_toggle {
            set_bool(setter, &params.velocity_fixed, next);
        }
    }

    pub(crate) fn paint_step_dock(&mut self, ui: &mut impl Surface) {
        let steps = self.params.steps.value().clamp(1, MAX_STEPS as i32) as usize;
        let is_default = self.pattern.is_default();
        let shift = ui.shift_held();
        let mut changed = false;
        let mut reset_steps = false;

        ui.row(|ui| {
            ui.lane_tag(STEP_TAG_COLOR, "STEPS", |ui| {
                ui.hint("Reset Steps — Set all steps back to normal triggers");
                if ui.dark_button(Button::small_rect("Rst").enabled(!is_default)) {
                    reset_steps = true;
                }
            });
            ui.animate_steps(steps as u16);
            ui.hint("Click step: Normal / Accent / Rest  ·  Shift+Click: Tie");
            ui.canvas(
                Breadth::Fill,
                STEP_LANE_HEIGHT,
                Sense::Click,
                |rect, painter, click| {
                    if let Some(pointer) = click
                        && steps > 0
                    {
                        let idx = step_index(pointer.x, rect, steps);
                        let current = self.pattern.steps[idx];
                        self.pattern.steps[idx] = if shift {
                            current.toggle_tie()
                        } else {
                            current.next_click()
                        };
                        changed = true;
                    }
                    paint_step_lane(painter, rect, &self.pattern, steps);
                },
            );
        });

        if reset_steps {
            self.pattern = StepPattern::default();
            changed = true;
        }
        if changed {
            self.store_pattern();
        }
    }

    pub(crate) fn paint_footer(&mut self, ui: &mut impl Surface) {
        let snapshot = *self.snapshot.read();
        let mode_label = ArpMode::from_index(self.params.mode.value()).label();
        let rate_label = crate::engine::Rate::from_index(self.params.rate.value()).label();
        let octaves = self.params.octaves.value().clamp(1, MAX_OCTAVES as i32);

        let left = if !self.params.enabled.value() {
            "Bypassed (MIDI thru)".to_string()
        } else if snapshot.held_count == 0 {
            "Click keys or play MIDI".to_string()
        } else {
            let noun = if snapshot.held_count == 1 {
                "note"
            } else {
                "notes"
            };
            format!("{} {noun}  ·  {mode_label}  ·  {octaves} oct", snapshot.held_count)
        };

        let bpm_str = if snapshot.clock.host_tempo {
            format!("{}  ·  HOST", format_bpm(snapshot.clock.bpm))
        } else {
            format_bpm(snapshot.clock.bpm)
        };
        let center = format!("{rate_label}  ·  {bpm_str}");
        let right = "Click step: accent/rest  ·  Shift: tie";
        ui.footer(&left, &center, right);
    }
}

fn format_bpm(bpm: f32) -> String {
    let rounded = bpm.round();
    if (bpm - rounded).abs() < 0.05 {
        format!("{:.0} BPM", rounded)
    } else {
        format!("{bpm:.1} BPM")
    }
}

fn format_held_chord(low: u64, high: u64) -> String {
    if low == 0 && high == 0 {
        return "Play MIDI notes or click keys".to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    for key in 0u8..128 {
        let held = if key < 64 {
            (low & (1u64 << key)) != 0
        } else {
            (high & (1u64 << (key - 64))) != 0
        };
        if held {
            parts.push(note_name(key));
            if parts.len() >= 8 {
                parts.push("...".to_string());
                break;
            }
        }
    }
    parts.join("  ")
}

pub(crate) const fn is_black_key(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

/// White-key slot index (`0..WHITE_KEYS`) for white keys in `KEY_START..=KEY_END`.
fn white_index(key: u8) -> Option<usize> {
    if !(KEY_START..=KEY_END).contains(&key) || is_black_key(key) {
        return None;
    }
    let mut count = 0usize;
    for k in KEY_START..key {
        if !is_black_key(k) {
            count += 1;
        }
    }
    Some(count)
}

/// Geometry `(x, y, w, h)` of key `key` inside a keyboard area of `(width, height)`.
///
/// Shared between [`paint_keyboard`] (virtual coordinates) and the Core Animation
/// overlay (point coordinates) so the live key highlight aligns pixel-perfectly.
pub(crate) fn key_rect(key: u8, width: f32, height: f32) -> Option<(f32, f32, f32, f32)> {
    if !(KEY_START..=KEY_END).contains(&key) || width < 1.0 || height < 1.0 {
        return None;
    }
    let inner_top = KEYS_PAD;
    let inner_h = (height - KEYS_PAD * 2.0).max(1.0);
    let slot_w = width / WHITE_KEYS as f32;
    let gap = (slot_w * 0.08).clamp(1.2, 3.0);

    if !is_black_key(key) {
        let idx = white_index(key)?;
        let x = idx as f32 * slot_w + gap * 0.5;
        let w = (slot_w - gap).max(1.0);
        Some((x, inner_top, w, inner_h))
    } else {
        // Black key sits straddling the boundary after the white key directly below it.
        let prev_white = white_index(key - 1)?;
        let black_w = (slot_w * 0.64).max(2.0);
        let black_h = inner_h * 0.60;
        let boundary = (prev_white + 1) as f32 * slot_w;
        Some((boundary - black_w * 0.5, inner_top, black_w, black_h))
    }
}

fn key_at_point(x: f32, y: f32, width: f32, height: f32) -> Option<u8> {
    // Check black keys first because they overlap white keys vertically.
    for key in KEY_START..=KEY_END {
        if !is_black_key(key) {
            continue;
        }
        if let Some((kx, ky, kw, kh)) = key_rect(key, width, height)
            && x >= kx
            && x <= kx + kw
            && y >= ky
            && y <= ky + kh
        {
            return Some(key);
        }
    }
    for key in KEY_START..=KEY_END {
        if is_black_key(key) {
            continue;
        }
        if let Some((kx, ky, kw, kh)) = key_rect(key, width, height)
            && x >= kx
            && x <= kx + kw
            && y >= ky
            && y <= ky + kh
        {
            return Some(key);
        }
    }
    None
}

fn paint_keyboard(painter: &mut impl Painter, rect: Rect, snapshot: &Snapshot) {
    painter.fill(rect, 0.0, KEYS_WELL);

    // 1. White keys first.
    for key in KEY_START..=KEY_END {
        if is_black_key(key) {
            continue;
        }
        let Some((x, y, w, h)) = key_rect(key, rect.width(), rect.height()) else {
            continue;
        };
        let held = snapshot.is_key_held(key);
        let fill = if held { WHITE_KEY_HELD } else { WHITE_KEY_IDLE };
        painter.fill(
            Rect::from_min_size(Point { x, y }, w, h),
            KEY_RADIUS,
            fill,
        );
        if key % 12 == 0 {
            let label = note_name(key);
            let label_color = if held {
                WHITE_KEY_LABEL_HELD
            } else {
                WHITE_KEY_LABEL
            };
            painter.text_centered(
                Point {
                    x: x + w * 0.5,
                    y: y + h - 12.0,
                },
                &label,
                9.5,
                label_color,
            );
        }
    }

    // 2. Black keys layered on top.
    for key in KEY_START..=KEY_END {
        if !is_black_key(key) {
            continue;
        }
        let Some((x, y, w, h)) = key_rect(key, rect.width(), rect.height()) else {
            continue;
        };
        let held = snapshot.is_key_held(key);
        let fill = if held { BLACK_KEY_HELD } else { BLACK_KEY_IDLE };
        painter.fill(
            Rect::from_min_size(Point { x, y }, w, h),
            KEY_RADIUS * 0.75,
            fill,
        );
    }
}

/// Horizontal span `(x, width)` of step `step` inside a lane of `steps` cells.
/// Shared by [`paint_step_lane`] and the Core Animation playhead overlay.
pub(crate) fn lane_cell_span(track_width: f32, steps: usize, step: usize) -> (f32, f32) {
    let steps = steps.max(1);
    let gap = track_width * LANE_GAP_FRAC;
    let cell_w = ((track_width - gap * steps.saturating_sub(1) as f32) / steps as f32).max(1.0);
    let x = step as f32 * (cell_w + gap);
    (x, cell_w)
}

fn step_index(x: f32, rect: Rect, steps: usize) -> usize {
    let frac = ((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 0.9999);
    ((frac * steps as f32) as usize).min(steps.saturating_sub(1))
}

fn paint_step_lane(painter: &mut impl Painter, rect: Rect, pattern: &StepPattern, steps: usize) {
    painter.fill(rect, LANE_WELL_RADIUS, LANE_WELL);
    let top = rect.top() + LANE_PAD;
    let cell_h = (rect.height() - LANE_PAD * 2.0).max(1.0);

    for step in 0..steps {
        let (x, w) = lane_cell_span(rect.width(), steps, step);
        let base_color = if step % 4 == 0 {
            LANE_CELL_BEAT
        } else {
            LANE_CELL
        };
        painter.fill(
            Rect::from_min_size(Point { x, y: top }, w, cell_h),
            LANE_CELL_RADIUS,
            base_color,
        );

        match pattern.steps[step] {
            StepKind::Rest => {}
            StepKind::Normal => {
                let bar_h = (cell_h * 0.62).max(4.0);
                let bar_y = top + cell_h - bar_h;
                painter.fill(
                    Rect::from_min_size(Point { x, y: bar_y }, w, bar_h),
                    LANE_CELL_RADIUS,
                    STEP_NORMAL,
                );
            }
            StepKind::Accent => {
                painter.fill(
                    Rect::from_min_size(Point { x, y: top }, w, cell_h),
                    LANE_CELL_RADIUS,
                    STEP_ACCENT,
                );
            }
            StepKind::Tie => {
                let bar_h = (cell_h * 0.34).max(4.0);
                let bar_y = top + (cell_h - bar_h) * 0.5;
                painter.fill(
                    Rect::from_min_size(Point { x, y: bar_y }, w, bar_h),
                    LANE_CELL_RADIUS * 0.7,
                    STEP_TIE,
                );
            }
        }
    }
}

fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}

fn mix_str(mut hash: u64, text: &str) -> u64 {
    hash = mix(hash, text.len() as u64);
    for b in text.bytes() {
        hash = mix(hash, b as u64);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_hit_testing_prefers_black_keys_over_white_keys() {
        let (bx, by, bw, bh) = key_rect(61, 1000.0, KEYS_HEIGHT).expect("C#4 rect");
        let hit = key_at_point(bx + bw * 0.5, by + bh * 0.5, 1000.0, KEYS_HEIGHT);
        assert_eq!(hit, Some(61));

        // Clicking the lower portion of C4 (below black key) hits C4.
        let (wx, wy, ww, wh) = key_rect(60, 1000.0, KEYS_HEIGHT).expect("C4 rect");
        let hit_white = key_at_point(wx + ww * 0.5, wy + wh * 0.85, 1000.0, KEYS_HEIGHT);
        assert_eq!(hit_white, Some(60));
    }

    #[test]
    fn held_chord_formatter_lists_notes_in_pitch_order() {
        let low = (1u64 << 60) | (1u64 << 48);
        let high = 1u64 << (67 - 64);
        assert_eq!(format_held_chord(low, high), "C3  C4  G4");
        assert_eq!(format_held_chord(0, 0), "Play MIDI notes or click keys");
    }
}
