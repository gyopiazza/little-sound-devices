//! Hardware-composited live playback overlay (macOS Core Animation `CALayer`s).
//!
//! Renders dynamic playback indicators (arrangement & clip-detail playheads and digital
//! time/bars-beats readouts at 8 Hz, mixer meters at 60 Hz) on independent Core Animation
//! sublayers so GPUI does not re-render or present full Retina Metal frames during
//! steady playback (`present_hz == 0`).

#[cfg(target_os = "macos")]
mod macos;
mod playhead;
#[cfg(not(target_os = "macos"))]
mod stub;

use std::sync::Arc;
use std::time::{Duration, Instant};

use daw_core::{AutomationLane, DeviceId, TrackId};
use playhead::GlideStep;

const OVERLAY_TICK_SECS: f64 = 1.0 / 8.0;
/// For what shows the sound as it is now, such as meters. It is as late as this is long.
const LIVE_TICK_SECS: f64 = 1.0 / 60.0;

#[cfg(target_os = "macos")]
pub use macos::LiveOverlay;
#[cfg(not(target_os = "macos"))]
pub use stub::LiveOverlay;

/// How what the overlay draws looks. Colours are `0xRRGGBB` and sizes are in points.
#[derive(Debug, Clone, Copy)]
pub struct OverlayStyle {
    pub playhead: u32,
    pub preview_playhead: u32,
    pub playhead_w: f32,
    /// Width and height of what is on top of the playhead in the arrangement.
    pub playhead_cap: (f32, f32),
    pub time: DigitStyle,
    pub bars: DigitStyle,
    /// Meters below, near and at the point of clipping.
    pub meter_low: u32,
    pub meter_mid: u32,
    pub meter_high: u32,
    /// Of the bars for the peaks, which are behind those for the average power.
    pub meter_peak_opacity: f32,
    /// Between the bars of the left and right channel.
    pub meter_gap: f32,
    pub meter_held_h: f32,
    /// Colour and thickness of the line in a scope.
    pub scope: u32,
    pub scope_w: f32,
    pub knob: KnobStyle,
    pub fader: FaderStyle,
}

/// The moving parts of a knob. Radii are from its centre, angles in radians clockwise from the top.
#[derive(Debug, Clone, Copy)]
pub struct KnobStyle {
    /// The part of the scale up to the value.
    pub lit: u32,
    pub hand: u32,
    pub line_w: f32,
    pub scale_radius: f32,
    pub scale_angles: (f32, f32),
    /// Where the hand starts and ends.
    pub hand_radii: (f32, f32),
}

/// The moving part of a fader: a cap with a line across its middle.
#[derive(Debug, Clone, Copy)]
pub struct FaderStyle {
    pub cap: u32,
    /// Of the border and the line.
    pub edge: u32,
    pub cap_h: f32,
    /// Between the cap and the sides of the fader.
    pub inset: f32,
    pub radius: f32,
    pub border: f32,
    /// Width and height of the line.
    pub grip: (f32, f32),
}

/// Digits are always in the system font. `weight` is from 100 to 900, as in CSS.
#[derive(Debug, Clone, Copy)]
pub struct DigitStyle {
    pub color: u32,
    pub size: f32,
    pub weight: f32,
}

/// Where the playhead is drawn, out of sight, while it is outside the clip in Clip Detail.
const OUTSIDE_X: f64 = -1000.0;

/// What decides where a beat is drawn in a timeline, other than the beat.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct LaneGeometry {
    px_per_beat: f32,
    scroll_x: f32,
    h: f32,
    start_beat: f64,
}

/// The way of the playhead through a timeline, as x positions in `rect`.
struct LanePath {
    rect: OverlayRect,
    geometry: LaneGeometry,
    path: Vec<GlideStep>,
}

/// Logical window-space rectangle in top-left origin points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct OverlayRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl OverlayRect {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

/// What a meter shows the level of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterSource {
    Track(TrackId),
    Return(TrackId),
    Master,
    Device(DeviceId),
}

/// Geometry of a stereo L/R meter slot registered during UI paint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterSlot {
    pub source: MeterSource,
    pub bounds: OverlayRect,
    /// In the mixer, whether it is on a track, which scrolls.
    pub clipped_to_scroll: bool,
}

/// What moves when automation changes a parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AutomatedLook {
    /// Lit from the middle of the scale if `bipolar`.
    Knob { bipolar: bool },
    Fader,
}

