//! Shared beat-based timeline viewport state for progressive zoom, wheel
//! navigation, and modifier click-drag panning across Arrangement, Piano Roll,
//! and Waveform views.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use daw_core::TransportSnapshot;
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

/// Held while dragging to drag a copy: `Option` on macOS, `Alt` on Windows/Linux. Together with the
/// primary modifier, which only turns snapping around, it copies as well.
#[inline]
pub fn is_copy_mod(m: &Modifiers) -> bool {
    m.alt
}

/// Exponential progressive zoom factor for a vertical wheel/trackpad pixel delta.
#[inline]
pub fn wheel_zoom_factor(delta_y: f32) -> f32 {
    2.0f32.powf(delta_y / 160.0).clamp(0.7, 1.45)
}

/// Progressive edge auto-scroll velocity (in pixels per second) when a pointer
/// coordinate `pos` approaches or crosses `[min_edge, max_edge]`.
///
/// - Inside `[min_edge + margin, max_edge - margin]`: returns `0.0`.
/// - Within the inner `margin` zone: ramps smoothly from `0` to `160` px/s.
/// - Beyond the viewport edge: accelerates smoothly as overshoot grows,
///   clamped to `2400` px/s.
pub fn edge_autoscroll_velocity(pos: f32, min_edge: f32, max_edge: f32, margin: f32) -> f32 {
    if max_edge <= min_edge {
        return 0.0;
    }
    let m = margin.min((max_edge - min_edge) * 0.25).max(1.0);
    let inner_speed = 160.0_f32;
    let max_speed = 2400.0_f32;

    let speed_for_depth = |depth: f32| -> f32 {
        if depth <= 0.0 {
            0.0
        } else if depth <= m {
            let t = depth / m;
            inner_speed * t * t
        } else {
            let overshoot = depth - m;
            (inner_speed + overshoot * 9.0 + overshoot * overshoot * 0.04).min(max_speed)
        }
    };

    if pos > max_edge - m {
        speed_for_depth(pos - (max_edge - m))
    } else if pos < min_edge + m {
        -speed_for_depth((min_edge + m) - pos)
    } else {
        0.0
    }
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
        let raw_x = f32::from(delta.x);
        let raw_y = f32::from(delta.y);
        if ev.modifiers.shift {
            let dx = -raw_y - raw_x;
            if dx.abs() > 0.1 {
                self.scroll_x = (self.scroll_x + dx).max(0.0);
                return ScrollResult::Scrolled;
            }
            return ScrollResult::Ignored;
        }
        // Axis-lock: only treat as horizontal scroll when horizontal motion dominates
        // vertical motion so trackpad swipes never drift diagonally.
        if raw_x.abs() > raw_y.abs() && raw_x.abs() > 0.1 {
            self.scroll_x = (self.scroll_x - raw_x).max(0.0);
            ScrollResult::Scrolled
        } else {
            ScrollResult::Ignored
        }
    }

    /// Page-turn auto-scroll horizontally so `content_x` stays inside the visible
    /// viewport whenever `total_content_w` exceeds the viewport width.
    ///
    /// While `content_x` remains inside `[scroll_x, scroll_x + view_w * 0.92]`, the
    /// viewport stays stationary so only the hardware playhead overlay moves (zero
    /// GPUI redraws/presents). When the playhead crosses past the right margin or
    /// wraps/seeks left of `scroll_x`, turns the page to place `content_x` near the
    /// left margin (`0.08 * view_w`).
    ///
    /// Returns `true` if `scroll_x` changed.
    pub fn follow_x(&mut self, content_x: f32, total_content_w: f32) -> bool {
        let view_w = f32::from(self.bounds.get().size.width);
        if view_w <= 1.0 || total_content_w <= view_w {
            return false;
        }
        let max_scroll = (total_content_w - view_w).max(0.0);
        let right_trigger = self.scroll_x + view_w * 0.92;
        let left_trigger = self.scroll_x;
        if content_x >= left_trigger && content_x <= right_trigger {
            return false;
        }
        let lead_margin = view_w * 0.08;
        let target = (content_x - lead_margin).clamp(0.0, max_scroll);
        if (target - self.scroll_x).abs() > 0.25 {
            self.scroll_x = target;
            true
        } else {
            false
        }
    }
}

/// Phase-locked sub-pixel playhead clock that interpolates smoothly between
/// discrete audio-buffer `sample_position` updates so playheads glide at the
/// native display refresh rate (60–120 Hz) without buffer-quantization judder.
#[derive(Debug, Clone)]
pub struct PlayheadClock {
    anchor_samples: f64,
    anchor_time: Instant,
    last_engine_samples: u64,
    last_output_samples: f64,
    pending_seek: Option<(u64, Instant)>,
    active: bool,
}

impl Default for PlayheadClock {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayheadClock {
    pub fn new() -> Self {
        Self {
            anchor_samples: 0.0,
            anchor_time: Instant::now(),
            last_engine_samples: 0,
            last_output_samples: 0.0,
            pending_seek: None,
            active: false,
        }
    }

