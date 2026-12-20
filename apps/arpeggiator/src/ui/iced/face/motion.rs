//! Live playhead, active key highlight, and header note readout via Core Animation.
//!
//! During steady arpeggiation, `ArpOverlay` animates all live motion at 8 Hz
//! without triggering a single `wgpu` present (`present_hz = 0`, `overlay_hz = 8`).

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use nice_plug_iced::iced::widget::canvas;
use nice_plug_iced::iced::{self, Rectangle, Renderer, Theme};
use ui::core::overlay::{self, OverlaySource, OverlayTick};
use ui::core::scene::{self, HAlign, VAlign};

use crate::editor::{
    KEY_ACTIVE_HIGHLIGHT, KEY_END, KEY_RADIUS, KEY_START, LANE_CELL_RADIUS, LANE_PAD,
    LANE_PLAYHEAD, is_black_key, key_rect, lane_cell_span,
};
use crate::engine::write_note_name;
use crate::session::Shared;
use crate::ui::Color;

use super::{BADGE_TEXT, Message, ui_color};

const BADGE_TRACK: Color = Color::rgb(85, 137, 137);
const BADGE_ACTIVE_FILL: Color = Color::rgb(25, 51, 50);
const BADGE_INK: Color = Color::rgb(223, 240, 243);

/// Layout bounds slots reported to `ui::core::overlay::note_bounds`.
const SLOT_KEYS: u32 = 1;
const SLOT_STEPS: u32 = 2;
const SLOT_BADGE: u32 = 3;

/// Overlay layer IDs passed to `OverlayTick`.
const LAYER_KEY_HIGHLIGHT: u32 = 10;
const LAYER_STEP_PLAYHEAD: u32 = 20;
const LAYER_BADGE_FILL: u32 = 30;
const LAYER_BADGE_LABEL: u32 = 31;

static STEP_COUNT: AtomicU16 = AtomicU16::new(8);

/// Arpeggiator's [`OverlaySource`] driving live step playhead, active key highlight,
/// and live output note badge at 8 Hz on macOS Core Animation.
pub(super) struct ArpOverlay {
    shared: Shared,
    cached_note: i32,
    cached_label: String,
}

impl ArpOverlay {
    pub(super) fn new(shared: Shared) -> Self {
        Self {
            shared,
            cached_note: i32::MIN,
            cached_label: String::with_capacity(8),
        }
    }

    fn layout_keys(&self, ctx: &mut OverlayTick<'_>, active_note: i32) {
        let Some(bounds) = ctx.bounds(SLOT_KEYS) else {
            ctx.hide(LAYER_KEY_HIGHLIGHT);
            return;
        };
        if active_note >= KEY_START as i32
            && active_note <= KEY_END as i32
            && bounds.width >= 1.0
            && let Some((kx, ky, kw, kh)) = key_rect(active_note as u8, bounds.width, bounds.height)
        {
            let radius = if is_black_key(active_note as u8) {
                KEY_RADIUS * 0.75
            } else {
                KEY_RADIUS
            };
            let rect = Rectangle {
                x: bounds.x + kx,
                y: bounds.y + ky,
                width: kw,
                height: kh,
            };
            ctx.step_cell(
                LAYER_KEY_HIGHLIGHT,
                rect,
                radius,
                ui_color(KEY_ACTIVE_HIGHLIGHT),
            );
        } else {
            ctx.hide(LAYER_KEY_HIGHLIGHT);
        }
    }

    fn layout_steps(&self, ctx: &mut OverlayTick<'_>, active_step: i32) {
        let Some(bounds) = ctx.bounds(SLOT_STEPS) else {
            ctx.hide(LAYER_STEP_PLAYHEAD);
            return;
        };
        let steps = STEP_COUNT.load(Ordering::Relaxed).max(1) as usize;
        if active_step >= 0 && (active_step as usize) < steps && bounds.width >= 1.0 {
            let (cell_x, cell_w) = lane_cell_span(bounds.width, steps, active_step as usize);
            let rect = Rectangle {
                x: bounds.x + cell_x,
                y: bounds.y + LANE_PAD,
                width: cell_w,
                height: (bounds.height - LANE_PAD * 2.0).max(1.0),
            };
            ctx.step_cell(
                LAYER_STEP_PLAYHEAD,
                rect,
                LANE_CELL_RADIUS,
                ui_color(LANE_PLAYHEAD),
            );
        } else {
            ctx.hide(LAYER_STEP_PLAYHEAD);
        }
    }

    fn layout_badge(&mut self, ctx: &mut OverlayTick<'_>, active_note: i32) {
        let Some(bounds) = ctx.bounds(SLOT_BADGE) else {
            ctx.hide(LAYER_BADGE_FILL);
            ctx.hide(LAYER_BADGE_LABEL);
            return;
        };
        if active_note >= 0 && active_note <= 127 {
            ctx.step_cell(LAYER_BADGE_FILL, bounds, 3.0, ui_color(BADGE_ACTIVE_FILL));
        } else {
            ctx.hide(LAYER_BADGE_FILL);
        }
        if self.cached_note != active_note {
            self.cached_note = active_note;
            if active_note >= 0 && active_note <= 127 {
                write_note_name(active_note as u8, &mut self.cached_label);
            } else {
                self.cached_label.clear();
                self.cached_label.push_str("--");
            }
        }
        let text_h = BADGE_TEXT;
        let text_y = bounds.y + (bounds.height - text_h) * 0.5;
        let label_rect = Rectangle {
            x: bounds.x,
            y: text_y,
            width: bounds.width,
            height: text_h,
        };
        ctx.label(
            LAYER_BADGE_LABEL,
            label_rect,
            active_note,
            &self.cached_label,
            ui_color(BADGE_INK),
            BADGE_TEXT,
        );
    }
}

