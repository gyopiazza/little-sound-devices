//! Playhead and meter.
//!
//! `draw` reads the audio thread's atomics and records where those marks sit.
//! Once the Core Animation overlay is up, it moves them and this canvas does
//! not ask for another present. Before that, a slow redraw keeps the marks
//! visible.

use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Rectangle, Renderer, Theme};

use crate::editor::lane_color;
use crate::score::Lane;
use crate::session::{METER_ACTIVE, Shared};
use crate::ui::{ACCENT, Color, TRACK};

use super::scene::{self, HAlign, VAlign};
use super::{BODY, Message, TEXT};

/// Sample position is below this when the lane is silent.
const SILENT: f32 = 0.0;

pub(super) enum Live {
    Wave { shared: Shared, frames: u32 },
    Lane { shared: Shared, steps: u16 },
}

pub(super) fn record(bounds: Rectangle, live: &Live) {
    match live {
        Live::Wave { shared, frames } => {
            super::overlay::note_wave(bounds);
            if !super::overlay::ready() {
                record_wave(bounds, shared, *frames);
            }
        }
        Live::Lane { shared, steps } => {
            super::overlay::note_lane(bounds, *steps);
            if !super::overlay::ready() {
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
        let norm = f32::from_bits(slot.load(Ordering::Relaxed));
        if norm < SILENT {
            continue;
        }
        let x = bounds.x + norm.clamp(0.0, 0.999) * bounds.width;
        scene::live_quad(
            x - 1.0,
            bounds.y,
            2.0,
            bounds.height,
            0.0,
            lane_color(Lane::ALL[index]),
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
    let width = bounds.width;
    let cell = width / steps_f;
    let step = (cursor.floor() as u16).min(steps - 1);
    let cell_x = cell * step as f32 + 1.0;
    let cell_w = (cell - 2.0).max(1.0);
    scene::live_quad(
        bounds.x + cell_x + 1.0,
        bounds.y + 1.0,
        (cell_w - 2.0).max(1.0),
        (bounds.height - 2.0).max(1.0),
        1.0,
        Color::rgba(255, 255, 255, 70),
    );
    let line_x = (cursor / steps_f * width).clamp(1.0, width - 1.0);
    scene::live_quad(
        bounds.x + line_x - 1.0,
        bounds.y,
        2.0,
        bounds.height,
        0.0,
        Color::rgb(255, 255, 255),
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
        if !(playing || meter >= METER_ACTIVE) || super::overlay::ready() {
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
        super::note_present();
        super::overlay::note_meter(bounds);
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let meter = self.shared.meter.load(Ordering::Relaxed);
        let hot = playing || meter >= METER_ACTIVE;
        let db = if meter > 1.0e-8 {
            20.0 * meter.log10()
        } else {
            -80.0
        };
        let tenth = (db * 10.0).round() as i16;
        if state.tenth.get() != tenth {
            state.tenth.set(tenth);
            *state.label.borrow_mut() = format!("{:.1} dB", tenth as f32 / 10.0);
        }
        scene::quad(bounds.x, bounds.y, bounds.width, bounds.height, 4.0, TRACK);
        // The moving bar is a layer. Baking one here would sit under it.
        if super::overlay::ready() && hot {
            return Vec::new();
        }
        let fraction = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let bar_w = fraction * bounds.width;
        if bar_w >= 0.5 {
            scene::quad(bounds.x, bounds.y, bar_w, bounds.height, 4.0, ACCENT);
        }
        scene::live_text(
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
            bounds.width,
            BODY,
            TEXT,
            HAlign::Center,
            VAlign::Middle,
            1.0,
            &state.label.borrow(),
        );
        Vec::new()
    }
}
