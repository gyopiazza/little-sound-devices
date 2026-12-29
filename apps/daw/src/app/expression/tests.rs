use daw_core::ExpressionKind::{self, PitchBend, Pressure, Slide};
use daw_core::{ExpressionPoint, NoteKey};
use daw_ui::theme;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, TestAppContext, point, px, size,
    test::TestWindowExt as _,
};

use super::{EnvelopePart, MidiLane, envelope_label};
use crate::app::edited_clips::tests::{App, Key, PX_PER_BEAT, at, edit_two_clips, key};
use crate::app::tests::open_test_daw;
use crate::app::MidiLaneKind;
use crate::ui::clip_detail::PianoNoteHoverZone;

/// One pixel is a hundredth.
const LANE_H: f32 = 116.0;

/// Two clips. Two notes of the first overlap: C4 from beat 0 to 2, and D4 from 1 to 3. The one of
/// the second is from beat 4 to 6 of the Clip Detail, which is from 2 to 4 of its clip.
fn edit_expression(app: &mut App) -> [NoteKey; 3] {
    let (a, b): (Key, Key) = edit_two_clips(app);
    let keys = [key(a, 0), key(a, 1), key(b, 1)];
    for (key, start) in keys.into_iter().zip([0.0, 1.0, 2.0]) {
        let mut note = app.project.midi_note(key).unwrap().clone();
        (note.start_beat, note.duration_beats) = (start, 2.0);
        app.project.set_midi_note(key, note);
    }
    app.midi_lanes.pitch_bend.shown = true;
    for lane in [&mut app.midi_lanes.slide, &mut app.midi_lanes.pressure] {
        lane.shown = true;
        lane.bounds.set(Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(LANE_H))));
    }
    keys
}

fn set(app: &mut App, key: NoteKey, kind: ExpressionKind, points: &[(f64, f32)]) {
    let mut note = app.project.midi_note(key).unwrap().clone();
    let points = points.iter().map(|&point| ExpressionPoint::from(point)).collect();
    note.edit_expression(|expression| expression.set_points(kind, points));
    app.project.set_midi_note(key, note);
}

fn points(app: &App, key: NoteKey, kind: ExpressionKind) -> Vec<(f64, f32)> {
    let points = app.project.midi_note(key).unwrap().expression_points(kind);
    let round = |value: f64| (value * 1000.0).round() / 1000.0;
    points.iter().map(|p| (round(p.beat), round(p.value.into()) as f32)).collect()
}

/// A position in a lane.
fn lane(beat: f32, value: f32) -> Point<Pixels> {
    let padding = theme().piano_roll.lane_padding;
    point(px(beat * PX_PER_BEAT), px(padding + (1.0 - value) * 100.0))
}

fn rows(up: f32) -> Point<Pixels> {
    point(px(0.0), px(-up * theme().piano_roll.row_h))
}

fn press_with(
    app: &mut App,
    kind: ExpressionKind,
    position: Point<Pixels>,
    click_count: usize,
    modifiers: Modifiers,
    cx: &mut Context<App>,
) -> bool {
    let button = MouseButton::Left;
    let ev = MouseDownEvent { button, position, modifiers, click_count, first_mouse: false };
    app.press_envelope(kind, None, &ev, cx)
}

fn press(app: &mut App, kind: ExpressionKind, at: Point<Pixels>, cx: &mut Context<App>) -> bool {
    press_with(app, kind, at, 1, Modifiers::default(), cx)
}

fn move_with(app: &mut App, position: Point<Pixels>, modifiers: Modifiers, cx: &mut Context<App>) {
    let ev = MouseMoveEvent { position, modifiers, pressed_button: Some(MouseButton::Left) };
    app.handle_mouse_move(&ev, cx);
}

fn drag(
    app: &mut App,
    kind: ExpressionKind,
    path: &[Point<Pixels>],
    modifiers: Modifiers,
    cx: &mut Context<App>,
) {
    let (&from, rest) = path.split_first().unwrap();
    assert!(press_with(app, kind, from, 1, modifiers, cx));
    rest.iter().for_each(|&to| move_with(app, to, modifiers, cx));
    app.handle_mouse_up(cx);
}

fn plain() -> Modifiers {
    Modifiers::default()
}

#[gpui_kit::test]
fn a_point_is_added_on_the_line_and_dragged_in_one_step(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, other, _] = edit_expression(app);
        set(app, note, PitchBend, &[(0.0, 0.0), (2.0, 4.0)]);
        app.selection.notes = [note, other].into();
        // On the line, a semitone up, and half a beat on.
        let from = at(1.0, 62);
        assert!(press(app, PitchBend, from, cx));
        assert_eq!(points(app, note, PitchBend), [(0.0, 0.0), (1.0, 2.0), (2.0, 4.0)]);
        move_with(app, from + rows(1.0), plain(), cx);
        app.handle_mouse_up(cx);
        let after = [(0.0, 0.0), (1.0, 3.0), (2.0, 4.0)];
        assert_eq!(points(app, note, PitchBend), after);
        assert!(points(app, other, PitchBend).is_empty());
        assert_eq!(app.history.undo_label(), Some("Add Pitch Bend Point"));

        app.selection.notes.clear();
        app.undo(cx);
        assert_eq!(points(app, note, PitchBend), [(0.0, 0.0), (2.0, 4.0)]);
        assert_eq!(app.selection.notes, [note, other].into());
        app.redo(cx);
        assert_eq!(points(app, note, PitchBend), after);
        assert_eq!(app.selection.notes, [note, other].into());
    });
}

