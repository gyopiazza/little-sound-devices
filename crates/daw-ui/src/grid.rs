//! Ableton-style musical grid: adaptive (zoom-dependent) or fixed divisions,
//! snap-to-grid state, shared quantization helpers, and the reusable
//! [`GridSelect`] dropdown used by Arrangement, Piano Roll, and Waveform views.
//!
//! All beat values assume one beat == one quarter note (`1/4`).

use std::rc::Rc;

use gpui_kit::{
    component::{
        Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenuItem},
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::theme::StudioPalette;

/// Finest musical division the grid ever resolves to (`1/64` note).
pub const MIN_GRID_BEATS: f64 = daw_core::MIN_LENGTH_BEATS;
/// Minimum on-screen spacing between drawn grid lines; denser fixed grids
/// are drawn coarser (snapping still uses the exact fixed value).
pub const MIN_GRID_LINE_PX: f32 = 6.0;

/// Adaptive grid density (target minimum pixel spacing between grid lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GridDensity {
    Widest,
    Wide,
    Medium,
    Narrow,
    Narrowest,
}

impl GridDensity {
    pub const ALL: [GridDensity; 5] = [
        GridDensity::Widest,
        GridDensity::Wide,
        GridDensity::Medium,
        GridDensity::Narrow,
        GridDensity::Narrowest,
    ];

    pub fn label(self) -> &'static str {
        match self {
            GridDensity::Widest => "Widest",
            GridDensity::Wide => "Wide",
            GridDensity::Medium => "Medium",
            GridDensity::Narrow => "Narrow",
            GridDensity::Narrowest => "Narrowest",
        }
    }

    /// Minimum pixel spacing between adaptive grid lines.
    pub fn min_px(self) -> f32 {
        match self {
            GridDensity::Widest => 128.0,
            GridDensity::Wide => 64.0,
            GridDensity::Medium => 32.0,
            GridDensity::Narrow => 16.0,
            GridDensity::Narrowest => 8.0,
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|d| *d == self).unwrap_or(3)
    }
}

/// Fixed grid division (independent of zoom).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixedGrid {
    Bars8,
    Bars4,
    Bars2,
    Bar1,
    Half,
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
}

impl FixedGrid {
    pub const ALL: [FixedGrid; 9] = [
        FixedGrid::Bars8,
        FixedGrid::Bars4,
        FixedGrid::Bars2,
        FixedGrid::Bar1,
        FixedGrid::Half,
        FixedGrid::Quarter,
        FixedGrid::Eighth,
        FixedGrid::Sixteenth,
        FixedGrid::ThirtySecond,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FixedGrid::Bars8 => "8 Bars",
            FixedGrid::Bars4 => "4 Bars",
            FixedGrid::Bars2 => "2 Bars",
            FixedGrid::Bar1 => "1 Bar",
            FixedGrid::Half => "1/2",
            FixedGrid::Quarter => "1/4",
            FixedGrid::Eighth => "1/8",
            FixedGrid::Sixteenth => "1/16",
            FixedGrid::ThirtySecond => "1/32",
        }
    }

    /// Division length in beats for the given time signature numerator.
    pub fn beats(self, beats_per_bar: u32) -> f64 {
        let bar = beats_per_bar.max(1) as f64;
        match self {
            FixedGrid::Bars8 => bar * 8.0,
            FixedGrid::Bars4 => bar * 4.0,
            FixedGrid::Bars2 => bar * 2.0,
            FixedGrid::Bar1 => bar,
            FixedGrid::Half => 2.0,
            FixedGrid::Quarter => 1.0,
            FixedGrid::Eighth => 0.5,
            FixedGrid::Sixteenth => 0.25,
            FixedGrid::ThirtySecond => 0.125,
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|d| *d == self).unwrap_or(7)
    }
}

/// Adaptive or fixed grid mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GridMode {
    Adaptive(GridDensity),
    Fixed(FixedGrid),
}

