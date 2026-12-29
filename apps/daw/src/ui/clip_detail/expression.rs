//! The envelopes of notes: Pitch Bend over the notes in the grid, Slide and Pressure in lanes.

use std::cell::Cell;
use std::rc::Rc;

use daw_core::{DawHost, ExpressionKind, ExpressionPoint, MidiNote, NoteKey};
use daw_ui::{Chooser, MenuGroup as _, is_pan_mod, paint_envelope_point, paint_playhead, theme};
use gpui_kit::{component::menu::PopupMenuItem, *};

use super::{LaneBackdrop, lane_frame, note_name, paint_lane_readout, paint_value_pill};
use crate::app::{
    ActivePanel, DawApp, EnvelopePart, EnvelopeScale, EnvelopeTarget, MidiLane, editable_points,
    envelope_label, has_envelope, point_size,
};
use crate::ui::widgets::{UNMEASURED_W, measured_or, value_menu};

/// The menu that shows and hides what MPE adds to the notes.
pub(super) fn expression_menu<H: DawHost>(cx: &Context<DawApp<H>>) -> Div {
    value_menu(
        Chooser::new("detail-expression", "Expression"),
        cx,
        |app, cx| app.activate_panel(ActivePanel::ClipDetail, cx),
        |menu, app, entity| {
            menu.group(MidiLane::EXPRESSION.map(|lane| {
                let entity = entity.clone();
                PopupMenuItem::new(lane.label()).checked(app.midi_lanes.get(lane).shown).on_click(
                    move |_, _w, cx| {
                        let _ = entity.update(cx, |app, cx| app.toggle_midi_lane(lane, cx));
                    },
                )
            }))
        },
    )
}

/// What a press would do to the envelope of a kind under the pointer. Same as over automation.
pub(super) fn envelope_cursor<H: DawHost>(
    app: &DawApp<H>,
    kind: ExpressionKind,
) -> Option<CursorStyle> {
    let target = app.hover.envelope.filter(|target| target.kind == kind)?;
    Some(match target.part {
        EnvelopePart::Point(_) => CursorStyle::OpenHand,
        _ if app.is_drawing() => CursorStyle::Crosshair,
        EnvelopePart::Line => CursorStyle::Crosshair,
        EnvelopePart::Segment(_) => CursorStyle::ResizeUpDown,
    })
}

struct ShownEnvelope {
    note: MidiNote,
    /// In the Clip Detail.
    start: f64,
    end: f64,
    /// This is about another note: in a lane one that is edited here, as it is selected, and in the
    /// grid the one that is pointed at, or else those selected.
    is_behind: bool,
    is_pointed: bool,
}

/// The envelopes of a kind that are in view.
pub(super) struct Envelopes {
    pub scale: EnvelopeScale,
    notes: Vec<ShownEnvelope>,
    /// The value under the pointer, with its pitch and its beat in the Clip Detail.
    pointed: Option<(SharedString, u8, f64, f32)>,
}

impl Envelopes {
    pub fn new<H: DawHost>(app: &DawApp<H>, kind: ExpressionKind) -> Self {
        let scale = app.envelope_scale(kind);
        let from = f64::from(scale.scroll_x / scale.px_per_beat);
        // A project may open with envelopes shown, before anything has a size.
        let width = measured_or(f32::from(scale.bounds.size.width), UNMEASURED_W);
        let to = from + f64::from(width / scale.px_per_beat);
        let is_in_view = |(start, end): (f64, f64)| end >= from && start <= to;
        let shown = || {
            let notes = app.envelope_notes(kind);
            notes.filter(|&(_, note, span)| is_in_view(span) && has_envelope(note, kind))
        };
        let is_selected = |key: &NoteKey| app.selection.notes.contains(key);
        let in_grid = kind == ExpressionKind::PitchBend;
        let selected = || shown().filter(|(key, ..)| is_selected(key));
        // The lines of the grid are far from their notes, among those of others.
        let pointed_note = in_grid.then(|| app.pointed_bend()).flatten();
        let has_selected = in_grid && selected().next().is_some();
        let in_front: Vec<(f64, f64)> =
            if in_grid { Vec::new() } else { selected().map(|(.., span)| span).collect() };
        let notes = shown()
            .map(|(key, note, (start, end))| ShownEnvelope {
                note: note.clone(),
                start,
                end,
                is_behind: match pointed_note {
                    Some(pointed) => pointed != key,
                    None if is_selected(&key) => false,
                    None => has_selected || in_front.iter().any(|&(a, b)| a < end && b > start),
                },
                is_pointed: pointed_note == Some(key),
            })
            .collect();
        let pointed = app.hover.envelope.filter(|target| target.kind == kind).and_then(|target| {
            let EnvelopeTarget { key, part, beat, .. } = target;
            let note = app.project.midi_note(key)?;
            let value = match part {
                EnvelopePart::Point(index) => note.expression_points(kind).get(index)?.value,
                EnvelopePart::Line | EnvelopePart::Segment(_) => note.expression_at(kind, beat),
            };
            let at = app.detail_offset(key.track_id, key.clip_id) + note.start_beat + beat;
            let mut label = envelope_label(kind, value);
            let sounds_as = f32::from(note.pitch) + value;
            if in_grid && value.fract() == 0.0 && (0.0..=127.0).contains(&sounds_as) {
                label = format!("{value:+.0} · {}", note_name(sounds_as as u8));
            }
            Some((label.into(), note.pitch, at, value))
        });
        Self { scale, notes, pointed }
    }

    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let t = theme();
        let scale = EnvelopeScale { bounds, ..self.scale };
        let color: Hsla = rgb(t.colors.expression).into();
        let behind = color.opacity(t.opacity.outside_values);
        let inside: Hsla = rgb(t.colors.bg_inset).into();
        let in_grid = scale.kind == ExpressionKind::PitchBend;