/// A control in the Devices Panel that automation moves. The view draws the parts of it that stay
/// in place.
#[derive(Debug, Clone, PartialEq)]
pub struct AutomatedControl {
    pub device_id: DeviceId,
    pub param_id: u32,
    pub look: AutomatedLook,
    pub bounds: OverlayRect,
    pub opacity: f32,
    pub lane: Arc<AutomationLane>,
    /// What the plugin has while nothing plays. Automation leaves it anywhere.
    pub resting: f32,
}

/// Where the waveform of a device is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScopeSlot {
    pub device_id: DeviceId,
    pub bounds: OverlayRect,
}

/// What the overlay asks of the app at some of its ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayTick {
    /// The playhead moved, and [`OverlayLayout::needs_ui_tick`] was set, or it stopped.
    Playhead,
    /// Show in open plugin windows what automation has done.
    PluginWindows,
}

/// Playhead of a sample preview. It runs at a constant speed from `started`, so its position
/// follows from the time alone and nothing has to poll the engine for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewPlayhead {
    pub started: Instant,
    /// Position in the sample at `started`.
    pub from_secs: f64,
    /// Length of the sample.
    pub duration_secs: f64,
}

impl PreviewPlayhead {
    /// Position at `now` as a fraction of the sample's length.
    pub fn position(&self, now: Instant) -> f32 {
        let secs = self.from_secs + now.saturating_duration_since(self.started).as_secs_f64();
        (secs / self.duration_secs.max(1e-6)).clamp(0.0, 1.0) as f32
    }

    /// Time left at `now` until the sample ends.
    pub fn remaining(&self, now: Instant) -> Duration {
        let total = Duration::from_secs_f64((self.duration_secs - self.from_secs).max(0.0));
        total.saturating_sub(now.saturating_duration_since(self.started))
    }
}

/// Current viewport layout synchronized from GPUI panels to [`LiveOverlay`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OverlayLayout {
    /// Arrangement tracks canvas viewport (top-left window coordinates).
    pub arr_clip: OverlayRect,
    pub arr_px_per_beat: f32,
    pub arr_scroll_x: f32,

    /// Clip Detail canvas viewport (audio waveform ruler/area OR piano roll grid).
    pub detail_clip: OverlayRect,
    pub detail_open: bool,
    pub detail_clip_start_beat: f64,
    pub detail_clip_length_beats: f64,
    pub detail_clip_loop_beats: f64,
    pub detail_clip_cut_beats: f64,
    pub detail_wrap_loop: bool,
    pub detail_px_per_beat: f32,
    pub detail_scroll_x: f32,

    /// Transport readout rectangles (`MM:SS.mmm` and `Bar.Beat.16th`).
    pub time_rect: OverlayRect,
    pub bars_rect: OverlayRect,
    pub beats_per_bar: u32,

    /// Mixer clipping rectangles and active visible meter slots.
    pub mixer_scroll_clip: OverlayRect,
    pub mixer_pinned_clip: OverlayRect,
    pub meter_slots: Vec<MeterSlot>,

    /// The devices in view, and those of their controls that automation moves.
    pub devices_clip: OverlayRect,
    pub automated_controls: Vec<AutomatedControl>,
    pub device_meters: Vec<MeterSlot>,
    pub device_scopes: Vec<ScopeSlot>,
    /// Automation changes a plugin whose window is open.
    pub automates_open_window: bool,

    /// Waveform of the sample preview in the browser, and its playhead while it plays.
    pub preview_clip: OverlayRect,
    pub preview: Option<PreviewPlayhead>,

    /// True when modal dialogs/popups/settings occlude the main DAW workspace.
    pub occluded: bool,
    /// Area of an open popover, where nothing is drawn so that it stays readable.
    pub cutout: OverlayRect,
    /// True when GPUI needs an 8 Hz UI tick (recording live preview, follow-scroll, or expanded automation).
    pub needs_ui_tick: bool,
}

impl OverlayLayout {
    /// The arrangement, while it is in view, with a playhead that takes `steps`.
    fn arrangement_lane(&self, steps: &[GlideStep]) -> Option<LanePath> {
        let (rect, px_per_beat) = (self.arr_clip, self.arr_px_per_beat);
        (!rect.is_empty() && px_per_beat > 0.0).then(|| LanePath {
            rect,
            geometry: LaneGeometry {
                px_per_beat,
                scroll_x: self.arr_scroll_x,
                h: rect.h,
                start_beat: 0.0,
            },
            path: self.arrangement_path(steps),
        })
    }

