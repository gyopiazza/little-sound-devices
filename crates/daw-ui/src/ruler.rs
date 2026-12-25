//! Rulers above the timelines: bars, beats and time.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::format_mm_ss_mmm;
use gpui_kit::*;

use crate::{
    text::{paint_text_cached, shape_line_cached},
    theme::theme,
};

/// Never lay out more than this many ticks.
const MAX_TICKS: usize = 128;
/// Beyond the right edge, ticks are laid out so far that no label pops in while scrolling.
const OVERSCAN: f32 = 120.0;

#[derive(Debug, Clone, PartialEq)]
pub struct RulerTick {
    pub x: f32,
    /// Brighter than the others.
    pub major: bool,
    pub label: SharedString,
    /// Shown after the label, less bright.
    pub detail: Option<SharedString>,
}

/// The number of bars from one label to the next, so that they are at least `min_px` apart.
pub(crate) fn bars_between_labels(px_per_bar: f32, min_px: f32) -> usize {
    let mut bars = 1;
    while (bars as f32) * px_per_bar < min_px {
        bars *= 2;
    }
    bars
}

/// Bars, each with the time it starts at.
pub fn bar_ticks(
    bpm: f64,
    beats_per_bar: u32,
    px_per_beat: f32,
    scroll_x: f32,
    view_w: f32,
) -> Vec<RulerTick> {
    let px_per_bar = (px_per_beat * beats_per_bar as f32).max(0.001);
    let step = bars_between_labels(px_per_bar, theme().timeline.bar_label_w);
    let first = ((scroll_x / px_per_bar).max(0.0) as usize / step) * step;
    let last = first + ((view_w + OVERSCAN) / px_per_bar).ceil() as usize + step;
    (first..=last)
        .step_by(step)
        .map(|bar| {
            let beat = (bar * beats_per_bar as usize) as f64;
            RulerTick {
                x: beat as f32 * px_per_beat - scroll_x,
                major: true,
                label: (bar + 1).to_string().into(),
                detail: Some(format_mm_ss_mmm(beat * 60.0 / bpm).into()),
            }
        })
        .collect()
}

/// Beats, sixteenths, or time down to 0.05 ms, depending on the zoom.
pub fn fine_ticks(
    px_per_beat: f32,
    px_per_sec: f64,
    beats_per_bar: u32,
    scroll_x: f32,
    view_w: f32,
) -> Vec<RulerTick> {
    let beats_per_bar = beats_per_bar.max(1) as usize;
    let end_x = (scroll_x + view_w + OVERSCAN) as f64;
    let tick = |x: f64, major, label: String| RulerTick {
        x: x as f32 - scroll_x,
        major,
        label: label.into(),
        detail: None,
    };
    // Ticks in view, `step_px` apart.
    let in_view = |step_px: f64| {
        let first = (scroll_x as f64 / step_px).max(0.0) as usize;
        first..=((end_x / step_px).ceil() as usize).min(first + MAX_TICKS)
    };

    if px_per_beat >= 600.0 && px_per_sec > 1.0 {
        const STEPS: [f64; 13] = [
            0.5, 0.25, 0.1, 0.05, 0.02, 0.01, 0.005, 0.002, 0.001, 0.0005, 0.0002, 0.0001, 0.00005,
        ];
        let label_w = f64::from(theme().timeline.time_label_w);
        let fits = STEPS.iter().take_while(|&&secs| secs * px_per_sec >= label_w);
        let step = *fits.last().unwrap_or(&STEPS[0]);
        return in_view(step * px_per_sec)
            .map(|i| {
                let secs = i as f64 * step;
                let label = if step < 0.001 {
                    format!("{:.2}ms", secs * 1000.0)
                } else {
                    format_mm_ss_mmm(secs)
                };
                tick(secs * px_per_sec, i % 5 == 0, label)
            })
            .collect();
    }

    let position = |beat: usize| (beat / beats_per_bar + 1, beat % beats_per_bar + 1);
    if px_per_beat >= 160.0 {
        let step_px = px_per_beat as f64 / 4.0;
        return in_view(step_px)
            .map(|i| {
                let (bar, beat) = position(i / 4);
                let label = match i % 4 {
                    0 => format!("{bar}.{beat}"),
                    sixteenth => format!("{bar}.{beat}.{}", sixteenth + 1),
                };
                tick(i as f64 * step_px, i % 4 == 0 && beat == 1, label)
            })
            .collect();
    }

    let step = bars_between_labels(px_per_beat.max(0.001), theme().timeline.beat_label_w);
    let step_px = step as f64 * px_per_beat.max(0.001) as f64;
    in_view(step_px)
        .map(|i| {
            let (bar, beat) = position(i * step);
            tick(i as f64 * step_px, beat == 1, format!("{bar}.{beat}"))
        })
        .collect()
}

type PressHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// Fills its parent.
#[derive(IntoElement)]
pub struct TimeRuler {
    id: ElementId,
    ticks: Vec<RulerTick>,
    label_size: f32,
    playhead_x: Option<f32>,
    cursor: CursorStyle,
    bounds: Option<Rc<Cell<Bounds<Pixels>>>>,
    on_press: Option<PressHandler>,
}

