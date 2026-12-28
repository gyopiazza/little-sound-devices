//! Clip bars: which clips the Piano Roll edits together, and where they repeat.

use daw_core::{ClipId, DawHost, TrackColor, TrackId};
use daw_ui::{
    RegionHandle, RegionHandles, RegionPress, TogglePill, is_pan_mod, paint_rect,
    paint_region_marker_triangle, theme, tint, track_rgb,
};
use gpui_kit::{
    component::menu::{ContextMenuExt as _, PopupMenuItem},
    *,
};

use crate::app::{ActivePanel, DawApp, EditedClip};
use crate::ui::widgets::{UNMEASURED_W, measured_or};

/// The bar of a clip, in pixels from the left of the lane.
#[derive(Clone, Copy)]
struct ClipBar {
    clip: (TrackId, ClipId),
    /// `None` if it makes way for the active clip.
    color: Option<TrackColor>,
    row: f32,
    /// What the clip takes up of the arrangement.
    span: (f32, f32),
    region: (f32, f32),
    is_active: bool,
    is_selected: bool,
}

impl ClipBar {
    /// Clips on a track may share a region, such as the parts of a split clip. So a marker outside
    /// of its bar only shows for the active clip.
    fn shows_marker(&self, x: f32) -> bool {
        self.is_active || (self.span.0 - 1.0..=self.span.1 + 1.0).contains(&x)
    }

    fn paint(&self, lane: Bounds<Pixels>, height: f32, window: &mut Window) {
        let t = theme();
        let (left, w) = (f32::from(lane.origin.x), f32::from(lane.size.width));
        let top = f32::from(lane.origin.y) + self.row * height;
        // Leaves a dark line to the next bar.
        let height = height - t.stroke.thin;
        let mut rect = |(from, to): (f32, f32), y: f32, h: f32, color: Rgba| {
            let (from, to) = (from.max(0.0), to.min(w));
            if to > from {
                paint_rect(window, left + from, y, to - from, h, color);
            }
        };
        let span = (self.span.0, self.span.1 - t.stroke.thin);
        rect(span, top, height, self.color.map_or(rgb(t.colors.clip_receded), track_rgb));
        if self.is_selected {
            let edge = t.stroke.thick.min(height / 4.0);
            let inside = (span.0 + edge, span.1 - edge);
            rect(inside, top + edge, height - 2.0 * edge, rgb(t.colors.bg_inset));
        } else {
            let repeats = (self.region.1.max(span.0), span.1);
            rect(repeats, top, height, tint(t.colors.shade, t.opacity.outside_shade));
        }
        for (x, is_start) in [(self.region.0, true), (self.region.1, false)] {
            let marker_w = t.timeline.handle_w;
            if !self.shows_marker(x) || x < -marker_w || x > w + marker_w {
                continue;
            }
            // Bright with a dark edge, to be seen on every colour.
            let edge = t.stroke.thin.min(height / 8.0);
            let bright = self.color.map_or(t.colors.text_muted, |_| t.colors.bright);
            let inner = if is_start { x + edge } else { x - edge };
            let (dark, bright) = (rgb(t.colors.bg_inset).into(), rgb(bright).into());
            paint_region_marker_triangle(left + x, top, marker_w, height, is_start, dark, window);
            paint_region_marker_triangle(
                left + inner,
                top + 2.0 * edge,
                marker_w - 4.0 * edge,
                height - 4.0 * edge,
                is_start,
                bright,
                window,
            );
        }
    }
}