    /// The clip in Clip Detail, likewise.
    fn detail_lane(&self, steps: &[GlideStep]) -> Option<LanePath> {
        let (rect, px_per_beat) = (self.detail_clip, self.detail_px_per_beat);
        (self.detail_open && !rect.is_empty() && px_per_beat > 0.0).then(|| LanePath {
            rect,
            geometry: LaneGeometry {
                px_per_beat,
                scroll_x: self.detail_scroll_x,
                h: rect.h,
                start_beat: self.detail_clip_start_beat,
            },
            path: self.detail_path(steps),
        })
    }

    /// `steps` in the Arrangement's points.
    fn arrangement_path(&self, steps: &[GlideStep]) -> Vec<GlideStep> {
        let x = |beat: f64| beat * self.arr_px_per_beat as f64 - self.arr_scroll_x as f64;
        steps
            .iter()
            .map(|s| GlideStep { secs: s.secs, from: x(s.from), to: x(s.to) })
            .collect()
    }

    /// `steps` in Clip Detail's points, going round the clip's own loop.
    fn detail_path(&self, steps: &[GlideStep]) -> Vec<GlideStep> {
        let px_per_beat = self.detail_px_per_beat as f64;
        let clip_start = self.detail_clip_start_beat;
        let clip_end = clip_start + self.detail_clip_length_beats;
        let loop_len = self.detail_clip_loop_beats.max(0.01);
        let mut path = Vec::with_capacity(steps.len() + 1);
        for step in steps {
            let moving = step.to > step.from;
            let mut beat = step.from;
            loop {
                let past_end = if moving { beat >= clip_end } else { beat > clip_end };
                let (next, x) = if beat < clip_start {
                    (clip_start.min(step.to), None)
                } else if past_end {
                    (step.to, None)
                } else {
                    let mut in_loop = beat - clip_start + self.detail_clip_cut_beats;
                    let mut next = clip_end.min(step.to);
                    if self.detail_wrap_loop {
                        in_loop %= loop_len;
                        // Rounding can leave it a hair before the end of the round it finished.
                        if loop_len - in_loop < 1e-9 {
                            in_loop = 0.0;
                        }
                        next = next.min(beat + loop_len - in_loop);
                    }
                    (next, Some(in_loop * px_per_beat - self.detail_scroll_x as f64))
                };
                let share = if moving { (next - beat) / (step.to - step.from) } else { 1.0 };
                path.push(GlideStep {
                    secs: step.secs * share,
                    from: x.unwrap_or(OUTSIDE_X),
                    to: x.map_or(OUTSIDE_X, |x| x + (next - beat) * px_per_beat),
                });
                beat = next;
                if beat >= step.to {
                    break;
                }
            }
        }
        path
    }

    /// Copy all fields from `other`, reusing the heap capacity of the lists.
    #[inline]
    pub fn copy_from(&mut self, other: &Self) {
        self.arr_clip = other.arr_clip;
        self.arr_px_per_beat = other.arr_px_per_beat;
        self.arr_scroll_x = other.arr_scroll_x;
        self.detail_clip = other.detail_clip;
        self.detail_open = other.detail_open;
        self.detail_clip_start_beat = other.detail_clip_start_beat;
        self.detail_clip_length_beats = other.detail_clip_length_beats;
        self.detail_clip_loop_beats = other.detail_clip_loop_beats;
        self.detail_clip_cut_beats = other.detail_clip_cut_beats;
        self.detail_wrap_loop = other.detail_wrap_loop;
        self.detail_px_per_beat = other.detail_px_per_beat;
        self.detail_scroll_x = other.detail_scroll_x;
        self.time_rect = other.time_rect;
        self.bars_rect = other.bars_rect;
        self.beats_per_bar = other.beats_per_bar;
        self.mixer_scroll_clip = other.mixer_scroll_clip;
        self.mixer_pinned_clip = other.mixer_pinned_clip;
        self.meter_slots.clear();
        self.meter_slots.extend_from_slice(&other.meter_slots);
        self.devices_clip = other.devices_clip;
        self.automated_controls.clone_from(&other.automated_controls);
        self.device_meters.clone_from(&other.device_meters);
        self.device_scopes.clone_from(&other.device_scopes);
        self.automates_open_window = other.automates_open_window;
        self.preview_clip = other.preview_clip;
        self.preview = other.preview;
        self.occluded = other.occluded;
        self.cutout = other.cutout;
        self.needs_ui_tick = other.needs_ui_tick;
    }
}