#[gpui_kit::test]
fn a_click_deletes_a_point_and_a_double_click_does_no_more(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        set(app, note, Slide, &[(0.0, 0.2), (0.5, 0.8), (2.0, 0.2)]);
        drag(app, Slide, &[lane(0.5, 0.8), lane(0.5, 0.79)], plain(), cx);
        let after = [(0.0, 0.2), (2.0, 0.2)];
        assert_eq!(points(app, note, Slide), after);
        assert_eq!(app.history.undo_label(), Some("Delete Slide Point"));
        // A double-click there would add a point.
        press_with(app, Slide, lane(0.5, 0.8), 2, plain(), cx);
        app.handle_mouse_up(cx);
        assert_eq!(points(app, note, Slide), after);
        press_with(app, Slide, lane(0.5, 0.8), 2, plain(), cx);
        app.handle_mouse_up(cx);
        // Beside the grid, as there is a point on it already.
        assert_eq!(points(app, note, Slide), [(0.0, 0.2), (0.5, 0.8), (2.0, 0.2)]);
    });
}

#[gpui_kit::test]
fn a_point_stays_between_its_neighbors_and_in_its_note(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        // Off the grid.
        app.detail.grid.snap = false;
        set(app, note, Slide, &[(0.0, 0.5), (0.5, 0.5), (0.8, 0.5)]);
        drag(app, Slide, &[lane(0.5, 0.5), lane(1.9, 1.5)], plain(), cx);
        assert_eq!(points(app, note, Slide)[1], (0.8, 1.0));
        assert_eq!(app.history.undo_label(), Some("Move Slide Point"));
        app.undo(cx);
        drag(app, Slide, &[lane(0.8, 0.5), lane(9.0, 0.5)], plain(), cx);
        assert_eq!(points(app, note, Slide)[2], (2.0, 0.5));
    });
}

#[gpui_kit::test]
fn points_snap_to_the_grid_and_the_ends_of_the_note(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [.., note] = edit_expression(app);
        // From beat 4.3 to 5.6, beside the grid.
        let mut moved = app.project.midi_note(note).unwrap().clone();
        (moved.start_beat, moved.duration_beats) = (2.3, 1.3);
        app.project.set_midi_note(note, moved);
        set(app, note, PitchBend, &[(0.5, 2.0)]);
        let from = at(4.8, 74);
        for (to, beat) in [(5.1, 0.7), (4.4, 0.0), (5.5, 1.3), (9.0, 1.3)] {
            drag(app, PitchBend, &[from, at(to, 74)], plain(), cx);
            assert_eq!(points(app, note, PitchBend), [(beat, 2.0)], "to {to}");
            app.undo(cx);
        }
        // Only up, it stays beside the grid, but snaps to semitones.
        drag(app, PitchBend, &[from, at(4.8, 75) + rows(0.3)], plain(), cx);
        assert_eq!(points(app, note, PitchBend), [(0.5, 3.0)]);
        app.undo(cx);
        // The modifier turns snapping off for both.
        let inverted = Modifiers::secondary_key(cx);
        drag(app, PitchBend, &[from, at(5.1, 75) + rows(0.3)], inverted, cx);
        assert_eq!(points(app, note, PitchBend), [(0.8, 3.3)]);
        // Only sideways, it stays between semitones.
        drag(app, PitchBend, &[at(5.1, 75) + rows(0.3), at(4.4, 75) + rows(0.3)], plain(), cx);
        assert_eq!(points(app, note, PitchBend), [(0.0, 3.3)]);
        app.undo(cx);
        app.undo(cx);
        // Fine, it goes between them at a quarter of the speed, but stays on the grid.
        assert!(press(app, PitchBend, from, cx));
        move_with(app, at(5.1, 75), Modifiers::shift(), cx);
        app.handle_mouse_up(cx);
        assert_eq!(points(app, note, PitchBend), [(0.7, 2.25)]);
        app.undo(cx);
        // Without snapping, it is the other way around.
        app.detail.grid.snap = false;
        drag(app, PitchBend, &[from, at(5.1, 75) + rows(0.3)], plain(), cx);
        assert_eq!(points(app, note, PitchBend), [(0.8, 3.3)]);
        app.undo(cx);
        drag(app, PitchBend, &[from, at(5.1, 75) + rows(0.3)], inverted, cx);
        assert_eq!(points(app, note, PitchBend), [(0.7, 3.0)]);
    });
}

