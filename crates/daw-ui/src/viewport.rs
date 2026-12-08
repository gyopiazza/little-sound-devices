//! Shared beat-based timeline viewport state for progressive zoom, wheel
//! navigation, and modifier click-drag panning across Arrangement, Piano Roll,
//! and Waveform views.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{Bounds, Modifiers, Pixels, Point, ScrollEvent, ScrollHandle, point, px};

/// Primary platform modifier: `Cmd` on macOS, `Ctrl` on Windows/Linux.
#[inline]
pub fn is_primary_mod(m: &Modifiers) -> bool {
    #[cfg(target_os = "macos")]
    {
        m.platform
    }
    #[cfg(not(target_os = "macos"))]
    {
        m.control
    }
}

/// Pan modifier: `Cmd+Option` on macOS, `Ctrl+Alt` on Windows/Linux.
#[inline]
pub fn is_pan_mod(m: &Modifiers) -> bool {
    is_primary_mod(m) && m.alt
}

/// Exponential progressive zoom factor for a vertical wheel/trackpad pixel delta.
#[inline]
pub fn wheel_zoom_factor(delta_y: f32) -> f32 {
    2.0f32.powf(delta_y / 160.0).clamp(0.7, 1.45)
}

/// Snapshot captured at the start of a click-drag pan gesture.
#[derive(Debug, Clone, Copy)]
pub struct PanSession {
    pub start_x: Pixels,
    pub start_y: Pixels,
    pub orig_scroll_x: f32,
    pub orig_scroll_y: f32,
    pub vertical: bool,
}

/// Outcome of handling a `ScrollEvent` on a [`TimelineViewport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollResult {
    /// Event was not consumed (e.g., plain vertical scroll left for a scroll container).
    Ignored,
    /// Viewport zoomed progressively (caller should stop propagation & notify).
    Zoomed,
    /// Viewport panned horizontally (caller should notify).
    Scrolled,
}