#[cfg(test)]
mod tests {
    use super::playhead::tests::{assert_steps, step};
    use super::*;

    #[test]
    fn detail_playhead_goes_round_the_clip_loop_and_leaves_at_its_ends() {
        let layout = OverlayLayout {
            detail_clip_start_beat: 4.0,
            detail_clip_length_beats: 3.0,
            detail_clip_loop_beats: 2.0,
            detail_wrap_loop: true,
            detail_px_per_beat: 100.0,
            detail_scroll_x: 10.0,
            ..OverlayLayout::default()
        };
        let outside = |secs| step(secs, OUTSIDE_X, OUTSIDE_X);
        let path = |secs, from, to| layout.detail_path(&[step(secs, from, to)]);
        assert_steps(&path(0.1, 4.5, 4.7), &[step(0.1, 40.0, 60.0)]);
        assert_steps(
            &path(0.1, 5.9, 6.1),
            &[step(0.05, 180.0, 190.0), step(0.05, -10.0, 0.0)],
        );
        assert_steps(&path(0.1, 3.9, 4.1), &[outside(0.05), step(0.05, -10.0, 0.0)]);
        assert_steps(&path(0.1, 6.9, 7.1), &[step(0.05, 80.0, 90.0), outside(0.05)]);
        // Without its first beat, the rest of the clip plays when it did.
        let cut = OverlayLayout {
            detail_clip_start_beat: 5.0,
            detail_clip_length_beats: 2.0,
            detail_clip_cut_beats: 1.0,
            ..layout.clone()
        };
        let cut_path = |secs, from, to| cut.detail_path(&[step(secs, from, to)]);
        assert_steps(&cut_path(0.1, 5.9, 6.1), &path(0.1, 5.9, 6.1));
        assert_steps(&cut_path(0.1, 4.9, 5.1), &[outside(0.05), step(0.05, 90.0, 100.0)]);
        // Standing still.
        assert_steps(&path(0.0, 7.0, 7.0), &[step(0.0, 90.0, 90.0)]);
        assert_steps(&path(0.0, 7.1, 7.1), &[outside(0.0)]);
    }

    #[test]
    fn preview_playhead_follows_the_clock_to_the_end() {
        let started = Instant::now();
        let at = |secs: f64| started + Duration::from_secs_f64(secs);
        let playhead = PreviewPlayhead {
            started,
            from_secs: 1.0,
            duration_secs: 4.0,
        };
        assert_eq!(playhead.position(started), 0.25);
        assert_eq!(playhead.position(at(1.0)), 0.5);
        assert_eq!(playhead.remaining(at(1.0)), Duration::from_secs(2));
        assert_eq!(playhead.position(at(9.0)), 1.0);
        assert_eq!(playhead.remaining(at(9.0)), Duration::ZERO);
    }

    #[test]
    fn overlay_layout_copy_from_reuses_capacity() {
        let mut dst = OverlayLayout {
            meter_slots: Vec::with_capacity(16),
            ..OverlayLayout::default()
        };
        let ptr = dst.meter_slots.as_ptr();

        let src = OverlayLayout {
            meter_slots: vec![MeterSlot {
                source: MeterSource::Track(TrackId(1)),
                bounds: OverlayRect {
                    x: 10.0,
                    y: 20.0,
                    w: 12.0,
                    h: 80.0,
                },
                clipped_to_scroll: true,
            }],
            occluded: true,
            cutout: OverlayRect {
                x: 5.0,
                y: 6.0,
                w: 7.0,
                h: 8.0,
            },
            preview: Some(PreviewPlayhead {
                started: Instant::now(),
                from_secs: 0.0,
                duration_secs: 1.0,
            }),
            ..OverlayLayout::default()
        };
        dst.copy_from(&src);

        assert_eq!(dst.meter_slots.as_ptr(), ptr);
        assert_eq!(dst.meter_slots.len(), 1);
        assert!(dst.occluded);
        assert_eq!(dst.cutout, src.cutout);
        assert_eq!(dst.preview, src.preview);
    }
}