#[gpui_kit::test]
fn segments_and_drawn_bends_snap_to_semitones(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        let segment = rows(-5.0 / theme().piano_roll.row_h);
        // A level one goes to the next semitone, a slope moves by whole ones.
        for (before, after) in [
            ([(0.0, 2.3), (2.0, 2.3)], [(0.0, 3.0), (2.0, 3.0)]),
            ([(0.0, 1.0), (2.0, 4.0)], [(0.0, 2.0), (2.0, 5.0)]),
        ] {
            set(app, note, PitchBend, &before);
            let middle = (before[0].1 + before[1].1) / 2.0;
            let from = at(1.0, 60) + rows(middle) + segment;
            drag(app, PitchBend, &[from, from + rows(0.8)], plain(), cx);
            assert_eq!(points(app, note, PitchBend), after);
        }
        set(app, note, PitchBend, &[(0.0, 0.0)]);
        app.piano_roll_draw_mode = true;
        drag(app, PitchBend, &[at(0.5, 60), at(1.5, 63) + rows(0.4)], plain(), cx);
        assert!(points(app, note, PitchBend).iter().all(|(_, value)| value.fract() == 0.0));
        assert_eq!(points(app, note, PitchBend).last(), Some(&(2.0, 3.0)));
    });
}

#[gpui_kit::test]
fn the_note_of_a_bend_is_known_while_it_is_pointed_at_and_drawn(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [first, second, _] = edit_expression(app);
        assert_eq!(app.pointed_bend(), None);
        // A note without a bend has no line to look for.
        app.hover.note = Some((first, PianoNoteHoverZone::Body));
        assert_eq!(app.pointed_bend(), None);
        set(app, first, PitchBend, &[(0.0, 5.0)]);
        assert_eq!(app.pointed_bend(), Some(first));
        // The line under the pointer counts, not the note that is there.
        app.hover.note = Some((second, PianoNoteHoverZone::Body));
        let line = app.envelope_under(PitchBend, at(1.5, 65), None);
        app.hover_envelope(line, cx);
        assert_eq!(app.pointed_bend(), Some(first));
        app.hover_envelope(None, cx);

        app.piano_roll_draw_mode = true;
        assert!(press(app, PitchBend, at(1.5, 65), cx));
        move_with(app, at(1.8, 75), plain(), cx);
        assert_eq!(app.pointed_bend(), Some(first));
        app.handle_mouse_up(cx);
    });
}

#[gpui_kit::test]
fn a_segment_moves_up_and_down_as_a_whole(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        let before = [(0.0, 0.2), (0.25, 0.4), (0.75, 0.4), (2.0, 0.1)];
        set(app, note, Slide, &before);
        let beside = lane(0.5, 0.4) + point(px(0.0), px(-6.0));
        let up = point(px(30.0), px(-20.0));
        drag(app, Slide, &[beside, beside + up], plain(), cx);
        assert_eq!(points(app, note, Slide), [(0.0, 0.2), (0.25, 0.6), (0.75, 0.6), (2.0, 0.1)]);
        assert_eq!(app.history.undo_label(), Some("Move Slide"));
        app.undo(cx);
        assert_eq!(points(app, note, Slide), before);

        let shift = Modifiers { shift: true, ..Modifiers::default() };
        drag(app, Slide, &[beside, beside + up], shift, cx);
        assert_eq!(points(app, note, Slide)[1..3], [(0.25, 0.45), (0.75, 0.45)]);
        app.undo(cx);
        // A click is not a drag.
        drag(app, Slide, &[beside], plain(), cx);
        assert_eq!(points(app, note, Slide), before);

        // A note without an envelope gets a constant one.
        set(app, note, Slide, &[]);
        let beside = lane(0.5, 0.5) + point(px(0.0), px(6.0));
        drag(app, Slide, &[beside, beside + up], plain(), cx);
        assert_eq!(points(app, note, Slide), [(0.0, 0.7)]);
        app.undo(cx);
        assert!(app.project.midi_note(note).unwrap().expression.is_none());
    });
}

#[gpui_kit::test]
fn a_dense_envelope_moves_as_a_whole(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        let dense: Vec<_> = (0..200).map(|i| (f64::from(i) * 0.01, 0.4)).collect();
        set(app, note, Slide, &dense);
        let target = app.envelope_under(Slide, lane(0.5, 0.4), None).unwrap();
        assert!(matches!(target.part, EnvelopePart::Segment(_)));
        drag(app, Slide, &[lane(0.5, 0.4), lane(0.5, 0.6)], plain(), cx);
        let after = points(app, note, Slide);
        assert_eq!(after.len(), 200);
        assert!(after.iter().all(|&(_, value)| value == 0.6));
    });
}

#[gpui_kit::test]
fn drawing_goes_across_notes_in_steps_of_the_grid(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [first, second, _] = edit_expression(app);
        app.piano_roll_draw_mode = true;
        // Pressed in the first beat, and out of the lane at the end.
        let path = [lane(0.5, 0.9), lane(1.5, 0.3), lane(2.5, 0.8), lane(9.0, 0.8)];
        drag(app, Slide, &path, plain(), cx);
        // The first note as long as it sounds, then the other one.
        assert_eq!(points(app, first, Slide), [(0.0, 0.9), (1.0, 0.9), (1.0, 0.3), (2.0, 0.3)]);
        assert_eq!(points(app, second, Slide), [(1.0, 0.5), (1.0, 0.8), (2.0, 0.8)]);
        assert_eq!(app.history.undo_label(), Some("Draw Slide"));
        app.undo(cx);
        assert!(points(app, first, Slide).is_empty() && points(app, second, Slide).is_empty());
        assert!(app.selection.notes.is_empty());

        // All that are selected, and no others.
        app.selection.notes = [first, second].into();
        drag(app, Slide, &[lane(1.5, 0.7)], plain(), cx);
        assert_eq!(points(app, first, Slide), [(1.0, 0.5), (1.0, 0.7), (2.0, 0.7)]);
        assert_eq!(points(app, second, Slide), [(0.0, 0.7), (1.0, 0.7), (1.0, 0.5)]);
        app.undo(cx);
        assert_eq!(app.selection.notes, [first, second].into());
        app.selection.notes = [second].into();
        drag(app, Slide, &[lane(1.5, 0.7)], plain(), cx);
        assert!(points(app, first, Slide).is_empty());
    });
}