/// Reusable horizontal beat-timeline + optional vertical `ScrollHandle` viewport.
///
/// Centralizes progressive zoom (anchored on cursor X or a musical selection beat),
/// horizontal wheel / Shift+wheel scrolling, and modifier click-drag panning so
/// Arrangement, Piano Roll, and Audio Waveform views behave identically.
pub struct TimelineViewport {
    pub px_per_beat: f32,
    pub min_px_per_beat: f32,
    pub max_px_per_beat: f32,
    pub scroll_x: f32,
    pub vscroll: ScrollHandle,
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl TimelineViewport {
    pub fn new(px_per_beat: f32, min_px_per_beat: f32, max_px_per_beat: f32) -> Self {
        Self {
            px_per_beat: px_per_beat.clamp(min_px_per_beat, max_px_per_beat),
            min_px_per_beat,
            max_px_per_beat,
            scroll_x: 0.0,
            vscroll: ScrollHandle::new(),
            bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }

    #[inline]
    pub fn width(&self) -> f32 {
        f32::from(self.bounds.get().size.width).max(300.0)
    }

    #[inline]
    pub fn origin_x(&self) -> f32 {
        f32::from(self.bounds.get().origin.x)
    }

    /// Convert a window-space X coordinate into viewport-local X.
    #[inline]
    pub fn local_x(&self, window_x: Pixels) -> f32 {
        f32::from(window_x) - self.origin_x()
    }

    /// Convert a viewport-local X coordinate into a musical beat.
    #[inline]
    pub fn beat_at_local_x(&self, local_x: f32) -> f64 {
        ((local_x + self.scroll_x) / self.px_per_beat.max(1.0)).max(0.0) as f64
    }

    /// Convert a musical beat into a viewport-local X coordinate.
    #[inline]
    pub fn beat_to_local_x(&self, beat: f64) -> f32 {
        (beat as f32) * self.px_per_beat - self.scroll_x
    }

    /// Beat currently at the horizontal center of the viewport.
    #[inline]
    pub fn center_beat(&self) -> f32 {
        ((self.scroll_x + self.width() * 0.5) / self.px_per_beat.max(1.0)).max(0.0)
    }

    /// Progressively zoom around a viewport-local screen X coordinate (e.g., cursor X).
    /// Returns `true` if the zoom level changed.
    pub fn zoom_around_local_x(&mut self, factor: f32, local_x: f32) -> bool {
        let old_ppb = self.px_per_beat.max(1.0);
        let new_ppb = (old_ppb * factor).clamp(self.min_px_per_beat, self.max_px_per_beat);
        if (new_ppb - old_ppb).abs() < 1e-4 {
            return false;
        }
        let clamped_x = local_x.clamp(0.0, self.width());
        let anchor_beat = ((clamped_x + self.scroll_x) / old_ppb).max(0.0);
        self.px_per_beat = new_ppb;
        self.scroll_x = (anchor_beat * new_ppb - clamped_x).max(0.0);
        true
    }

    /// Progressively zoom around a musical beat (e.g., current selection or playhead).
    /// Keeps the beat at its current screen X if visible, or centers it if offscreen.
    /// Returns `true` if the zoom level changed.
    pub fn zoom_around_beat(&mut self, factor: f32, anchor_beat: f32) -> bool {
        let old_ppb = self.px_per_beat.max(1.0);
        let new_ppb = (old_ppb * factor).clamp(self.min_px_per_beat, self.max_px_per_beat);
        if (new_ppb - old_ppb).abs() < 1e-4 {
            return false;
        }
        let view_w = self.width();
        let beat = anchor_beat.max(0.0);
        let current_x = beat * old_ppb - self.scroll_x;
        let target_x = if current_x >= 0.0 && current_x <= view_w {
            current_x
        } else {
            view_w * 0.5
        };
        self.px_per_beat = new_ppb;
        self.scroll_x = (beat * new_ppb - target_x).max(0.0);
        true
    }

    /// Begin a modifier click-drag pan session.
    pub fn begin_pan(&self, pos: Point<Pixels>, vertical: bool) -> PanSession {
        let orig_scroll_y: f32 = if vertical {
            self.vscroll.offset().y.into()
        } else {
            0.0
        };
        PanSession {
            start_x: pos.x,
            start_y: pos.y,
            orig_scroll_x: self.scroll_x,
            orig_scroll_y,
            vertical,
        }
    }

    /// Apply a pointer move to an active [`PanSession`].
    pub fn update_pan(&mut self, pan: PanSession, pos: Point<Pixels>) {
        let dx: f32 = (pos.x - pan.start_x).into();
        let dy: f32 = (pos.y - pan.start_y).into();
        self.scroll_x = (pan.orig_scroll_x - dx).max(0.0);
        if pan.vertical {
            let new_y = (pan.orig_scroll_y + dy).min(0.0);
            self.vscroll.set_offset(point(px(0.0), px(new_y)));
        }
    }

    /// Handle a GPUI `ScrollEvent`:
    /// - `Ctrl` (Win/Linux) / `Cmd` (Mac) + scroll: progressive zoom around cursor X.
    /// - Horizontal wheel or `Shift + wheel`: horizontal scroll.
    pub fn handle_scroll(&mut self, ev: &ScrollEvent) -> ScrollResult {
        if is_primary_mod(&ev.modifiers) {
            let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
            if dy.abs() > 0.01 {
                let factor = wheel_zoom_factor(dy);
                let lx = self.local_x(ev.position.x);
                self.zoom_around_local_x(factor, lx);
            }
            return ScrollResult::Zoomed;
        }
        let delta = ev.delta.pixel_delta(px(20.0));
        let dx: f32 = if ev.modifiers.shift {
            -f32::from(delta.y) - f32::from(delta.x)
        } else {
            -f32::from(delta.x)
        };
        if dx.abs() > 0.1 {
            self.scroll_x = (self.scroll_x + dx).max(0.0);
            ScrollResult::Scrolled
        } else {
            ScrollResult::Ignored
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::size;

    #[test]
    fn zoom_around_local_x_preserves_beat_under_cursor() {
        let mut vp = TimelineViewport::new(40.0, 8.0, 320.0);
        vp.bounds.set(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(800.0), px(200.0)),
        ));
        vp.scroll_x = 120.0; // beat 3.0 is at x = 0

        let cursor_x = 200.0; // beat 8.0 is at x = 200
        let beat_before = vp.beat_at_local_x(cursor_x);
        assert!((beat_before - 8.0).abs() < 1e-5);

        assert!(vp.zoom_around_local_x(2.0, cursor_x));
        assert!((vp.px_per_beat - 80.0).abs() < 1e-5);
        let beat_after = vp.beat_at_local_x(cursor_x);
        assert!(
            (beat_after - beat_before).abs() < 1e-4,
            "expected beat {beat_before} under cursor, got {beat_after}"
        );
    }

    #[test]
    fn zoom_around_beat_keeps_visible_selection_pinned_and_centers_offscreen() {
        let mut vp = TimelineViewport::new(50.0, 10.0, 400.0);
        vp.bounds.set(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(600.0), px(200.0)),
        ));
        vp.scroll_x = 100.0;

        // Visible beat 6.0 is at screen x = 200.0 -> must stay at 200.0 after zoom.
        assert!(vp.zoom_around_beat(1.5, 6.0));
        assert!((vp.beat_to_local_x(6.0) - 200.0).abs() < 1e-3);

        // Offscreen beat 40.0 -> centered at viewport width / 2 = 300.0 after zoom.
        assert!(vp.zoom_around_beat(1.25, 40.0));
        assert!((vp.beat_to_local_x(40.0) - 300.0).abs() < 1e-3);
    }

    #[test]
    fn pan_updates_horizontal_scroll_and_clamps_to_zero() {
        let mut vp = TimelineViewport::new(40.0, 8.0, 320.0);
        vp.scroll_x = 100.0;
        let session = vp.begin_pan(point(px(200.0), px(50.0)), false);

        // Drag left by 40px -> scrolls right to 140.0.
        vp.update_pan(session, point(px(160.0), px(50.0)));
        assert!((vp.scroll_x - 140.0).abs() < 1e-4);

        // Drag far right -> clamps cleanly at 0.0.
        vp.update_pan(session, point(px(500.0), px(50.0)));
        assert_eq!(vp.scroll_x, 0.0);
    }
}