        if in_grid {
            self.paint_links(&scale, window);
        }
        // Its edge keeps it apart from notes of any color, which still show where it is dense.
        let line_w = if in_grid { t.piano_roll.bend_line } else { t.stroke.thick };
        let edge_color = inside.opacity(t.opacity.bend_edge);
        let edge = in_grid.then_some((line_w + 2.0 * t.stroke.thin, edge_color, false));
        let lines = [(line_w, behind, true), (line_w, color, false)];
        for (width, color, is_behind) in edge.into_iter().chain(lines) {
            let mut line = Line::new(px(width), color);
            for shown in self.notes.iter().filter(|shown| shown.is_behind == is_behind) {
                shown.trace(&scale, &mut line, window);
            }
            line.paint(window);
        }
        for ShownEnvelope { note, start, end, is_behind, .. } in &self.notes {
            let points = note.expression_points(scale.kind);
            let color = if *is_behind { behind } else { color };
            for ExpressionPoint { beat, value } in
                editable_points(note, scale.kind, scale.px_per_beat).map(|index| points[index])
            {
                let at = start + beat;
                let Some(x) = scale.point_x(at) else { continue };
                let center = point(px(x), px(scale.y_of(note.pitch, value)));
                if at <= *end && bounds.contains(&center) {
                    let size = point_size(scale.kind);
                    if in_grid && !is_behind {
                        let ring = px(size * 0.5 + t.stroke.thin);
                        let bounds = Bounds::centered_at(center, gpui_kit::size(ring * 2.0, ring * 2.0));
                        window.paint_quad(fill(bounds, edge_color).corner_radii(ring));
                    }
                    paint_envelope_point(window, center, size, color, inside);
                }
            }
        }
        if let Some((label, pitch, beat, value)) = &self.pointed {
            if in_grid {
                // Beside the pointer, but within the grid.
                let size = size(px(t.piano_roll.value_w), px(t.control.small));
                let at = point(px(scale.x_of(*beat)), px(scale.y_of(*pitch, *value)));
                let gap = px(t.space.s8);
                let place = at + point(gap, -gap - size.height);
                let last = bounds.bottom_right() - point(size.width, size.height);
                paint_value_pill(window, cx, place.min(&last).max(&bounds.origin), label);
            } else {
                paint_lane_readout(window, cx, bounds, label);
            }
        }
    }

    /// Show which note each Pitch Bend belongs to: a stem where the line starts away from its note,
    /// and for the one that is pointed at an outline and all that is between the two.
    fn paint_links(&self, scale: &EnvelopeScale, window: &mut Window) {
        let t = theme();
        let color: Hsla = rgb(t.colors.expression).into();
        let row_h = t.piano_roll.row_h;
        for shown in &self.notes {
            let ShownEnvelope { note, start, end, is_behind, is_pointed } = shown;
            let (left, middle) = (scale.x_of(*start), scale.y_of(note.pitch, 0.0));
            let first = scale.y_of(note.pitch, note.expression_at(scale.kind, 0.0));
            let length = (first - middle).abs() - row_h * 0.5;
            if length > 0.0 {
                let top = if first < middle { first } else { middle + row_h * 0.5 };
                let stem = Bounds::new(
                    point(px(left - t.stroke.thick * 0.5), px(top)),
                    size(px(t.stroke.thick), px(length)),
                );
                let opacity = if *is_behind { t.opacity.outside_values } else { 1.0 };
                window.paint_quad(fill(stem, color.opacity(opacity)));
            }
            if !is_pointed {
                continue;
            }
            if let Some(points) = shown.points_in_view(scale) {
                let mut area = PathBuilder::fill();
                let mut last = None;
                let mut count = 0;
                decimate(points, |(x, y)| {
                    if last.is_none() {
                        area.move_to(point(px(x), px(middle)));
                    }
                    count += 1;
                    area.line_to(point(px(x), px(y)));
                    last = Some(x);
                });
                if let Some(x) = last.filter(|_| count <= Line::MAX_POINTS) {
                    area.line_to(point(px(x), px(middle)));
                    area.close();
                    if let Ok(area) = area.build() {
                        window.paint_path(area, color.opacity(t.opacity.note_hover));
                    }
                }
            }
            let body = Bounds::new(
                point(px(left), px(middle - row_h * 0.5)),
                size(px(scale.x_of(*end) - left), px(row_h)),
            );
            let mut outline = fill(body, transparent_black());
            outline.corner_radii = Corners::all(px(t.radius.small));
            outline.border_widths = Edges::all(px(t.stroke.thick));
            outline.border_color = color;
            window.paint_quad(outline);
        }
    }
}

