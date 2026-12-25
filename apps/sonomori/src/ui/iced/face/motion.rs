//! Playhead and meter, plus the Sonomori [`OverlaySource`] adapter.
//!
//! `draw` reads the audio thread's atomics and records where those marks sit.
//! Once the Core Animation overlay is up, it moves the playheads at 8 Hz and the
//! meter at 60 Hz, and this canvas does not ask for another present. Before that (or on non-macOS), a slow
//! redraw keeps the marks visible.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Rectangle, Renderer, Theme};
use ui::core::overlay::{self, OverlaySource, OverlayTick};
use ui::core::scene::{self, HAlign, VAlign};

use crate::editor::{
    LANE_CELL_RADIUS, LANE_PAD, LANE_PLAYHEAD, lane_cell_span, lane_color,
};
use crate::score::{LANES, Lane};
use crate::session::{LanePlayhead, METER_ACTIVE, Shared};
use crate::ui::Color;

use super::{METER_TEXT, Message, ui_color};

const METER_TRACK: Color = Color::rgb(85, 137, 137);
const METER_FILL: Color = Color::rgb(21, 43, 42);
const METER_INK: Color = Color::rgb(223, 240, 243);

/// The number on the meter changes at most this often, and shows the loudest level since.
const LABEL_HOLD: Duration = Duration::from_millis(200);

/// Sample position is below this when the lane is silent.
const SILENT: f32 = 0.0;

/// Layout bounds slots reported to `ui::core::overlay::note_bounds`.
const SLOT_WAVE: u32 = 1;
const SLOT_METER: u32 = 2;
const SLOT_LANE_BASE: u32 = 100;

/// Overlay layer IDs passed to `OverlayTick` methods.
const LAYER_WAVE_BASE: u32 = 10;
const LAYER_LANE_BASE: u32 = 100;
const LAYER_METER_BAR: u32 = 200;
const LAYER_METER_LABEL: u32 = 201;

/// Latest step count per lane, written during iced draw and read by the 8 Hz
/// Core Animation overlay tick.
static LANE_STEPS: [AtomicU16; LANES] = [const { AtomicU16::new(16) }; LANES];

/// Sonomori's [`OverlaySource`] driving wave playheads, stepped lane cells,
/// meter bar, and throttled dB readout on `ui::core::overlay`.
pub(super) struct SonomoriOverlay {
    shared: Shared,
    cursor_hit: [u32; LANES],
    loudest: Loudest,
    cached_tenth: i16,
    cached_label: String,
}

/// Holds a level for [`LABEL_HOLD`] unless a higher one comes.
#[derive(Default)]
struct Loudest {
    level: f32,
    since: Option<Instant>,
}

impl Loudest {
    fn of(&mut self, level: f32, now: Instant) -> f32 {
        let held = self.since.is_some_and(|since| now.duration_since(since) < LABEL_HOLD);
        if !held || level >= self.level {
            self.level = level;
            self.since = Some(now);
        }
        self.level
    }
}

fn meter_db(level: f32) -> f32 {
    if level > 1.0e-8 { 20.0 * level.log10() } else { -80.0 }
}

impl SonomoriOverlay {
    pub(super) fn new(shared: Shared) -> Self {
        Self {
            shared,
            cursor_hit: [0; LANES],
            loudest: Loudest::default(),
            cached_tenth: i16::MAX,
            cached_label: String::with_capacity(16),
        }
    }

    fn layout_waves(&mut self, ctx: &mut OverlayTick<'_>, playing: bool) {
        let bounds = ctx.bounds(SLOT_WAVE);
        for index in 0..LANES {
            let layer_id = LAYER_WAVE_BASE + index as u32;
            let playhead =
                LanePlayhead::unpack(self.shared.lanes[index].load(Ordering::Relaxed));
            let frames = bounds.and_then(|b| {
                if !playing || b.width < 1.0 {
                    return None;
                }
                let head = playhead?;
                if head.pos < 0.0 || head.start < 0.0 {
                    return None;
                }
                let x = b.x + head.pos.clamp(0.0, 0.999) * b.width;
                let start_x = b.x + head.start.clamp(0.0, 0.999) * b.width;
                let frame = Rectangle {
                    x: x - 1.0,
                    y: b.y,
                    width: 2.0,
                    height: b.height,
                };
                let start_frame = Rectangle {
                    x: start_x - 1.0,
                    y: b.y,
                    width: 2.0,
                    height: b.height,
                };
                Some((head.hit_id, start_frame, frame))
            });
            if let Some((hit_id, start_frame, frame)) = frames {
                let color = ui_color(lane_color(Lane::ALL[index]));
                let prev_hit = self.cursor_hit[index];
                let same_hit = prev_hit == hit_id;
                let is_new_hit = !same_hit
                    && (prev_hit == 0 || hit_id.wrapping_sub(prev_hit) < u32::MAX / 2);
                if same_hit {
                    ctx.glide_line(layer_id, frame, color, false);
                } else if is_new_hit {
                    ctx.glide_line_from(layer_id, start_frame, frame, color);
                } else {
                    ctx.glide_line(layer_id, frame, color, true);
                }
                self.cursor_hit[index] = hit_id;
            } else {
                ctx.hide(layer_id);
                self.cursor_hit[index] = 0;
            }
        }
    }