    /// Immediately snap the playhead to `sample_position` (e.g., on user seek or scrub).
    /// When playback is running, briefly suppresses stale pre-seek engine snapshots
    /// until the audio thread processes the seek command.
    pub fn snap_to(&mut self, sample_position: u64, now: Instant) {
        let pos = sample_position as f64;
        self.anchor_samples = pos;
        self.anchor_time = now;
        self.last_engine_samples = sample_position;
        self.last_output_samples = pos;
        if self.active {
            self.pending_seek = Some((sample_position, now));
        } else {
            self.pending_seek = None;
        }
    }

    /// Compute the smooth interpolated playhead position in samples for the current frame.
    pub fn sync(&mut self, transport: &TransportSnapshot, now: Instant) -> f64 {
        if !transport.is_playing || transport.counting_in {
            let pos = transport.sample_position as f64;
            self.active = false;
            self.pending_seek = None;
            self.anchor_samples = pos;
            self.anchor_time = now;
            self.last_engine_samples = transport.sample_position;
            self.last_output_samples = pos;
            return pos;
        }

        let sr = transport.sample_rate.max(1) as f64;

        if !self.active {
            let pos = transport.sample_position as f64;
            self.active = true;
            self.pending_seek = None;
            self.anchor_samples = pos;
            self.anchor_time = now;
            self.last_engine_samples = transport.sample_position;
            self.last_output_samples = pos;
            return pos;
        }

        let dt = now
            .saturating_duration_since(self.anchor_time)
            .as_secs_f64();
        let extrapolated = self.anchor_samples + dt * sr;

        // While a seek command is in flight to the audio thread, ignore stale
        // pre-seek snapshots until the audio thread reports near the target.
        if let Some((target, seek_time)) = self.pending_seek {
            let near_target = (transport.sample_position as f64 - target as f64).abs() <= sr * 0.15;
            let timed_out = now.saturating_duration_since(seek_time).as_secs_f64() > 0.08;
            if near_target || timed_out {
                self.pending_seek = None;
            } else {
                let pos = extrapolated.max(self.last_output_samples);
                self.last_output_samples = pos;
                return pos;
            }
        }

        if transport.sample_position != self.last_engine_samples {
            let engine_pos = transport.sample_position as f64;
            let err = engine_pos - extrapolated;
            // Large discontinuity or backward jump -> snap cleanly.
            if err.abs() > sr * 0.15 || transport.sample_position < self.last_engine_samples {
                self.anchor_samples = engine_pos;
                self.anchor_time = now;
                self.last_engine_samples = transport.sample_position;
                self.last_output_samples = engine_pos;
                return engine_pos;
            }
            // Gently phase-lock to the real audio clock without stair-stepping.
            let corrected = (extrapolated + err * 0.18).max(self.last_output_samples);
            self.anchor_samples = corrected;
            self.anchor_time = now;
            self.last_engine_samples = transport.sample_position;
            self.last_output_samples = corrected;
            transport.position_after(corrected - transport.sample_position as f64)
        } else {
            // Between audio buffer callbacks: extrapolate smoothly, bounded so a
            // stalled audio thread cannot cause the playhead to run away.
            let max_extrap = self.last_engine_samples as f64 + sr * 0.12;
            let pos = extrapolated.min(max_extrap).max(self.last_output_samples);
            self.last_output_samples = pos;
            transport.position_after(pos - transport.sample_position as f64)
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
        vp.update_pan(session, point(px(500.0), px(500.0)));
        assert_eq!(vp.scroll_x, 0.0);
    }

    #[test]
    fn follow_x_only_scrolls_when_content_exceeds_viewport() {
        let mut vp = TimelineViewport::new(64.0, 16.0, 480.0);
        vp.bounds.set(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(500.0), px(150.0)),
        ));

        // Clip fits horizontally (400 <= 500): must not scroll.
        assert!(!vp.follow_x(250.0, 400.0));
        assert_eq!(vp.scroll_x, 0.0);

        // Clip is wider than viewport (1200 > 500), inside visible page [0, 460]: must stay stationary.
        assert!(!vp.follow_x(150.0, 1200.0));
        assert_eq!(vp.scroll_x, 0.0);
        assert!(!vp.follow_x(450.0, 1200.0));
        assert_eq!(vp.scroll_x, 0.0);

        // Crosses right trigger (470 > 460) -> turns page to 470 - 0.08*500 = 430.
        assert!(vp.follow_x(470.0, 1200.0));
        assert!((vp.scroll_x - 430.0).abs() < 1e-3);

        // Inside new page [430, 890] -> stays stationary.
        assert!(!vp.follow_x(600.0, 1200.0));
        assert!((vp.scroll_x - 430.0).abs() < 1e-3);

        // Past new right trigger (1150 > 890) -> clamps cleanly at max_scroll (1200 - 500 = 700).
        assert!(vp.follow_x(1150.0, 1200.0));
        assert!((vp.scroll_x - 700.0).abs() < 1e-3);