impl ShownEnvelope {
    /// The part of the envelope that is in view, from left to right.
    fn points_in_view(
        &self,
        scale: &EnvelopeScale,
    ) -> Option<impl Iterator<Item = (f32, f32)> + Clone> {
        let from = self.start.max(scale.beat_at(scale.bounds.left())) - self.start;
        let to = self.end.min(scale.beat_at(scale.bounds.right())) - self.start;
        if to <= from {
            return None;
        }
        let points = self.note.expression_points(scale.kind);
        let first = points.partition_point(|p| p.beat < from);
        let end = points.partition_point(|p| p.beat <= to);
        let edge = |beat| ExpressionPoint { beat, value: self.note.expression_at(scale.kind, beat) };
        // At a jump, the value before it comes from the points.
        let start = (first == end || points[first].beat > from).then(|| edge(from));
        let last = (first == end || points[end - 1].beat < to).then(|| edge(to));
        let (scale, start_beat, pitch) = (*scale, self.start, self.note.pitch);
        let shown = start.into_iter().chain(points[first..end].iter().copied()).chain(last);
        Some(shown.map(move |p| (scale.x_of(start_beat + p.beat), scale.y_of(pitch, p.value))))
    }

    /// Add the part of the envelope that is in view to `line`.
    fn trace(&self, scale: &EnvelopeScale, line: &mut Line, window: &mut Window) {
        let Some(shown) = self.points_in_view(scale) else {
            return;
        };
        let (top, bottom) = shown
            .clone()
            .fold((f32::MAX, f32::MIN), |(top, bottom), (_, y)| (top.min(y), bottom.max(y)));
        if px(bottom) + line.width < scale.bounds.top() || px(top) - line.width > scale.bounds.bottom() {
            return;
        }
        let mut is_first = true;
        decimate(shown, |(x, y)| {
            line.add(point(px(x), px(y)), std::mem::take(&mut is_first), window);
        });
    }
}

/// The envelopes of one color. One path cannot hold them all: it fails with more than 65,535
/// vertices, of which a point takes a few.
struct Line {
    width: Pixels,
    color: Hsla,
    path: PathBuilder,
    points: usize,
}

impl Line {
    const MAX_POINTS: usize = 8_000;

    fn new(width: Pixels, color: Hsla) -> Self {
        Self { width, color, path: PathBuilder::stroke(width), points: 0 }
    }

    fn add(&mut self, to: Point<Pixels>, is_first: bool, window: &mut Window) {
        if is_first { self.path.move_to(to) } else { self.path.line_to(to) }
        self.points += 1;
        if self.points == Self::MAX_POINTS {
            let full = std::mem::replace(self, Self::new(self.width, self.color));
            full.paint(window);
            self.path.move_to(to);
        }
    }

    fn paint(self, window: &mut Window) {
        if let Ok(path) = self.path.build() {
            window.paint_path(path, self.color);
        }
    }
}

/// Pass on no more than four points per column of pixels, which look the same as all of them: the
/// first and last one, and the peaks in between.
fn decimate(points: impl Iterator<Item = (f32, f32)>, mut keep: impl FnMut((f32, f32))) {
    type Seen = (usize, (f32, f32));
    // First, highest, lowest and last point of a column.
    let mut column: Option<[Seen; 4]> = None;
    let mut finish = |mut column: [Seen; 4]| {
        let mut kept = None;
        column.sort_unstable_by_key(|(index, _)| *index);
        for (index, point) in column {
            if kept.replace(index) != Some(index) {
                keep(point);
            }
        }
    };
    for (index, point) in points.enumerate() {
        let seen = (index, point);
        column = Some(match column {
            Some([first, highest, lowest, _]) if first.1.0.floor() == point.0.floor() => [
                first,
                if point.1 < highest.1.1 { seen } else { highest },
                if point.1 > lowest.1.1 { seen } else { lowest },
                seen,
            ],
            done => {
                if let Some(done) = done {
                    finish(done);
                }
                [seen; 4]
            }
        });
    }
    if let Some(column) = column {
        finish(column);
    }
}