#[gpui_kit::test]
fn drawing_freehand_keeps_few_points(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        app.detail.grid.snap = false;
        app.piano_roll_draw_mode = true;
        // A click has no length.
        drag(app, Slide, &[lane(0.5, 0.9)], plain(), cx);
        assert!(app.project.midi_note(note).unwrap().expression.is_none());
        let path: Vec<_> = (0..=40).map(|i| lane(0.5 + i as f32 * 0.025, i as f32 / 40.0)).collect();
        drag(app, Slide, &path, plain(), cx);
        assert_eq!(points(app, note, Slide), [(0.5, 0.5), (0.5, 0.0), (1.5, 1.0), (1.5, 0.5)]);
    });
}

/// Two notes of a beat each, end to end: C4 at 0, and D4 at 1.
fn end_to_end(app: &mut App) -> [NoteKey; 2] {
    let [first, second, _] = edit_expression(app);
    for (key, start) in [(first, 0.0), (second, 1.0)] {
        let mut note = app.project.midi_note(key).unwrap().clone();
        (note.start_beat, note.duration_beats) = (start, 1.0);
        app.project.set_midi_note(key, note);
    }
    app.detail.grid.snap = false;
    app.piano_roll_draw_mode = true;
    [first, second]
}

#[gpui_kit::test]
fn a_line_drawn_across_notes_leaves_no_gap_between_them(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [first, second] = end_to_end(app);
        for px_per_move in [2.0_f32, 8.0, 21.0, 90.0] {
            // From beat 0.1 to 1.9, and back.
            let count = (72.0 / px_per_move).ceil() as usize;
            let mut path: Vec<_> = (0..count).map(|i| 0.1 + i as f32 * px_per_move / 40.0).collect();
            path.push(1.9);
            for _ in 0..2 {
                let drawn: Vec<_> = path.iter().map(|&beat| lane(beat, 0.9)).collect();
                drag(app, Slide, &drawn, plain(), cx);
                let expected = [(0.1, 0.5), (0.1, 0.9), (1.0, 0.9)];
                assert_eq!(points(app, first, Slide), expected, "{px_per_move}");
                let expected = [(0.0, 0.9), (0.9, 0.9), (0.9, 0.5)];
                assert_eq!(points(app, second, Slide), expected, "{px_per_move}");
                app.undo(cx);
                path.reverse();
            }
        }
        // Pitch Bend, from one row to the other.
        for key in [first, second] {
            set(app, key, PitchBend, &[(0.0, 0.0)]);
        }
        drag(app, PitchBend, &[at(0.5, 60), at(0.9, 61), at(1.3, 62), at(1.8, 62)], plain(), cx);
        let start = points(app, second, PitchBend)[0];
        assert!(start.0 == 0.0 && start.1 < -0.5, "{start:?}");
    });
}

#[gpui_kit::test]
fn drawing_in_a_lane_changes_only_selected_notes_if_there_are_any(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [first, second] = end_to_end(app);
        app.selection.notes = [first].into();
        for snap in [false, true] {
            app.detail.grid.snap = snap;
            drag(app, Slide, &[lane(0.1, 0.9), lane(0.7, 0.9), lane(1.9, 0.9)], plain(), cx);
            assert_eq!(points(app, first, Slide).last(), Some(&(1.0, 0.9)));
            assert!(points(app, second, Slide).is_empty());
            app.undo(cx);
            assert_eq!(app.selection.notes, [first].into());
        }
        // Beside it, there is nothing to draw over.
        drag(app, Slide, &[lane(1.2, 0.9), lane(1.8, 0.9)], plain(), cx);
        assert!(points(app, second, Slide).is_empty());
        assert!(!app.history.can_undo());
    });
}

#[gpui_kit::test]
fn a_note_that_looks_longer_than_it_is_can_be_moved_there(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, _] = end_to_end(app);
        let mut short = app.project.midi_note(note).unwrap().clone();
        short.duration_beats = 0.0625;
        app.project.set_midi_note(note, short);
        let mut press = |app: &mut App, beat| {
            let ev = MouseDownEvent { position: at(beat, 60), click_count: 1, ..Default::default() };
            let zone = PianoNoteHoverZone::Body;
            let is_taken = app.press_envelope(PitchBend, Some((note, zone)), &ev, cx);
            app.handle_mouse_up(cx);
            is_taken
        };
        assert!(press(app, 0.02));
        assert!(!press(app, 0.15));
        // A step of the grid reaches it.
        app.detail.grid.snap = true;
        assert!(press(app, 0.15));
        assert_eq!(points(app, note, PitchBend), [(0.0, 0.0), (0.063, 0.0)]);
    });
}