    fn layout_lanes(&mut self, ctx: &mut OverlayTick<'_>, playing: bool) {
        let cursor = f32::from_bits(self.shared.cursor.load(Ordering::Relaxed));
        let color = ui_color(LANE_PLAYHEAD);
        for index in 0..LANES {
            let layer_id = LAYER_LANE_BASE + index as u32;
            let bounds = ctx.bounds(SLOT_LANE_BASE + index as u32);
            let steps = LANE_STEPS[index].load(Ordering::Relaxed).max(1);
            if playing
                && cursor >= SILENT
                && let Some(bounds) = bounds
                && bounds.width >= 1.0
            {
                let steps_f = steps as f32;
                let clamped = cursor.clamp(0.0, steps_f - 0.001);
                let step = (clamped.floor() as usize).min(steps as usize - 1);
                let (cell_x, cell_w) = lane_cell_span(bounds.width, steps as usize, step);
                let rect = Rectangle {
                    x: bounds.x + cell_x,
                    y: bounds.y + LANE_PAD,
                    width: cell_w,
                    height: (bounds.height - LANE_PAD * 2.0).max(1.0),
                };
                ctx.step_cell(layer_id, rect, LANE_CELL_RADIUS, color);
            } else {
                ctx.hide(layer_id);
            }
        }
    }

    fn layout_meter(&mut self, ctx: &mut OverlayTick<'_>, meter: f32) {
        let Some(bounds) = ctx.bounds(SLOT_METER) else {
            ctx.hide(LAYER_METER_BAR);
            ctx.hide(LAYER_METER_LABEL);
            return;
        };
        let loudest = self.loudest.of(meter, Instant::now());
        let tenth = (meter_db(loudest) * 10.0).round() as i16;
        let fraction = ((meter_db(meter) + 60.0) / 60.0).clamp(0.0, 1.0);
        let bar_w = fraction * bounds.width;
        if bar_w < 0.5 {
            ctx.hide(LAYER_METER_BAR);
        } else {
            let bar_rect = Rectangle {
                x: bounds.x,
                y: bounds.y,
                width: bar_w,
                height: bounds.height,
            };
            ctx.bar(LAYER_METER_BAR, bar_rect, 3.0, ui_color(METER_FILL));
        }
        let text_h = METER_TEXT;
        let text_y = bounds.y + (bounds.height - text_h) * 0.5;
        let label_rect = Rectangle {
            x: bounds.x,
            y: text_y,
            width: bounds.width,
            height: text_h,
        };
        if self.cached_tenth != tenth {
            self.cached_tenth = tenth;
            self.cached_label.clear();
            let _ = write!(self.cached_label, "{:.1} dB", tenth as f32 / 10.0);
        }
        ctx.label(
            LAYER_METER_LABEL,
            label_rect,
            tenth as i32,
            &self.cached_label,
            ui_color(METER_INK),
            METER_TEXT,
        );
    }
}

impl OverlaySource for SonomoriOverlay {
    fn tick(&mut self, ctx: &mut OverlayTick<'_>) {
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let meter = self.shared.meter.load(Ordering::Relaxed);
        let hot = playing || meter >= METER_ACTIVE;
        ctx.set_active(hot);
        ctx.set_live(hot);
        if !hot {
            self.cursor_hit = [0; LANES];
            return;
        }
        self.layout_waves(ctx, playing);
        self.layout_lanes(ctx, playing);
    }

    fn tick_live(&mut self, ctx: &mut OverlayTick<'_>) {
        self.layout_meter(ctx, self.shared.meter.load(Ordering::Relaxed));
    }
}

pub(super) enum Live {
    Wave {
        shared: Shared,
        frames: u32,
    },
    Lane {
        shared: Shared,
        steps: u16,
        index: u8,
    },
}

pub(super) fn record(bounds: Rectangle, live: &Live) {
    match live {
        Live::Wave { shared, frames } => {
            overlay::note_bounds(SLOT_WAVE, bounds);
            if !overlay::ready() {
                record_wave(bounds, shared, *frames);
            }
        }
        Live::Lane {
            shared,
            steps,
            index,
        } => {
            let idx = *index as usize;
            if idx < LANES {
                LANE_STEPS[idx].store(*steps, Ordering::Relaxed);
                overlay::note_bounds(SLOT_LANE_BASE + idx as u32, bounds);
            }
            if !overlay::ready() {
                record_lane(bounds, shared, *steps);
            }
        }
    }
}