impl OverlaySource for ArpOverlay {
    fn tick(&mut self, ctx: &mut OverlayTick<'_>) {
        let running = self.shared.running.load(Ordering::Relaxed);
        ctx.set_active(running);
        if !running {
            return;
        }
        let active_step = self.shared.active_step.load(Ordering::Relaxed);
        let active_note = self.shared.active_note.load(Ordering::Relaxed);
        self.layout_keys(ctx, active_note);
        self.layout_steps(ctx, active_step);
        self.layout_badge(ctx, active_note);
    }
}

pub(super) enum Live {
    Keys { shared: Shared },
    Steps { shared: Shared, steps: u16 },
}

pub(super) fn record(bounds: Rectangle, live: &Live) {
    match live {
        Live::Keys { shared } => {
            overlay::note_bounds(SLOT_KEYS, bounds);
            if !overlay::ready() {
                record_keys_fallback(bounds, shared);
            }
        }
        Live::Steps { shared, steps } => {
            STEP_COUNT.store((*steps).max(1), Ordering::Relaxed);
            overlay::note_bounds(SLOT_STEPS, bounds);
            if !overlay::ready() {
                record_steps_fallback(bounds, shared, *steps);
            }
        }
    }
}

fn record_keys_fallback(bounds: Rectangle, shared: &Shared) {
    if !shared.running.load(Ordering::Relaxed) || bounds.width < 1.0 {
        return;
    }
    let note = shared.active_note.load(Ordering::Relaxed);
    if note >= KEY_START as i32
        && note <= KEY_END as i32
        && let Some((kx, ky, kw, kh)) = key_rect(note as u8, bounds.width, bounds.height)
    {
        let radius = if is_black_key(note as u8) {
            KEY_RADIUS * 0.75
        } else {
            KEY_RADIUS
        };
        scene::live_quad(
            bounds.x + kx,
            bounds.y + ky,
            kw,
            kh,
            radius,
            ui_color(KEY_ACTIVE_HIGHLIGHT),
        );
    }
}

fn record_steps_fallback(bounds: Rectangle, shared: &Shared, steps: u16) {
    if !shared.running.load(Ordering::Relaxed) || bounds.width < 1.0 {
        return;
    }
    let steps = steps.max(1) as usize;
    let step = shared.active_step.load(Ordering::Relaxed);
    if step >= 0 && (step as usize) < steps {
        let (cell_x, cell_w) = lane_cell_span(bounds.width, steps, step as usize);
        scene::live_quad(
            bounds.x + cell_x,
            bounds.y + LANE_PAD,
            cell_w,
            (bounds.height - LANE_PAD * 2.0).max(1.0),
            LANE_CELL_RADIUS,
            ui_color(LANE_PLAYHEAD),
        );
    }
}

pub(super) struct NoteBadge {
    pub(super) shared: Shared,
}

pub(super) struct NoteBadgeState {
    note: Cell<i32>,
    label: RefCell<String>,
}

impl Default for NoteBadgeState {
    fn default() -> Self {
        Self {
            note: Cell::new(i32::MIN),
            label: RefCell::new("--".to_string()),
        }
    }
}

impl canvas::Program<Message, Theme, Renderer> for NoteBadge {
    type State = NoteBadgeState;

    fn update(
        &self,
        _state: &mut NoteBadgeState,
        event: &iced::Event,
        _bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let iced::Event::Window(iced::window::Event::RedrawRequested(_)) = event else {
            return None;
        };
        let running = self.shared.running.load(Ordering::Relaxed);
        if !running || overlay::ready() {
            return None;
        }
        Some(canvas::Action::request_redraw_at(
            Instant::now() + Duration::from_millis(50),
        ))
    }

    fn draw(
        &self,
        state: &NoteBadgeState,
        _renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        overlay::note_bounds(SLOT_BADGE, bounds);
        let running = self.shared.running.load(Ordering::Relaxed);
        scene::quad(
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            3.0,
            ui_color(BADGE_TRACK),
        );
        if overlay::ready() && running {
            return Vec::new();
        }
        let note = if running {
            self.shared.active_note.load(Ordering::Relaxed)
        } else {
            -1
        };
        if state.note.get() != note {
            state.note.set(note);
            let mut label = state.label.borrow_mut();
            if note >= 0 && note <= 127 {
                write_note_name(note as u8, &mut label);
            } else {
                label.clear();
                label.push_str("--");
            }
        }
        if note >= 0 && note <= 127 {
            scene::quad(
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
                3.0,
                ui_color(BADGE_ACTIVE_FILL),
            );
        }
        scene::live_text(
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
            bounds.width,
            BADGE_TEXT,
            ui_color(BADGE_INK),
            HAlign::Center,
            VAlign::Middle,
            1.0,
            &state.label.borrow(),
        );
        Vec::new()
    }
}