#[gpui_kit::test]
fn drawing_pitch_bend_stays_with_its_note(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [first, second, other_clip] = edit_expression(app);
        app.piano_roll_draw_mode = true;
        set(app, first, PitchBend, &[(0.0, 0.0)]);
        let path = [at(0.5, 60), at(1.5, 63), at(2.5, 90), at(4.5, 72), at(5.5, 73)];
        drag(app, PitchBend, &path, plain(), cx);
        let drawn = points(app, first, PitchBend);
        assert_eq!(drawn, [(0.0, 0.0), (1.0, 0.0), (1.0, 3.0), (2.0, 3.0)]);
        // The pointer was far from it.
        assert!(points(app, second, PitchBend).is_empty());
        assert_eq!(points(app, other_clip, PitchBend).last(), Some(&(2.0, 1.0)));
        app.undo(cx);
        assert!(points(app, other_clip, PitchBend).is_empty());
    });
}

#[gpui_kit::test]
fn where_notes_overlap_the_selected_one_is_edited(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, _| {
        let [first, second, _] = edit_expression(app);
        set(app, first, Pressure, &[(0.0, 0.2)]);
        set(app, second, Pressure, &[(0.0, 0.8)]);
        let hit = |app: &App, beat, value| {
            app.envelope_under(Pressure, lane(beat, value), None).map(|target| target.key)
        };
        assert_eq!((hit(app, 1.5, 0.2), hit(app, 1.5, 0.8)), (Some(first), Some(second)));
        app.selection.notes = [first].into();
        assert_eq!((hit(app, 1.5, 0.2), hit(app, 1.5, 0.8)), (Some(first), None));
        // Where only the other one sounds, there is no doubt.
        assert_eq!(hit(app, 2.5, 0.8), Some(second));
    });
}

#[gpui_kit::test]
fn where_pitch_bends_overlap_the_selected_note_is_edited(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [first, second, _] = edit_expression(app);
        // Both lines are on D4.
        set(app, first, PitchBend, &[(0.0, 2.0)]);
        set(app, second, PitchBend, &[(0.0, 0.0)]);
        let place = at(1.5, 62);
        for draw in [false, true] {
            app.piano_roll_draw_mode = draw;
            for (selected, other) in [(first, second), (second, first)] {
                app.selection.notes = [selected].into();
                let before = points(app, other, PitchBend);
                drag(app, PitchBend, &[place, place + rows(1.0)], plain(), cx);
                assert!(points(app, selected, PitchBend).len() > 1);
                assert_eq!(points(app, other, PitchBend), before);
                assert_eq!(app.selection.notes, [selected].into());
                app.undo(cx);
            }
        }
        // Not where the pointer is on another one.
        app.selection.notes = [first].into();
        set(app, first, PitchBend, &[(0.0, 1.2)]);
        drag(app, PitchBend, &[place, place + rows(0.2)], plain(), cx);
        assert_eq!(points(app, first, PitchBend), [(0.0, 1.2)]);
    });
}

#[gpui_kit::test]
fn points_beyond_the_end_are_kept_but_out_of_reach(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, second, _] = edit_expression(app);
        app.project.remove_midi_note(second.track_id, second.clip_id, second.index);
        set(app, note, Slide, &[(-1.0, 0.1), (0.0, 0.5), (1.0, 0.5), (3.0, 0.5)]);
        assert_eq!(app.envelope_under(Slide, lane(3.0, 0.5), None), None);
        drag(app, Slide, &[lane(1.0, 0.5), lane(9.0, 0.9)], plain(), cx);
        assert_eq!(points(app, note, Slide), [(-1.0, 0.1), (0.0, 0.5), (2.0, 0.9), (3.0, 0.5)]);

        // Where a segment leads to one, a point at the edge of the note moves instead.
        let beside = |beat| lane(beat, 0.5) + point(px(0.0), px(6.0));
        let up = point(px(0.0), px(-20.0));
        let dense: Vec<_> = (0..200).map(|i| (f64::from(i) * 0.02, 0.5)).collect();
        let cases: [(&[(f64, f32)], &[(f64, f32)]); 4] = [
            (&[(1.0, 0.5), (3.0, 0.5)], &[(1.0, 0.7), (2.0, 0.7), (3.0, 0.5)]),
            (&[(3.0, 0.5)], &[(2.0, 0.7), (3.0, 0.5)]),
            (&[(-1.0, 0.5)], &[(-1.0, 0.5), (0.0, 0.7)]),
            (&[(-1.0, 0.5), (3.0, 0.5)], &[(-1.0, 0.5), (0.0, 0.7), (2.0, 0.7), (3.0, 0.5)]),
        ];
        for (before, after) in cases {
            set(app, note, Slide, before);
            drag(app, Slide, &[beside(1.5), beside(1.5) + up], plain(), cx);
            assert_eq!(points(app, note, Slide), after);
            app.undo(cx);
            // On the line, a point is added as usual.
            drag(app, Slide, &[lane(0.5, 0.5), lane(0.5, 0.7)], plain(), cx);
            assert_eq!(points(app, note, Slide).len(), before.len() + 1);
            app.undo(cx);
            assert_eq!(points(app, note, Slide), before);
        }
        set(app, note, Slide, &dense);
        drag(app, Slide, &[beside(1.5), beside(1.5) + up], plain(), cx);
        let after = points(app, note, Slide);
        assert_eq!(after.len(), 200);
        assert!(after.iter().all(|&(beat, value)| value == if beat <= 2.0 { 0.7 } else { 0.5 }));
    });
}