/// Per-editor grid configuration (defaults to `Adaptive(Narrow)` with snapping on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GridSettings {
    pub mode: GridMode,
    pub snap: bool,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            mode: GridMode::Adaptive(GridDensity::Narrow),
            snap: true,
        }
    }
}

impl GridSettings {
    /// Effective grid division in beats at the current zoom level.
    pub fn step_beats(&self, px_per_beat: f32, beats_per_bar: u32) -> f64 {
        match self.mode {
            GridMode::Adaptive(d) => {
                adaptive_step(px_per_beat, beats_per_bar, d.min_px(), MIN_GRID_BEATS)
            }
            GridMode::Fixed(f) => f.beats(beats_per_bar),
        }
    }

    /// Snap step in beats, or `0.0` when snapping is effectively disabled.
    /// `invert` flips the snap setting on the fly (modifier key held).
    pub fn snap_beats(&self, px_per_beat: f32, beats_per_bar: u32, invert: bool) -> f64 {
        if self.snap ^ invert {
            self.step_beats(px_per_beat, beats_per_bar)
        } else {
            0.0
        }
    }

    /// Spacing between drawn grid lines: the effective division, coarsened
    /// only when a fixed grid would be denser than [`MIN_GRID_LINE_PX`].
    pub fn line_step_beats(&self, px_per_beat: f32, beats_per_bar: u32) -> f64 {
        let step = self.step_beats(px_per_beat, beats_per_bar);
        if (step as f32) * px_per_beat >= MIN_GRID_LINE_PX {
            return step;
        }
        adaptive_step(px_per_beat, beats_per_bar, MIN_GRID_LINE_PX, step)
    }

    /// Narrow the grid (finer density / smaller fixed division).
    pub fn narrower(self) -> Self {
        let mode = match self.mode {
            GridMode::Adaptive(d) => GridMode::Adaptive(
                GridDensity::ALL[(d.index() + 1).min(GridDensity::ALL.len() - 1)],
            ),
            GridMode::Fixed(f) => {
                GridMode::Fixed(FixedGrid::ALL[(f.index() + 1).min(FixedGrid::ALL.len() - 1)])
            }
        };
        Self { mode, ..self }
    }

    /// Widen the grid (coarser density / larger fixed division).
    pub fn wider(self) -> Self {
        let mode = match self.mode {
            GridMode::Adaptive(d) => {
                GridMode::Adaptive(GridDensity::ALL[d.index().saturating_sub(1)])
            }
            GridMode::Fixed(f) => GridMode::Fixed(FixedGrid::ALL[f.index().saturating_sub(1)]),
        };
        Self { mode, ..self }
    }
}

/// Ascending musical divisions: `1/64 … 1/4`, `1/2` (even meters), then
/// `1, 2, 4, 8 …` bars.
fn for_each_division(beats_per_bar: u32, mut f: impl FnMut(f64) -> bool) {
    let bar = beats_per_bar.max(1) as f64;
    let mut sub = MIN_GRID_BEATS;
    while sub < bar.min(1.0) + 1e-9 {
        if f(sub) {
            return;
        }
        sub *= 2.0;
    }
    if beats_per_bar.is_multiple_of(2) && beats_per_bar > 2 && f(2.0) {
        return;
    }
    let mut bars = 1.0;
    // Bounded (2^12 bars) so degenerate zoom values can never loop forever.
    for _ in 0..13 {
        if f(bar * bars) {
            return;
        }
        bars *= 2.0;
    }
}

/// Smallest musical division `>= min_step` whose on-screen width is at least `min_px`.
pub fn adaptive_step(px_per_beat: f32, beats_per_bar: u32, min_px: f32, min_step: f64) -> f64 {
    let ppb = px_per_beat.max(1e-3) as f64;
    let mut chosen = min_step.max(MIN_GRID_BEATS);
    let mut found = false;
    for_each_division(beats_per_bar, |d| {
        chosen = d;
        if d + 1e-9 >= min_step && d * ppb >= min_px as f64 {
            found = true;
            return true;
        }
        false
    });
    if found { chosen } else { chosen.max(min_step) }
}