/// The lane with the clip bars, a row for each track.
pub(super) fn render_clip_bars<H: DawHost>(
    app: &DawApp<H>,
    clips: &[EditedClip],
    view_w: f32,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    let (view, view_w) = (&app.detail.view, measured_or(view_w, UNMEASURED_W));
    let x_of = |beat: f64| beat as f32 * view.px_per_beat - view.scroll_x;
    let height = app.clip_bar_h();
    let (rows, selected) = (app.clip_bar_rows(), app.selected_clip_bars());
    // That of the active clip comes last, in front of the others.
    let bars: Vec<ClipBar> = clips
        .iter()
        .rev()
        .map(|clip| {
            let (start, end) = clip.span();
            let region = clip.region();
            ClipBar {
                clip: clip.id(),
                color: app.bar_color(clip),
                row: rows.iter().position(|&id| id == clip.track_id).unwrap_or(0) as f32,
                span: (x_of(start), x_of(end)),
                region: (x_of(region.0), x_of(region.1)),
                is_active: clip.is_active,
                is_selected: selected.contains(&clip.id()),
            }
        })
        .collect();

    let markers = |bar: &ClipBar, region: (f32, f32), lane_w: f32, cx: &mut Context<DawApp<H>>| {
        let clip = bar.clip;
        let on_press = cx.processor(move |this: &mut DawApp<H>, press: RegionPress, _w, cx| {
            this.press_clip_bar(clip, press.handle, &press.event, cx);
        });
        RegionHandles::new(("clip-region", clip.1.0), region, lane_w, on_press).ends_only()
    };
    let row_el = |bar: &ClipBar| div().absolute().top(px(bar.row * height)).h(px(height));
    let visible = bars.iter().filter(|bar| bar.span.1 > 0.0 && bar.span.0 < view_w);
    let bar_els: Vec<_> = visible
        .map(|bar| {
            let clip = bar.clip;
            let (left, right) = (bar.span.0.max(0.0), bar.span.1.min(view_w));
            let region = (bar.region.0 - left, bar.region.1 - left);
            let app = cx.entity().downgrade();
            row_el(bar)
                .id(("clip-bar", clip.1.0))
                .left(px(left))
                .w(px(right - left))
                .overflow_hidden()
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _w, cx| {
                    this.hover_clip_bar(clip, *hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        if is_pan_mod(&ev.modifiers) {
                            this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                        } else {
                            this.press_clip_bar(clip, RegionHandle::Whole, ev, cx);
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _: &MouseDownEvent, _w, cx| {
                        this.right_press_clip_bar(clip, cx);
                    }),
                )
                .children((!bar.is_active).then(|| markers(bar, region, right - left, cx)))
                .context_menu(move |menu, _w, _cx| {
                    let app = app.clone();
                    menu.item(PopupMenuItem::new("Duplicate").on_click(move |_, _w, cx| {
                        let _ = app.update(cx, |app, cx| app.duplicate_selection(cx));
                    }))
                })
        })
        .collect();
    let active = bars.iter().find(|bar| bar.is_active);
    let active_markers = active
        .map(|bar| row_el(bar).left_0().right_0().child(markers(bar, bar.region, view_w, cx)));

    div()
        .id("clip-bars")
        .flex_none()
        .relative()
        .h(px(clip_bars_h(app)))
        .w_full()
        .overflow_hidden()
        .bg(rgb(t.colors.bg_ruler))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _: &MouseDownEvent, _w, cx| this.deselect_clip_bars(cx)),
        )
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        for bar in &bars {
                            bar.paint(bounds, height, window);
                        }
                    });
                },
            )
            .size_full(),
        )
        .children(bar_els)
        .children(active_markers)
}

/// What the clip bars are resized by. It takes no room of its own, but lies over the Scrub Area.
pub(super) fn render_clip_bars_edge<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    div()
        .id("clip-bars-edge")
        .absolute()
        .top(px(t.timeline.ruler_h + clip_bars_h(app)))
        .w_full()
        .h(px(t.clip_detail.bars_edge_h))
        .cursor_ns_resize()
        .hover(|s| s.bg(rgb(t.colors.bg_ruler_hover)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.start_resize_clip_bars(ev.position.y, cx);
            }),
        )
}

/// Whether `y` in the window is that of a clip bar, or of the edge below them.
pub(super) fn is_over_clip_bars<H: DawHost>(app: &DawApp<H>, y: Pixels) -> bool {
    let bottom = app.detail.bounds.get().origin.y - px(theme().timeline.lane_h);
    let edge = px(theme().clip_detail.bars_edge_h);
    (bottom - px(clip_bars_h(app))..bottom + edge).contains(&y)
}

/// Height of all rows of clip bars.
pub(super) fn clip_bars_h<H: DawHost>(app: &DawApp<H>) -> f32 {
    app.clip_bar_h() * app.clip_bar_rows().len() as f32
}

/// Left of the clip bars and the title bar.
pub(super) fn render_clip_bars_gutter<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let t = theme();
    div()
        .flex_none()
        .h(px(clip_bars_h(app) + t.timeline.lane_h))
        .w_full()
        .p(px(t.space.s4))
        .bg(rgb(t.colors.bg_ruler))
        .border_r(px(t.stroke.thin))
        .border_b(px(t.stroke.thin))
        .border_color(rgb(t.colors.border))
        .child(
            TogglePill::new("detail-focus-mode", "Focus", app.focus_mode)
                .quiet()
                .width(t.clip_detail.gutter_w - 2.0 * t.space.s4 - t.stroke.thin)
                .on_click(cx.listener(|this, _, _w, cx| {
                    this.activate_panel(ActivePanel::ClipDetail, cx);
                    this.toggle_focus_mode(cx);
                })),
        )
}

/// Which clip the Clip Detail is about, or whose bar is pointed at. It lies over the Scrub Area.
pub(super) fn render_title_bar(clip: &EditedClip) -> impl IntoElement + use<> {
    let t = theme();
    div()
        .absolute()
        .top_0()
        .left_0()
        .h_full()
        .px(px(t.space.s8))
        .flex()
        .items_center()
        .gap(px(t.space.s4))
        .text_size(px(t.text.label))
        .text_color(rgb(t.colors.text_primary))
        .child(
            div().flex_none().size(px(t.parts.dot)).rounded_full().bg(track_rgb(clip.track.color)),
        )
        .child(clip.title().to_string())
}