#[gpui_kit::test]
fn drawing_keeps_all_points_beyond_the_end(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, _] = end_to_end(app);
        let hidden = [(1.2, 0.5), (1.4, 0.5), (1.6, 0.5)];
        for snap in [false, true] {
            app.detail.grid.snap = snap;
            set(app, note, Slide, &hidden);
            drag(app, Slide, &[lane(0.5, 0.9), lane(1.9, 0.9)], plain(), cx);
            assert!(points(app, note, Slide).ends_with(&hidden));
            app.undo(cx);
        }
    });
}

#[gpui_kit::test]
fn a_double_click_on_a_line_adds_one_point(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        for click_count in [1, 2] {
            // The point snaps to beat 1.
            assert!(press_with(app, Slide, lane(0.7, 0.5), click_count, plain(), cx));
            app.handle_mouse_up(cx);
            assert_eq!(points(app, note, Slide), [(1.0, 0.5)]);
        }
        app.undo(cx);
        assert!(!app.history.can_undo());
    });
}

#[gpui_kit::test]
fn a_segment_that_ends_where_it_began_leaves_nothing(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        let beside = lane(0.5, 0.5) + point(px(0.0), px(6.0));
        let away = beside + point(px(0.0), px(-20.0));
        drag(app, Slide, &[beside, away, beside], plain(), cx);
        // Pressure is at its lowest.
        let beside = lane(0.5, 0.0) - point(px(0.0), px(6.0));
        drag(app, Pressure, &[beside, beside + point(px(0.0), px(30.0))], plain(), cx);
        assert!(app.project.midi_note(note).unwrap().expression.is_none());
        assert!(!app.history.can_undo());
        assert_eq!(app.track_without_mpe(), None);

        // Nor does it leave a point at the end of the note.
        set(app, note, Slide, &[(1.0, 0.5), (3.0, 0.5)]);
        let beside = lane(1.5, 0.5) + point(px(0.0), px(6.0));
        drag(app, Slide, &[beside, away, beside], plain(), cx);
        assert_eq!(points(app, note, Slide), [(1.0, 0.5), (3.0, 0.5)]);
        assert!(!app.history.can_undo());
    });
}

#[gpui_kit::test]
fn undo_and_redo_wait_for_the_end_of_a_drag(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        set(app, note, Slide, &[(0.0, 0.5), (1.0, 0.5)]);
        let notes = |app: &App| points(app, note, Slide);
        let before = notes(app);
        drag(app, Slide, &[lane(1.0, 0.5), lane(1.0, 0.8)], plain(), cx);
        let edited = notes(app);

        press(app, Slide, lane(1.0, 0.8), cx);
        app.undo(cx);
        assert_eq!(notes(app), edited);
        move_with(app, lane(1.0, 0.6), plain(), cx);
        app.undo(cx);
        app.handle_mouse_up(cx);
        assert_eq!(points(app, note, Slide), [(0.0, 0.5), (1.0, 0.6)]);

        app.undo(cx);
        assert_eq!(notes(app), edited);
        // A click that changes nothing, during which redo is asked for.
        press(app, Slide, lane(0.5, 0.65) + point(px(0.0), px(6.0)), cx);
        app.redo(cx);
        assert_eq!(notes(app), edited);
        app.handle_mouse_up(cx);
        app.redo(cx);
        assert_eq!(points(app, note, Slide), [(0.0, 0.5), (1.0, 0.6)]);
        app.undo(cx);
        app.undo(cx);
        assert_eq!(notes(app), before);
    });
}

#[gpui_kit::test]
fn undo_forgets_the_point_under_the_pointer(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, ..] = edit_expression(app);
        set(app, note, Slide, &[(0.0, 0.5), (1.0, 0.5)]);
        drag(app, Slide, &[lane(1.0, 0.5), lane(1.0, 0.8)], plain(), cx);
        for step in [App::undo, App::redo] {
            let point = app.envelope_under(Slide, lane(0.0, 0.5), None);
            assert!(point.is_some());
            app.hover_envelope(point, cx);
            step(app, cx);
            assert_eq!(app.hover.envelope, None);
        }
    });
}