/// Human-readable division label (`1/16`, `1/2`, `1 Bar`, `4 Bars`).
pub fn grid_label(step_beats: f64, beats_per_bar: u32) -> String {
    let bar = beats_per_bar.max(1) as f64;
    if step_beats + 1e-9 >= bar {
        let bars = step_beats / bar;
        if (bars - bars.round()).abs() < 1e-6 {
            let n = bars.round() as u64;
            return if n == 1 {
                "1 Bar".into()
            } else {
                format!("{n} Bars")
            };
        }
    }
    let denom = 4.0 / step_beats.max(1e-9);
    if (denom - denom.round()).abs() < 1e-6 && denom >= 1.0 {
        return format!("1/{}", denom.round() as u64);
    }
    if (step_beats - step_beats.round()).abs() < 1e-6 {
        return format!("{}/4", step_beats.round() as u64);
    }
    format!("{step_beats:.3}b")
}

/// Minimum on-screen width of one zebra band; at tighter zooms bands span
/// 2, 4, 8… bars so the alternation never turns into flicker.
const MIN_ZEBRA_BAND_PX: f32 = 24.0;

/// Visible shaded (odd) bands of an alternating "zebra" bar background, as
/// `(x, width)` in view-local pixels. A band is one bar, widened to a
/// power-of-two number of bars when bars are narrower than 24px.
pub fn zebra_bar_bands(
    px_per_beat: f32,
    beats_per_bar: u32,
    scroll_x: f32,
    view_w: f32,
) -> impl Iterator<Item = (f32, f32)> {
    let bar_px = px_per_beat.max(1e-3) * beats_per_bar.max(1) as f32;
    let mut band_px = bar_px;
    while band_px < MIN_ZEBRA_BAND_PX {
        band_px *= 2.0;
    }
    let first = (scroll_x.max(0.0) / band_px).floor() as usize;
    let last = ((scroll_x + view_w) / band_px).ceil().max(0.0) as usize;
    (first..=last)
        .filter(|i| i % 2 == 1)
        .map(move |i| (i as f32 * band_px - scroll_x, band_px))
        .filter(move |&(x, w)| x + w > 0.0 && x < view_w)
}

/// Shared timeline background painter: optional base fill, zebra bar columns
/// ([`zebra_bar_bands`] + `palette.bar_shade`), then bar/beat/sub grid lines.
///
/// Every timeline (arrangement lanes, audio detail, piano roll) paints through
/// this so the columns and lines look identical everywhere. `bounds` is the
/// timeline area; `scroll_x` is the view's horizontal scroll in pixels and
/// `line_step_beats` the effective grid-line spacing.
#[allow(clippy::too_many_arguments)]
pub fn paint_timeline_grid(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    base: Option<Rgba>,
    px_per_beat: f32,
    beats_per_bar: u32,
    scroll_x: f32,
    line_step_beats: f64,
    palette: &StudioPalette,
) {
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if let Some(base) = base {
        window.paint_quad(fill(bounds, base));
    }
    let shade = rgba(palette.bar_shade);
    for (bx, bw) in zebra_bar_bands(px_per_beat, beats_per_bar, scroll_x, w) {
        let l = bx.max(0.0);
        let r = (bx + bw).min(w);
        window.paint_quad(fill(
            Bounds::new(point(px(ox + l), px(oy)), size(px(r - l), px(h))),
            shade,
        ));
    }
    let ppb = px_per_beat.max(1e-3) as f64;
    let step = line_step_beats.max(MIN_GRID_BEATS);
    let first = ((scroll_x.max(0.0) as f64 / ppb) / step).floor() as usize;
    let last = (((scroll_x + w) as f64 / ppb) / step).ceil() as usize;
    for idx in first..=last.min(first + 4096) {
        let beat = idx as f64 * step;
        let gx = (beat * ppb) as f32 - scroll_x;
        if gx < 0.0 || gx > w {
            continue;
        }
        window.paint_quad(fill(
            Bounds::new(point(px(ox + gx), px(oy)), size(px(1.0), px(h))),
            palette.grid_line(grid_line_kind(beat, beats_per_bar)),
        ));
    }
}