impl TimeRuler {
    pub fn new(id: impl Into<ElementId>, ticks: Vec<RulerTick>) -> Self {
        Self {
            id: id.into(),
            ticks,
            label_size: theme().text.caption,
            playhead_x: None,
            cursor: CursorStyle::PointingHand,
            bounds: None,
            on_press: None,
        }
    }

    pub fn label_size(mut self, size: f32) -> Self {
        self.label_size = size;
        self
    }

    pub fn playhead(mut self, x: Option<f32>) -> Self {
        self.playhead_x = x;
        self
    }

    pub fn cursor(mut self, cursor: CursorStyle) -> Self {
        self.cursor = cursor;
        self
    }

    /// Keep `cell` at where the ruler is in the window.
    pub fn track_bounds(mut self, cell: Rc<Cell<Bounds<Pixels>>>) -> Self {
        self.bounds = Some(cell);
        self
    }

    pub fn on_press(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_press = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for TimeRuler {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let Self { ticks, label_size, playhead_x, bounds: cell, on_press, .. } = self;
        div()
            .id(self.id)
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor(self.cursor)
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                if let Some(ref press) = on_press {
                    press(ev, window, cx);
                }
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        if let Some(cell) = cell {
                            cell.set(bounds);
                        }
                    },
                    move |bounds, _, window, cx| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            paint(bounds, &ticks, label_size, playhead_x, window, cx);
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    ticks: &[RulerTick],
    label_size: f32,
    playhead_x: Option<f32>,
    window: &mut Window,
    cx: &mut App,
) {
    let t = theme();
    let p = &t.colors;
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let line = |x: f32, w: f32, color: u32| {
        fill(Bounds::new(point(px(ox + x), px(oy)), size(px(w), px(h))), rgb(color))
    };
    let line_h = label_size + t.space.s2;
    let text_y = oy + (h - line_h) * 0.5;
    let visible = |tick: &&RulerTick| (-OVERSCAN..=w).contains(&tick.x);
    for tick in ticks.iter().filter(visible) {
        let (line_color, color) = if tick.major {
            (p.border_strong, p.text_primary)
        } else {
            (p.border_faint, p.text_muted)
        };
        window.paint_quad(line(tick.x, t.stroke.thin, line_color));
        let label = shape_line_cached(window, &tick.label, label_size, color, rgb(color).into());
        let label_x = ox + tick.x + t.space.s4;
        let origin = point(px(label_x), px(text_y));
        let _ = label.paint(origin, px(line_h), TextAlign::Left, None, window, cx);
        if let Some(ref detail) = tick.detail {
            paint_text_cached(
                window,
                cx,
                detail,
                t.text.caption,
                p.text_muted,
                rgb(p.text_muted).into(),
                point(px(label_x + f32::from(label.width) + t.space.s4), px(text_y)),
                line_h,
                TextAlign::Left,
                None,
            );
        }
    }
    if let Some(x) = playhead_x.filter(|x| (-4.0..=w + 4.0).contains(x)) {
        window.paint_quad(line(x, t.stroke.thick, p.accent));
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_TICKS, RulerTick, bar_ticks, fine_ticks};

    fn labels(ticks: &[RulerTick]) -> Vec<&str> {
        ticks.iter().map(|tick| tick.label.as_ref()).collect()
    }

    #[test]
    fn bars_are_labelled_as_far_apart_as_they_need() {
        let ticks = bar_ticks(120.0, 4, 30.0, 0.0, 240.0);
        assert_eq!(labels(&ticks)[..3], ["1", "2", "3"]);
        assert_eq!(ticks[1].x, 120.0);
        assert_eq!(ticks[1].detail.as_deref(), Some("00:02.000"));
        // Bars are 20 px wide, so every eighth has a label. The first in view starts before it.
        let ticks = bar_ticks(120.0, 4, 5.0, 170.0, 300.0);
        assert_eq!(labels(&ticks)[..2], ["9", "17"]);
        assert_eq!(ticks[0].x, -10.0);
    }

    #[test]
    fn fine_ticks_go_from_beats_to_milliseconds() {
        let beats = fine_ticks(40.0, 80.0, 3, 0.0, 100.0);
        assert_eq!(labels(&beats)[..4], ["1.1", "1.2", "1.3", "2.1"]);
        assert!(beats[3].major && !beats[1].major);

        let sixteenths = fine_ticks(200.0, 400.0, 4, 100.0, 100.0);
        assert_eq!(labels(&sixteenths)[..3], ["1.1.3", "1.1.4", "1.2"]);
        assert_eq!(sixteenths[0].x, 0.0);

        let time = fine_ticks(20_000.0, 40_000.0, 4, 0.0, 100.0);
        assert_eq!(labels(&time)[..2], ["00:00.000", "00:00.002"]);
        let finest = fine_ticks(1e6, 2e6, 4, 0.0, 100.0);
        assert_eq!(labels(&finest)[..3], ["0.00ms", "0.05ms", "0.10ms"]);
    }

    #[test]
    fn ticks_stay_few_however_the_view_is_zoomed() {
        for px_per_beat in [0.01, 1.0, 40.0, 159.0, 160.0, 599.0, 600.0, 1e6] {
            let ticks = fine_ticks(px_per_beat, px_per_beat as f64 * 2.0, 4, 5_000.0, 3_360.0);
            assert!(!ticks.is_empty() && ticks.len() <= MAX_TICKS + 1, "{px_per_beat}");
        }
    }
}