#[gpui_kit::test]
fn focus_mode_and_lanes_are_about_the_active_clip(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, _, other] = edit_expression(app);
        set(app, note, PitchBend, &[(0.0, 2.0)]);
        set(app, other, PitchBend, &[(0.0, 2.0)]);
        assert_eq!(app.envelope_under(Slide, lane(5.0, 0.5), None), None);
        let bend = at(5.0, 74);
        app.toggle_focus_mode(cx);
        assert_eq!(app.envelope_under(PitchBend, bend, None), None);
        app.toggle_focus_mode(cx);
        // The press is in the other clip, which has an offset, and makes it the active one.
        drag(app, PitchBend, &[bend, bend + rows(1.0)], plain(), cx);
        assert_eq!(points(app, other, PitchBend), [(0.0, 2.0), (1.0, 3.0)]);
        assert_eq!(app.project.selected_clip, Some((other.track_id, other.clip_id)));
        assert_eq!(app.envelope_under(Slide, lane(5.0, 0.5), None).unwrap().key, other);
    });
}

#[gpui_kit::test]
fn clear_expression_is_one_step_for_the_selected_notes(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [first, second, other] = edit_expression(app);
        set(app, first, PitchBend, &[(0.0, 2.0)]);
        set(app, second, Slide, &[(0.0, 0.2)]);
        set(app, other, Pressure, &[(0.0, 0.2)]);
        app.clear_expression(cx);
        assert!(!app.history.can_undo());
        app.selection.notes = [first, other].into();
        app.clear_expression(cx);
        let has = |app: &App| {
            [first, second, other].map(|key| app.project.midi_note(key).unwrap().expression.is_some())
        };
        assert_eq!(has(app), [false, true, false]);
        assert_eq!(app.history.undo_label(), Some("Clear Expression"));
        app.selection.notes.clear();
        app.undo(cx);
        assert_eq!(has(app), [true; 3]);
        assert_eq!(app.selection.notes, [first, other].into());
    });
}

#[gpui_kit::test]
fn expression_that_is_not_heard_is_reported_where_it_is_shown(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        assert!(MidiLane::EXPRESSION.iter().all(|&lane| !app.midi_lanes.get(lane).shown));
        let [note, _, other] = edit_expression(app);
        assert_eq!(app.track_without_mpe(), None);
        set(app, other, PitchBend, &[(0.0, 2.0)]);
        assert_eq!(app.track_without_mpe(), Some(other.track_id));
        app.toggle_mpe(other.track_id, cx);
        assert_eq!(app.track_without_mpe(), None);

        app.project.set_midi_note_release_velocity(note, 3);
        assert_eq!(app.track_without_mpe(), Some(note.track_id));
        for lane in [PitchBend, Slide, Pressure].map(MidiLane::Envelopes) {
            app.toggle_midi_lane(lane, cx);
        }
        assert_eq!(app.track_without_mpe(), None);
        app.toggle_midi_lane(MidiLane::Values(MidiLaneKind::ReleaseVelocity), cx);
        assert_eq!(app.track_without_mpe(), Some(note.track_id));
    });
}

#[gpui_kit::test]
fn release_velocity_is_edited_like_velocity(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let [note, other, _] = edit_expression(app);
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(16.0 + 127.0)));
        app.midi_lanes.release_velocity.bounds.set(bounds);
        app.project.set_midi_note_release_velocity(other, 20);
        app.selection.notes = [note, other].into();
        let kind = MidiLaneKind::ReleaseVelocity;
        let released = |app: &App| {
            [note, other].map(|key| app.project.midi_note(key).unwrap().release_velocity)
        };
        app.start_edit_midi_lane_marker(note.track_id, note.clip_id, kind, note.index, px(60.0), cx);
        move_with(app, point(px(0.0), px(90.0)), plain(), cx);
        app.handle_mouse_up(cx);
        assert_eq!(released(app), [34, 0]);
        assert_eq!(app.history.undo_label(), Some("Edit MIDI Release Velocities"));
        app.reset_midi_lane_note(other.track_id, other.clip_id, kind, other.index, cx);
        assert_eq!(released(app), [34, 64]);
        app.undo(cx);
        app.undo(cx);
        assert_eq!(released(app), [64, 20]);
    });
}

#[gpui_kit::test]
fn a_note_keeps_most_of_itself_for_moving_and_resizing(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, _| {
        let [note, ..] = edit_expression(app);
        let part = |app: &App, position, zone| {
            app.envelope_under(PitchBend, position, Some(zone)).map(|target| target.part)
        };
        let body = PianoNoteHoverZone::Body;
        let up = |y: f32| point(px(0.0), px(-y));
        // Nothing of a note without Pitch Bend.
        assert_eq!(part(app, at(0.8, 60), body), None);
        set(app, note, PitchBend, &[(0.0, 0.0), (1.5, 0.0)]);
        assert_eq!(part(app, at(0.8, 60), body), Some(EnvelopePart::Line));
        assert_eq!(part(app, at(0.8, 60) + up(4.0), body), None);
        let edge = PianoNoteHoverZone::ResizeLeft;
        assert_eq!(part(app, at(0.0, 60), edge), Some(EnvelopePart::Point(0)));
        assert_eq!(part(app, at(0.0, 60) + up(5.0), edge), None);
        assert_eq!(part(app, at(1.97, 60), PianoNoteHoverZone::ResizeRight), None);
        // Beside the note, there is more room.
        let beside = app.envelope_under(PitchBend, at(0.8, 60) + up(7.0), None);
        assert_eq!(beside.map(|target| target.part), Some(EnvelopePart::Segment(1)));
    });
}

fn render(handle: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
}