/// Visual weight of a grid line at `beat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridLineKind {
    Bar,
    Beat,
    Sub,
}

pub fn grid_line_kind(beat: f64, beats_per_bar: u32) -> GridLineKind {
    let bar = beats_per_bar.max(1) as f64;
    let on = |v: f64, m: f64| {
        let r = v.rem_euclid(m);
        r < 1e-6 || (m - r) < 1e-6
    };
    if on(beat, bar) {
        GridLineKind::Bar
    } else if on(beat, 1.0) {
        GridLineKind::Beat
    } else {
        GridLineKind::Sub
    }
}

/// Snap `value` to the nearest multiple of `snap` (identity when `snap <= 0`).
#[inline]
pub fn snap_to_grid(value: f64, snap: f64) -> f64 {
    if snap > 0.0 {
        (value / snap).round() * snap
    } else {
        value
    }
}

/// Snap `value` up to the next multiple of `snap` (identity when `snap <= 0`).
#[inline]
pub fn snap_to_grid_ceil(value: f64, snap: f64) -> f64 {
    if snap > 0.0 {
        (value / snap - 1e-9).ceil() * snap
    } else {
        value
    }
}

/// Snap `value` down to a multiple of `snap` (identity when `snap <= 0`).
#[inline]
pub fn snap_to_grid_floor(value: f64, snap: f64) -> f64 {
    if snap > 0.0 {
        (value / snap + 1e-9).floor() * snap
    } else {
        value
    }
}

/// Minimum edit length: one snap step, or a `1/64` note when snapping is off.
#[inline]
pub fn min_length(snap: f64) -> f64 {
    if snap > 0.0 { snap } else { MIN_GRID_BEATS }
}

type GridChangeHandler = Rc<dyn Fn(GridSettings, &mut Window, &mut App) + 'static>;

/// Compact grid select (`Grid 1/16 ▾`) opening an Ableton-style menu:
/// Snap to Grid, Adaptive Grid densities, and Fixed Grid divisions.
#[derive(IntoElement)]
pub struct GridSelect {
    id: ElementId,
    settings: GridSettings,
    step_beats: f64,
    beats_per_bar: u32,
    snap_shortcut: Option<SharedString>,
    palette: StudioPalette,
    on_change: Option<GridChangeHandler>,
}

impl GridSelect {
    /// `step_beats` is the effective division at the current zoom (shown in the trigger).
    pub fn new(
        id: impl Into<ElementId>,
        settings: GridSettings,
        step_beats: f64,
        beats_per_bar: u32,
    ) -> Self {
        Self {
            id: id.into(),
            settings,
            step_beats,
            beats_per_bar,
            snap_shortcut: None,
            palette: StudioPalette::DARK,
            on_change: None,
        }
    }

    /// Shortcut hint displayed next to "Snap to Grid" (e.g. `⌘4`).
    pub fn snap_shortcut(mut self, hint: impl Into<SharedString>) -> Self {
        self.snap_shortcut = Some(hint.into());
        self
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }

    pub fn on_change(
        mut self,
        handler: impl Fn(GridSettings, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for GridSelect {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let settings = self.settings;
        let on_change = self.on_change;
        let shortcut = self.snap_shortcut;
        let p = self.palette;
        let value = grid_label(self.step_beats, self.beats_per_bar);
        let label = if settings.snap {
            format!("Grid {value}")
        } else {
            format!("Grid {value} · Snap Off")
        };

        Button::new(self.id)
            .ghost()
            .xsmall()
            .dropdown_caret(true)
            .label(label)
            .dropdown_menu(move |menu, _window, _cx| {
                let emit = |next: GridSettings| {
                    let cb = on_change.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        if let Some(cb) = cb.as_ref() {
                            cb(next, window, cx);
                        }
                    }
                };

                let snap_hint = shortcut.clone();
                let mut menu = menu.min_w(px(170.0)).item(
                    PopupMenuItem::element(move |_w, _cx| {
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(16.0))
                            .child("Snap to Grid")
                            .when_some(snap_hint.clone(), |el, hint| {
                                el.child(div().text_color(rgb(p.text_muted)).child(hint))
                            })
                    })
                    .checked(settings.snap)
                    .on_click(emit(GridSettings {
                        snap: !settings.snap,
                        ..settings
                    })),
                );

                menu = menu.separator().label("Adaptive Grid");
                for d in GridDensity::ALL {
                    menu = menu.item(
                        PopupMenuItem::new(d.label())
                            .checked(settings.mode == GridMode::Adaptive(d))
                            .on_click(emit(GridSettings {
                                mode: GridMode::Adaptive(d),
                                ..settings
                            })),
                    );
                }

                menu = menu.separator().label("Fixed Grid");
                for f in FixedGrid::ALL {
                    menu = menu.item(
                        PopupMenuItem::new(f.label())
                            .checked(settings.mode == GridMode::Fixed(f))
                            .on_click(emit(GridSettings {
                                mode: GridMode::Fixed(f),
                                ..settings
                            })),
                    );
                }
                menu
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FixedGrid, GridDensity, GridLineKind, GridMode, GridSettings, MIN_GRID_BEATS, grid_label,
        grid_line_kind, min_length, snap_to_grid, snap_to_grid_ceil, snap_to_grid_floor,
    };

    #[test]
    fn default_is_adaptive_narrow_with_snap() {
        let g = GridSettings::default();
        assert_eq!(g.mode, GridMode::Adaptive(GridDensity::Narrow));
        assert!(g.snap);
    }

    #[test]
    fn adaptive_step_follows_zoom() {
        let g = GridSettings::default(); // Narrow: >= 16px
        assert_eq!(g.step_beats(64.0, 4), 0.25); // 16px -> 1/16
        assert_eq!(g.step_beats(36.0, 4), 0.5); // 18px -> 1/8
        assert_eq!(g.step_beats(8.0, 4), 2.0); // 16px -> 1/2
        assert_eq!(g.step_beats(2.0, 4), 8.0); // 16px -> 2 bars
        assert_eq!(g.step_beats(4000.0, 4), MIN_GRID_BEATS); // clamps at 1/64
    }

    #[test]
    fn density_changes_step() {
        let ppb = 36.0;
        let step = |d| {
            GridSettings {
                mode: GridMode::Adaptive(d),
                snap: true,
            }
            .step_beats(ppb, 4)
        };
        assert_eq!(step(GridDensity::Narrowest), 0.25);
        assert_eq!(step(GridDensity::Narrow), 0.5);
        assert_eq!(step(GridDensity::Medium), 1.0);
        assert_eq!(step(GridDensity::Wide), 2.0);
        assert_eq!(step(GridDensity::Widest), 4.0);
    }

    #[test]
    fn odd_meters_skip_half_note_and_use_bars() {
        let g = GridSettings {
            mode: GridMode::Adaptive(GridDensity::Medium),
            snap: true,
        };
        // 3/4 at 12 px/beat: 1/4 = 12px < 32 -> 1 bar (3 beats, 36px)
        assert_eq!(g.step_beats(12.0, 3), 3.0);
        assert_eq!(grid_label(3.0, 3), "1 Bar");
    }

    #[test]
    fn fixed_grid_is_zoom_independent_but_draws_coarser_when_dense() {
        let g = GridSettings {
            mode: GridMode::Fixed(FixedGrid::ThirtySecond),
            snap: true,
        };
        assert_eq!(g.step_beats(8.0, 4), 0.125);
        assert_eq!(g.step_beats(400.0, 4), 0.125);
        // 0.125 * 8 = 1px -> drawn at 1 beat (8px >= 6px)
        assert_eq!(g.line_step_beats(8.0, 4), 1.0);
        assert_eq!(g.line_step_beats(400.0, 4), 0.125);
        assert_eq!(
            GridSettings {
                mode: GridMode::Fixed(FixedGrid::Bars2),
                snap: true
            }
            .step_beats(10.0, 4),
            8.0
        );
    }

    #[test]
    fn snap_inversion() {
        let on = GridSettings::default();
        let off = GridSettings { snap: false, ..on };
        assert_eq!(on.snap_beats(64.0, 4, false), 0.25);
        assert_eq!(on.snap_beats(64.0, 4, true), 0.0);
        assert_eq!(off.snap_beats(64.0, 4, false), 0.0);
        assert_eq!(off.snap_beats(64.0, 4, true), 0.25);
    }

    #[test]
    fn narrower_wider_clamp() {
        let g = GridSettings::default();
        assert_eq!(
            g.narrower().mode,
            GridMode::Adaptive(GridDensity::Narrowest)
        );
        assert_eq!(
            g.narrower().narrower().mode,
            GridMode::Adaptive(GridDensity::Narrowest)
        );
        assert_eq!(
            g.wider().wider().wider().wider().mode,
            GridMode::Adaptive(GridDensity::Widest)
        );
        let f = GridSettings {
            mode: GridMode::Fixed(FixedGrid::Bars8),
            snap: true,
        };
        assert_eq!(f.wider().mode, GridMode::Fixed(FixedGrid::Bars8));
        assert_eq!(f.narrower().mode, GridMode::Fixed(FixedGrid::Bars4));
    }

    #[test]
    fn labels() {
        assert_eq!(grid_label(0.25, 4), "1/16");
        assert_eq!(grid_label(0.0625, 4), "1/64");
        assert_eq!(grid_label(2.0, 4), "1/2");
        assert_eq!(grid_label(4.0, 4), "1 Bar");
        assert_eq!(grid_label(16.0, 4), "4 Bars");
    }

    #[test]
    fn quantize_helpers() {
        assert_eq!(snap_to_grid(1.3, 0.5), 1.5);
        assert_eq!(snap_to_grid(1.3, 0.0), 1.3);
        assert_eq!(snap_to_grid_ceil(1.1, 0.5), 1.5);
        assert_eq!(snap_to_grid_ceil(1.5, 0.5), 1.5);
        assert_eq!(snap_to_grid_floor(1.4, 0.5), 1.0);
        assert_eq!(min_length(0.0), MIN_GRID_BEATS);
        assert_eq!(grid_line_kind(4.0, 4), GridLineKind::Bar);
        assert_eq!(grid_line_kind(3.0, 4), GridLineKind::Beat);
    }

    #[test]
    fn zebra_bands_alternate_bars_and_widen_when_dense() {
        // 4/4 at 10 px/beat: 40px bars, odd bars shaded.
        let bands: Vec<_> = super::zebra_bar_bands(10.0, 4, 0.0, 200.0).collect();
        assert_eq!(bands, vec![(40.0, 40.0), (120.0, 40.0)]);
        // 4/4 at 2 px/beat: 8px bars -> 32px (4-bar) bands.
        let bands: Vec<_> = super::zebra_bar_bands(2.0, 4, 0.0, 100.0).collect();
        assert_eq!(bands, vec![(32.0, 32.0), (96.0, 32.0)]);
        // Scrolled: positions are view-local.
        let bands: Vec<_> = super::zebra_bar_bands(10.0, 4, 50.0, 100.0).collect();
        assert_eq!(bands, vec![(-10.0, 40.0), (70.0, 40.0)]);
        assert_eq!(grid_line_kind(3.5, 4), GridLineKind::Sub);
    }
}