fn record_wave(bounds: Rectangle, shared: &Shared, frames: u32) {
    if !shared.playing.load(Ordering::Relaxed) || frames == 0 || bounds.width < 1.0 {
        return;
    }
    for (index, slot) in shared.lanes.iter().enumerate() {
        let Some(head) = LanePlayhead::unpack(slot.load(Ordering::Relaxed)) else {
            continue;
        };
        let x = bounds.x + head.pos.clamp(0.0, 0.999) * bounds.width;
        scene::live_quad(
            x - 1.0,
            bounds.y,
            2.0,
            bounds.height,
            0.0,
            ui_color(lane_color(Lane::ALL[index])),
        );
    }
}

fn record_lane(bounds: Rectangle, shared: &Shared, steps: u16) {
    if !shared.playing.load(Ordering::Relaxed) || bounds.width < 1.0 {
        return;
    }
    let steps = steps.max(1);
    let cursor = f32::from_bits(shared.cursor.load(Ordering::Relaxed));
    if cursor < SILENT {
        return;
    }
    let steps_f = steps as f32;
    let cursor = cursor.clamp(0.0, steps_f - 0.001);
    let step = (cursor.floor() as usize).min(steps as usize - 1);
    let (cell_x, cell_w) = lane_cell_span(bounds.width, steps as usize, step);
    // The playhead is the lit cell. A line traveling the row is not drawn.
    scene::live_quad(
        bounds.x + cell_x,
        bounds.y + LANE_PAD,
        cell_w,
        (bounds.height - LANE_PAD * 2.0).max(1.0),
        LANE_CELL_RADIUS,
        ui_color(LANE_PLAYHEAD),
    );
}

pub(super) struct Meter {
    pub(super) shared: Shared,
}

pub(super) struct MeterState {
    tenth: Cell<i16>,
    label: RefCell<String>,
}

impl Default for MeterState {
    fn default() -> Self {
        Self {
            tenth: Cell::new(i16::MAX),
            label: RefCell::new(String::new()),
        }
    }
}

impl canvas::Program<Message, Theme, Renderer> for Meter {
    type State = MeterState;

    fn update(
        &self,
        _state: &mut MeterState,
        event: &iced::Event,
        _bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        // A mouse event must not ask for a frame. Capture would otherwise
        // fight the loop, and a still editor would keep presenting.
        let iced::Event::Window(iced::window::Event::RedrawRequested(_)) = event else {
            return None;
        };
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let meter = self.shared.meter.load(Ordering::Relaxed);
        if !(playing || meter >= METER_ACTIVE) || overlay::ready() {
            return None;
        }
        // The overlay is not up yet. A full present at 60 Hz is the cost we
        // are leaving, so this fallback is only a few times a second.
        Some(canvas::Action::request_redraw_at(
            Instant::now() + Duration::from_millis(50),
        ))
    }

    fn draw(
        &self,
        state: &MeterState,
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        overlay::note_bounds(SLOT_METER, bounds);
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let meter = self.shared.meter.load(Ordering::Relaxed);
        let hot = playing || meter >= METER_ACTIVE;
        let db = meter_db(meter);
        let tenth = (db * 10.0).round() as i16;
        if state.tenth.get() != tenth {
            state.tenth.set(tenth);
            *state.label.borrow_mut() = format!("{:.1} dB", tenth as f32 / 10.0);
        }
        scene::quad(
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            3.0,
            ui_color(METER_TRACK),
        );
        // The moving bar is a layer. Baking one here would sit under it.
        if overlay::ready() && hot {
            return Vec::new();
        }
        let fraction = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let bar_w = fraction * bounds.width;
        if bar_w >= 0.5 {
            scene::quad(
                bounds.x,
                bounds.y,
                bar_w,
                bounds.height,
                3.0,
                ui_color(METER_FILL),
            );
        }
        scene::live_text(
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
            bounds.width,
            METER_TEXT,
            ui_color(METER_INK),
            HAlign::Center,
            VAlign::Middle,
            1.0,
            &state.label.borrow(),
        );
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_shows_a_peak_that_came_between_two_changes() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut loudest = Loudest::default();
        assert_eq!(loudest.of(0.2, at(0)), 0.2);
        assert_eq!(loudest.of(0.9, at(50)), 0.9);
        assert_eq!(loudest.of(0.5, at(66)), 0.9);
        assert_eq!(loudest.of(0.3, at(249)), 0.9);
        assert_eq!(loudest.of(0.2, at(250)), 0.2);
    }
}