/// Through the window, with the note where it is drawn.
#[gpui_kit::test]
fn a_press_on_a_note_edits_what_is_under_the_pointer(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let [note, ..] = app.update(cx, |app, cx| {
        let keys = edit_expression(app);
        app.midi_lanes.velocity.shown = false;
        app.midi_lanes.slide.shown = false;
        app.midi_lanes.pressure.shown = false;
        app.notify_all(cx);
        keys
    });
    render(handle, cx);
    let drag = |from: Point<Pixels>, by: Point<Pixels>, clicks: usize, app: &Entity<App>, cx: &mut TestAppContext| {
        app.update(cx, |app, cx| {
            app.detail.view.scroll_x = 0.0;
            app.detail.scroll_y = 35.0 * theme().piano_roll.row_h;
            app.notify_all(cx);
        });
        render(handle, cx);
        cx.update_window(handle, |_, window, cx| {
            let grid = app.read(cx).detail.bounds.get().origin;
            let from = grid + from - point(px(0.0), px(35.0 * theme().piano_roll.row_h));
            if clicks == 1 {
                window.drag(from, from + by, cx);
                return;
            }
            let (button, position) = (MouseButton::Left, from);
            let modifiers = plain();
            let down = MouseDownEvent { button, position, modifiers, click_count: 2, first_mouse: false };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            let up = MouseUpEvent { button, position, modifiers, click_count: 2 };
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        })
        .unwrap();
    };
    let shape = |app: &Entity<App>, cx: &TestAppContext| {
        app.read_with(cx, |app, _| {
            let shown = app.project.midi_note(note).unwrap();
            (shown.pitch, shown.start_beat, shown.duration_beats, points(app, note, PitchBend))
        })
    };
    let up = |y: f32| point(px(0.0), px(-y));
    // The body, where there is no bend: the note moves.
    drag(at(0.5, 60), rows(1.0), 1, &app, cx);
    assert_eq!(shape(&app, cx), (61, 0.0, 2.0, vec![]));
    // A double-click gives it one.
    drag(at(0.5, 61), up(0.0), 2, &app, cx);
    assert_eq!(shape(&app, cx), (61, 0.0, 2.0, vec![(0.0, 0.0)]));
    // On the line, a point is added.
    drag(at(1.25, 61), rows(1.0), 1, &app, cx);
    assert_eq!(shape(&app, cx), (61, 0.0, 2.0, vec![(0.0, 0.0), (1.0, 1.0)]));
    // The end is still for resizing, and the body beside the line for moving.
    drag(at(1.95, 61) + up(5.0), point(px(PX_PER_BEAT), px(0.0)), 1, &app, cx);
    assert_eq!(shape(&app, cx), (61, 0.0, 3.0, vec![(0.0, 0.0), (1.0, 1.0)]));
    drag(at(2.0, 61), rows(-1.0), 1, &app, cx);
    assert_eq!(shape(&app, cx), (60, 0.0, 3.0, vec![(0.0, 0.0), (1.0, 1.0)]));
}

/// All lanes at once in the lowest panel.
#[gpui_kit::test]
fn the_lanes_leave_room_for_the_notes_and_scroll(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        edit_expression(app);
        for lane in MidiLane::BELOW {
            if !app.midi_lanes.get(lane).shown {
                app.toggle_midi_lane(lane, cx);
            }
        }
    });
    render(handle, cx);
    render(handle, cx);
    let lane = |app: &Entity<App>, cx: &TestAppContext, lane: MidiLane| {
        app.read_with(cx, |app, _| app.midi_lanes.get(lane).bounds.get())
    };
    let release = MidiLane::Values(MidiLaneKind::ReleaseVelocity);
    let velocity = MidiLane::Values(MidiLaneKind::Velocity);
    let strip = app.read_with(cx, |app, _| {
        assert!(app.piano_roll_view_h() >= theme().piano_roll.grid_min_h);
        app.midi_lanes.scroll.bounds()
    });
    // The one turned on last is in view.
    assert_eq!(lane(&app, cx, release).top(), strip.top() + px(theme().stroke.thin));
    assert!(lane(&app, cx, velocity).bottom() < strip.top());
    let notes_at = app.read_with(cx, |app, _| app.detail.scroll_y);
    cx.update_window(handle, |_, window, cx| {
        let delta = ScrollDelta::Pixels(point(px(0.0), px(900.0)));
        let ev = ScrollEvent { position: strip.center(), delta, ..Default::default() };
        window.dispatch_event(PlatformInput::Scroll(ev), cx);
        window.render_frame(cx);
    })
    .unwrap();
    // Below the line between it and the grid.
    assert_eq!(lane(&app, cx, velocity).top(), strip.top() + px(theme().stroke.thin));
    assert_eq!(app.read_with(cx, |app, _| app.detail.scroll_y), notes_at);
}

#[test]
fn values_have_the_unit_of_their_kind() {
    let labels = [(PitchBend, -1.5), (PitchBend, 3.0), (Slide, 0.5), (Pressure, 1.0)]
        .map(|(kind, value)| envelope_label(kind, value));
    assert_eq!(labels, ["-1.50 st", "+3 st", "Slide 64", "Pressure 127"]);
}