pub(super) fn render_envelope_lane<H: DawHost>(
    app: &DawApp<H>,
    kind: ExpressionKind,
    backdrop: LaneBackdrop,
    lane_bounds: Rc<Cell<Bounds<Pixels>>>,
    cx: &Context<DawApp<H>>,
) -> impl IntoElement + use<H> {
    let envelopes = Envelopes::new(app, kind);
    let cursor = envelope_cursor(app, kind)
        .unwrap_or(if app.is_drawing() { CursorStyle::Crosshair } else { CursorStyle::Arrow });
    lane_frame(kind.label())
        .cursor(cursor)
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
            if this.drag.state.is_none() {
                this.hover_envelope(this.envelope_under(kind, ev.position, None), cx);
            }
        }))
        .on_hover(cx.listener(|this, hovered: &bool, _w, cx| {
            if !*hovered {
                this.hover_envelope(None, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                this.activate_panel(ActivePanel::ClipDetail, cx);
                if is_pan_mod(&ev.modifiers) {
                    this.start_pan(ActivePanel::ClipDetail, ev.position, true, cx);
                } else {
                    this.press_envelope(kind, None, ev, cx);
                }
            }),
        )
        .child(
            canvas(
                move |bounds, _w, _cx| lane_bounds.set(bounds),
                move |bounds, _, window, cx| {
                    // The lanes may be scrolled.
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return;
                    }
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        backdrop.paint(window, bounds);
                        envelopes.paint(bounds, window, cx);
                        paint_playhead(window, bounds, backdrop.playhead_x);
                    });
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use daw_ui::theme;
    use gpui_kit::{PathBuilder, point, px};

    use daw_core::{ClipKind, ExpressionKind, MidiClip, MidiNote};
    use gpui_kit::TestAppContext;

    use super::{Envelopes, Line, decimate};
    use crate::app::tests::open_test_daw;

    #[gpui_kit::test]
    fn envelopes_show_before_the_grid_has_a_size(cx: &mut TestAppContext) {
        let (_window, app) = open_test_daw(cx);
        app.update(cx, |app, _| {
            let mut note = MidiNote::new(60, 100, 2.0, 1.0);
            note.edit_expression(|e| {
                e.insert_point(ExpressionKind::PitchBend, 0.0, 1.0);
            });
            let track = app.project.tracks[0].id;
            let midi = ClipKind::Midi(MidiClip::new(vec![note]));
            let clip = app.project.add_clip(track, "Clip", 0.0, 4.0, midi).unwrap();
            app.project.selected_clip = Some((track, clip));
            app.detail.bounds.set(Default::default());
            assert_eq!(Envelopes::new(app, ExpressionKind::PitchBend).notes.len(), 1);
        });
    }

    fn decimated(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
        let mut kept = Vec::new();
        decimate(points.iter().copied(), |point| kept.push(point));
        kept
    }

    #[test]
    fn decimation_keeps_the_peaks_and_ends_of_a_column() {
        let mut dense: Vec<_> = (0..10_000).map(|i| (i as f32 * 0.001, 5.0)).collect();
        dense[3_400].1 = -90.0;
        dense[3_300].1 = 70.0;
        let kept = decimated(&dense);
        assert!(kept.len() <= 40, "{}", kept.len());
        assert_eq!((kept.first(), kept.last()), (dense.first(), dense.last()));
        let peaks: Vec<_> = kept.iter().filter(|(_, y)| *y != 5.0).collect();
        assert_eq!(peaks, [&dense[3_300], &dense[3_400]]);
    }

    #[test]
    fn a_path_has_room_for_the_points_of_a_line() {
        let stroke = &theme().stroke;
        let mut path = PathBuilder::stroke(px(theme().piano_roll.bend_line + 2.0 * stroke.thin));
        path.move_to(point(px(0.0), px(0.0)));
        for i in 1..Line::MAX_POINTS {
            path.line_to(point(px(i as f32 * 0.25), px((i % 2) as f32 * 90.0)));
        }
        assert!(path.build().is_ok());
    }

    #[test]
    fn decimation_leaves_what_is_sparse_and_jumps_alone() {
        let sparse = [(0.5, 1.0), (4.0, 9.0), (4.0, 2.0), (4.2, 2.0), (20.0, 3.0)];
        assert_eq!(decimated(&sparse), sparse);
        assert_eq!(decimated(&[]), []);
    }
}