        // Past right trigger near end of clip (1180) -> target clamps to max_scroll == 700,
        // so scroll_x is unchanged (returns false).
        assert!(!vp.follow_x(1180.0, 1200.0));
        assert!((vp.scroll_x - 700.0).abs() < 1e-3);

        // Loop wrap back left of scroll_x (10 < 700) -> turns page back to 0.
        assert!(vp.follow_x(10.0, 1200.0));
        assert_eq!(vp.scroll_x, 0.0);
    }

    #[test]
    fn playhead_clock_interpolates_monotonically_between_audio_blocks() {
        use std::time::Duration;

        let mut clock = PlayheadClock::new();
        let t0 = Instant::now();
        let mut snap = TransportSnapshot {
            is_playing: true,
            counting_in: false,
            is_recording: false,
            sample_position: 0,
            sample_rate: 48_000,
            bpm: 120.0,
            loop_samples: None,
        };

        // Frame 0 at t=0ms
        let p0 = clock.sync(&snap, t0);
        assert_eq!(p0, 0.0);

        // Frame 1 at t=8.33ms (120Hz frame, audio block hasn't fired yet -> still 0)
        let p1 = clock.sync(&snap, t0 + Duration::from_micros(8_333));
        assert!(
            p1 > 380.0 && p1 < 420.0,
            "expected ~400 interpolated samples at 8.33ms, got {p1}"
        );

        // Frame 2 at t=16.67ms (audio block of 512 samples arrived)
        snap.sample_position = 512;
        let p2 = clock.sync(&snap, t0 + Duration::from_micros(16_667));
        assert!(p2 > p1, "playhead must advance monotonically: {p2} <= {p1}");

        // Seek while playing snaps immediately and ignores stale engine snapshot
        clock.snap_to(96_000, t0 + Duration::from_millis(20));
        let p3 = clock.sync(&snap, t0 + Duration::from_millis(28));
        assert!(
            p3 >= 96_000.0,
            "expected seek position >= 96000 even with stale engine snapshot, got {p3}"
        );

        // The playhead holds still during a count-in
        let waiting = TransportSnapshot {
            counting_in: true,
            sample_position: 24_000,
            ..snap
        };
        for ms in [30, 60, 90] {
            assert_eq!(clock.sync(&waiting, t0 + Duration::from_millis(ms)), 24_000.0);
        }

        // Stopped returns exact engine sample position
        snap.is_playing = false;
        snap.sample_position = 48_000;
        let p4 = clock.sync(&snap, t0 + Duration::from_millis(100));
        assert_eq!(p4, 48_000.0);
    }

    #[test]
    fn playhead_clock_stays_in_the_loop() {
        use std::time::Duration;

        let mut clock = PlayheadClock::new();
        let t0 = Instant::now();
        let mut snap = TransportSnapshot {
            is_playing: true,
            sample_position: 95_900,
            sample_rate: 48_000,
            bpm: 120.0,
            loop_samples: Some((48_000, 96_000)),
            ..Default::default()
        };
        assert_eq!(clock.sync(&snap, t0), 95_900.0);
        // 480 samples on, before the audio thread has reported going round.
        let wrapped = clock.sync(&snap, t0 + Duration::from_millis(10));
        assert!((wrapped - 48_380.0).abs() < 1.0, "{wrapped}");
        snap.sample_position = 48_412;
        assert_eq!(clock.sync(&snap, t0 + Duration::from_millis(11)), 48_412.0);
    }

    #[test]
    fn edge_autoscroll_velocity_is_zero_inside_and_accelerates_past_edges() {
        // Inside safe interior: 0
        assert_eq!(edge_autoscroll_velocity(250.0, 0.0, 500.0, 32.0), 0.0);
        assert_eq!(edge_autoscroll_velocity(32.0, 0.0, 500.0, 32.0), 0.0);
        assert_eq!(edge_autoscroll_velocity(468.0, 0.0, 500.0, 32.0), 0.0);

        // Right edge: ramps inside margin and accelerates past edge
        let v_inner = edge_autoscroll_velocity(484.0, 0.0, 500.0, 32.0);
        let v_edge = edge_autoscroll_velocity(500.0, 0.0, 500.0, 32.0);
        let v_past_20 = edge_autoscroll_velocity(520.0, 0.0, 500.0, 32.0);
        let v_past_80 = edge_autoscroll_velocity(580.0, 0.0, 500.0, 32.0);
        assert!(v_inner > 0.0);
        assert!(v_edge > v_inner);
        assert!(v_past_20 > v_edge);
        assert!(v_past_80 > v_past_20);

        // Left edge: symmetric negative velocity
        let v_left_edge = edge_autoscroll_velocity(0.0, 0.0, 500.0, 32.0);
        let v_left_past = edge_autoscroll_velocity(-40.0, 0.0, 500.0, 32.0);
        assert!((v_left_edge + v_edge).abs() < 1e-4);
        assert!(v_left_past < v_left_edge);
    }
}
