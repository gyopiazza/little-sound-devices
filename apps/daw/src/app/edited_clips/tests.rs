use std::collections::BTreeSet;

use daw_core::{
    ClipId, ClipKind, FocusTarget, LoadedProject, MidiClip, MidiNote, NoteKey, Project, TrackId, TrackKind,
};
use daw_ui::{FixedGrid, GridMode, GridSettings, RegionHandle, theme};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, Modifiers, MouseButton, MouseMoveEvent, Pixels, Point, TestAppContext, point,
    px, size, test::TestWindowExt as _,
};

use crate::app::clip_bars::tests::bar;
use crate::app::test_support::TestPluginHost;
use crate::app::tests::{note_keys, open_test_daw};
use crate::app::{
    ActivePanel, DawApp, DawClipboard, DragState, MidiLaneKind, MidiNoteResizeEdge, TimeSelection,
};
use crate::ui::clip_detail::MAX_PITCH;

pub(in crate::app) type App = DawApp<TestPluginHost>;
pub(in crate::app) type Key = (TrackId, ClipId);

pub(in crate::app) const PX_PER_BEAT: f32 = 40.0;

/// Two clips on different tracks, both edited, the first of them active. `a` plays from beat 4 to
/// 8. `b` plays from 8 to 12 and leaves out the first two beats of its material, so its content
/// starts at beat 6: 2 beats into the Piano Roll, which starts at beat 4.
pub(in crate::app) fn edit_two_clips(app: &mut App) -> (Key, Key) {
    let mut add = |start_beat: f64, offset_beats: f64, notes: &[(u8, f64)]| {
        let track = app.project.add_track(TrackKind::Midi, None);
        let notes: Vec<_> =
            notes.iter().map(|&(pitch, start)| MidiNote::new(pitch, 100, start, 0.5)).collect();
        let midi = MidiClip { offset_beats, ..MidiClip::new(notes) };
        let clip = app.project.add_clip(track, "Clip", start_beat, 4.0, ClipKind::Midi(midi));
        (track, clip.unwrap())
    };
    let a = add(4.0, 0.0, &[(60, 1.0), (62, 2.0)]);
    let b = add(8.0, 2.0, &[(50, 0.0), (72, 2.0), (74, 3.0)]);
    app.project.selected_clip = Some(a);
    app.project.selected_clips = [a, b].into();
    app.active_panel = ActivePanel::ClipDetail;
    app.detail.view.px_per_beat = PX_PER_BEAT;
    app.settle_detail_view();
    app.detail.view.scroll_x = 0.0;
    app.detail.scroll_y = 0.0;
    app.detail.grid =
        GridSettings { snap: true, mode: GridMode::Fixed(FixedGrid::Quarter) };
    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(1200.0)));
    app.detail.bounds.set(bounds);
    app.detail_vscroll_bounds.set(bounds);
    (a, b)
}

pub(in crate::app) fn key((track_id, clip_id): Key, index: usize) -> NoteKey {
    NoteKey { track_id, clip_id, index }
}

fn keys(clips: [(Key, &[usize]); 2]) -> BTreeSet<NoteKey> {
    clips.iter().flat_map(|(clip, notes)| notes.iter().map(|&i| key(*clip, i))).collect()
}

/// Pitch and start of the notes of a clip.
fn notes(app: &App, (track, clip): Key) -> Vec<(u8, f64)> {
    let midi = app.project.midi_clip(track, clip).unwrap();
    midi.notes.iter().map(|n| (n.pitch, n.start_beat)).collect()
}

/// Where the content of a clip starts on screen.
fn x_of(app: &App, (track, clip): Key) -> f32 {
    app.detail_offset(track, clip) as f32 * PX_PER_BEAT - app.detail.view.scroll_x
}

/// Where the mouse is `beats` and `rows` down from where [`press`] presses.
fn drag_by(beats: f32, rows: f32) -> MouseMoveEvent {
    MouseMoveEvent {
        position: point(
            px(400.0 + beats * PX_PER_BEAT),
            px(400.0 + rows * theme().piano_roll.row_h),
        ),
        pressed_button: Some(MouseButton::Left),
        ..Default::default()
    }
}

fn press(app: &mut App, note: NoteKey, edge: Option<MidiNoteResizeEdge>, cx: &mut Context<App>) {
    app.press_midi_note(note, edge, point(px(400.0), px(400.0)), false, cx);
}

/// A position in the Piano Roll, in beats and in the row of `pitch`.
pub(in crate::app) fn at(beat: f32, pitch: u8) -> Point<Pixels> {
    let row = f32::from(MAX_PITCH - pitch) + 0.5;
    point(px(beat * PX_PER_BEAT), px(row * theme().piano_roll.row_h))
}

#[gpui_kit::test]
fn notes_of_several_clips_move_as_one_edit(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let before = (notes(app, a), notes(app, b));
        let selected = keys([(a, &[0]), (b, &[1, 2])]);
        app.selection.notes = selected.clone();
        press(app, key(b, 1), None, cx);
        app.handle_mouse_move(&drag_by(1.0, -1.0), cx);
        app.handle_mouse_up(cx);
        let after = (
            vec![(61, 2.0), (62, 2.0)],
            vec![(50, 0.0), (73, 3.0), (75, 4.0)],
        );
        assert_eq!((notes(app, a), notes(app, b)), after);
        assert_eq!(app.project.selected_clip, Some(b));
        assert_eq!(app.history.undo_label(), Some("Move MIDI Notes"));

        for _ in 0..2 {
            app.select_clip(a.0, a.1, cx);
            app.undo(cx);
            assert_eq!((notes(app, a), notes(app, b)), before);
            assert_eq!(app.selection.notes, selected);
            assert_eq!(app.project.selected_clips, [a, b].into());
            app.select_clip(a.0, a.1, cx);
            app.redo(cx);
            assert_eq!((notes(app, a), notes(app, b)), after);
            assert_eq!(app.selection.notes, selected);
        }
    });
}

#[gpui_kit::test]
fn moving_notes_stops_when_the_first_of_them_cannot_go_on(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.selection.notes = keys([(a, &[0]), (b, &[1])]);
        press(app, key(b, 1), None, cx);
        app.handle_mouse_move(&drag_by(-9.0, -90.0), cx);
        assert_eq!((notes(app, a)[0], notes(app, b)[1]), ((84, 0.0), (96, 1.0)));
        app.handle_mouse_move(&drag_by(-9.0, 90.0), cx);
        assert_eq!((notes(app, a)[0], notes(app, b)[1]), ((24, 0.0), (36, 1.0)));
        app.handle_mouse_up(cx);

        app.nudge_selected_midi_notes(-1, -12, cx);
        assert_eq!((notes(app, a)[0], notes(app, b)[1]), ((24, 0.0), (36, 1.0)));
        app.nudge_selected_midi_notes(1, 12, cx);
        assert_eq!((notes(app, a)[0], notes(app, b)[1]), ((36, 1.0), (48, 2.0)));
        app.undo(cx);
        assert_eq!((notes(app, a)[0], notes(app, b)[1]), ((24, 0.0), (36, 1.0)));
        assert_eq!(app.selection.notes, keys([(a, &[0]), (b, &[1])]));
    });
}

#[gpui_kit::test]
fn notes_of_several_clips_are_resized_and_copied_together(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let before = (notes(app, a), notes(app, b));
        app.selection.notes = keys([(a, &[0]), (b, &[1])]);
        press(app, key(a, 0), Some(MidiNoteResizeEdge::End), cx);
        app.handle_mouse_move(&drag_by(1.5, 0.0), cx);
        app.handle_mouse_up(cx);
        for note in [key(a, 0), key(b, 1)] {
            assert_eq!(app.project.midi_note(note).unwrap().duration_beats, 2.0);
        }

        let copy = |copy| {
            let modifiers = Modifiers { alt: copy, ..Default::default() };
            MouseMoveEvent { modifiers, ..drag_by(1.0, 0.0) }
        };
        press(app, key(a, 0), None, cx);
        app.handle_mouse_move(&copy(true), cx);
        assert_eq!(app.selection.notes, keys([(a, &[2]), (b, &[3])]));
        app.handle_mouse_move(&copy(false), cx);
        assert_eq!(app.selection.notes, keys([(a, &[0]), (b, &[1])]));
        app.handle_mouse_move(&copy(true), cx);
        app.handle_mouse_up(cx);
        assert_eq!(notes(app, a), [&before.0[..], &[(60, 2.0)]].concat());
        assert_eq!(notes(app, b), [&before.1[..], &[(72, 3.0)]].concat());
        app.undo(cx);
        assert_eq!((notes(app, a), notes(app, b)), before);
    });
}

#[gpui_kit::test]
fn notes_are_cut_and_pasted_across_clips(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.selection.notes = keys([(a, &[0, 1]), (b, &[1])]);
        app.cut_selection(cx);
        assert_eq!(notes(app, a), []);
        assert_eq!(notes(app, b), [(50, 0.0), (74, 3.0)]);
        assert!(app.selection.notes.is_empty());

        // Everything half a beat later than it was, each note in its own clip.
        app.selection.time = Some(TimeSelection::point(b.0, 5.5));
        app.paste_selection(cx);
        assert_eq!(notes(app, a), [(60, 1.5), (62, 2.5)]);
        assert_eq!(notes(app, b), [(50, 0.0), (74, 3.0), (72, 2.5)]);
        assert_eq!(app.selection.notes, keys([(a, &[0, 1]), (b, &[2])]));
        app.undo(cx);
        assert_eq!(notes(app, a), []);
        app.undo(cx);
        assert_eq!(notes(app, a), [(60, 1.0), (62, 2.0)]);
        assert_eq!(app.selection.notes, keys([(a, &[0, 1]), (b, &[1])]));

        // One of the clips is no longer edited, so all go to the active one.
        app.select_clip(a.0, a.1, cx);
        app.paste_selection(cx);
        assert_eq!(notes(app, a)[2..], [(60, 0.0), (62, 1.0), (72, 3.0)]);
        assert_eq!(notes(app, b).len(), 3);
    });
}

/// The content of `b` starts at 2 in the Piano Roll, so its notes cannot be pasted before.
#[gpui_kit::test]
fn pasted_notes_keep_their_distance_where_a_clip_has_no_room(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.selection.notes = keys([(a, &[1]), (b, &[0])]);
        app.copy_selection(cx);
        app.selection.time = Some(TimeSelection::point(a.0, 4.0));
        app.paste_selection(cx);
        assert_eq!(notes(app, a).last(), Some(&(62, 2.0)));
        assert_eq!(notes(app, b).last(), Some(&(50, 0.0)));
    });
}

#[gpui_kit::test]
fn notes_of_several_clips_are_duplicated_and_deleted(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let before = (notes(app, a), notes(app, b));
        // From 2 to 4.5 in the Piano Roll.
        app.selection.notes = keys([(a, &[1]), (b, &[1])]);
        app.duplicate_selection(cx);
        assert_eq!(notes(app, a), [&before.0[..], &[(62, 4.5)]].concat());
        assert_eq!(notes(app, b), [&before.1[..], &[(72, 4.5)]].concat());
        assert_eq!(app.selection.notes, keys([(a, &[2]), (b, &[3])]));
        app.undo(cx);
        assert_eq!((notes(app, a), notes(app, b)), before);

        // A time selection on the track of either clip takes the notes of both.
        app.selection.notes.clear();
        app.selection.time = Some(TimeSelection::range(b.0, b.0, 6.0, 9.0));
        app.duplicate_selection(cx);
        assert_eq!(notes(app, a).last(), Some(&(62, 5.0)));
        assert_eq!(notes(app, b).last(), Some(&(72, 5.0)));
        app.undo(cx);

        app.selection.notes = keys([(a, &[0]), (b, &[0, 2])]);
        app.delete_selection(cx);
        assert_eq!((notes(app, a), notes(app, b)), (vec![(62, 2.0)], vec![(72, 2.0)]));
        assert!(app.selection.notes.is_empty());
        app.undo(cx);
        assert_eq!((notes(app, a), notes(app, b)), before);
        assert_eq!(app.selection.notes, keys([(a, &[0]), (b, &[0, 2])]));
        app.redo(cx);
        assert!(app.selection.notes.is_empty());
    });
}

#[gpui_kit::test]
fn a_marquee_and_select_all_reach_every_edited_clip(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.start_marquee_select_notes(a.0, a.1, at(2.0, 80), false, cx);
        let to = MouseMoveEvent { position: at(5.0, 55), ..drag_by(0.0, 0.0) };
        app.handle_mouse_move(&to, cx);
        app.handle_mouse_up(cx);
        assert_eq!(app.selection.notes, keys([(a, &[1]), (b, &[1])]));
        let range = |app: &App| app.selection.time.map(|s| (s.start(), s.end()));
        assert_eq!(range(app), Some((6.0, 9.0)));

        // Enter goes to the time of the notes when the marquee is forgotten.
        app.selection.time = None;
        app.selection.last_midi_timespan = None;
        assert!(app.toggle_midi_timespan_selection(cx));
        assert_eq!(range(app), Some((6.0, 8.5)));

        // The first note of `b` is not played, and `b` is not the active clip.
        app.select_all_notes(cx);
        assert_eq!(app.selection.notes, keys([(a, &[0, 1]), (b, &[1, 2])]));
        app.activate_clip(b.0, b.1, cx);
        app.select_all_notes(cx);
        assert_eq!(app.selection.notes, keys([(a, &[0, 1]), (b, &[0, 1, 2])]));

        // A click beside the notes counts from the same place.
        app.start_marquee_select_notes(b.0, b.1, at(3.0, 90), false, cx);
        app.handle_mouse_up(cx);
        assert_eq!(app.insert_marker_beat, 7.0);
    });
}

#[gpui_kit::test]
fn a_drawn_note_goes_into_the_clip_that_plays_there(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let draw = |app: &mut App, beat: f64, cx: &mut Context<App>| {
            app.start_draw_midi_note(65, beat, px(0.0), cx);
            app.handle_mouse_up(cx);
            (app.project.selected_clip.unwrap(), app.selection.notes.clone())
        };
        assert_eq!(draw(app, 3.0, cx), (a, [key(a, 2)].into()));
        assert_eq!(notes(app, a)[2], (65, 3.0));
        assert_eq!(draw(app, 5.0, cx), (b, [key(b, 3)].into()));
        assert_eq!(notes(app, b)[3], (65, 3.0));
        assert_eq!(app.project.selected_clips, [a, b].into());
        // No clip plays at beat 14, so the active one takes the note.
        assert_eq!(draw(app, 10.0, cx), (b, [key(b, 4)].into()));
        assert_eq!(notes(app, b)[4], (65, 8.0));

        // Over the second pass of a loop, the note goes to where it is heard from.
        app.project.set_midi_clip_region(a.0, a.1, 0.0, 2.0);
        assert_eq!(draw(app, 3.0, cx), (a, [key(a, 3)].into()));
        assert_eq!(notes(app, a)[3], (65, 1.0));

        // On its own, a clip also takes notes outside of its region.
        app.select_clip(a.0, a.1, cx);
        draw(app, 3.0, cx);
        assert_eq!(notes(app, a)[4], (65, 3.0));
    });
}

#[gpui_kit::test]
fn activating_a_clip_moves_nothing_and_keeps_the_others(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        // An active clip may be edited without being in the selection.
        app.project.selected_clips = [b].into();
        app.detail.view.scroll_x = 30.0;
        let place = |app: &App| {
            let span = |note| {
                let mut notes = app.editable_notes();
                notes.find(|(key, ..)| *key == note).map(|(_, _, span)| span)
            };
            (app.detail_timeline(), app.detail.view.scroll_x, span(key(a, 0)), span(key(b, 1)))
        };
        let before = place(app);
        assert_eq!((before.2, before.3), (Some((1.0, 1.5)), Some((4.0, 4.5))));

        app.selection.notes = [key(a, 0)].into();
        app.press_midi_note(key(b, 1), None, at(4.0, 72), true, cx);
        assert_eq!(app.project.selected_clip, Some(b));
        assert_eq!(app.project.selected_track, b.0);
        assert_eq!(app.project.selected_clips, [a, b].into());
        assert_eq!(app.selection.notes, keys([(a, &[0]), (b, &[1])]));
        assert_eq!(place(app), before);

        app.activate_clip(a.0, a.1, cx);
        assert_eq!(place(app), before);
        assert_eq!(app.selection.notes, keys([(a, &[0]), (b, &[1])]));
    });
}

#[gpui_kit::test]
fn focus_mode_limits_editing_to_the_active_clip(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (a, b) = app.update(cx, |app, _| edit_two_clips(app));
    let press_n = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| window.press("n", cx)).unwrap();
    };
    app.update(cx, |app, _| app.active_panel = ActivePanel::Arrangement);
    press_n(cx);
    assert!(!app.read_with(cx, |app, _| app.focus_mode));

    app.update(cx, |app, _| {
        app.active_panel = ActivePanel::ClipDetail;
        app.selection.notes = keys([(a, &[0]), (b, &[1])]);
    });
    press_n(cx);
    app.update(cx, |app, cx| {
        assert!(app.focus_mode);
        assert_eq!(app.selection.notes, [key(a, 0)].into());
        app.select_all_notes(cx);
        assert_eq!(app.selection.notes, note_keys(a.0, a.1, [0, 1]));
        // Also over the other clip, a drawn note goes into the active one.
        app.start_draw_midi_note(65, 5.0, px(0.0), cx);
        app.handle_mouse_up(cx);
        assert_eq!(notes(app, a)[2], (65, 5.0));
        assert_eq!(app.project.selected_clip, Some(a));

        app.activate_clip(b.0, b.1, cx);
        assert!(app.selection.notes.is_empty());
        app.select_all_notes(cx);
        assert_eq!(app.selection.notes, note_keys(b.0, b.1, [0, 1, 2]));
    });
    press_n(cx);
    app.update(cx, |app, cx| {
        assert!(!app.focus_mode);
        app.select_all_notes(cx);
        // Without the note drawn past the end of `a`.
        assert_eq!(app.selection.notes, keys([(a, &[0, 1]), (b, &[0, 1, 2])]));
    });
}

#[gpui_kit::test]
fn clips_beside_the_active_one_show_only_what_they_play_first(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let spans = |app: &App| -> Vec<_> {
            let of_b = app.editable_notes().filter(|(note, ..)| note.clip_id == b.1);
            of_b.map(|(note, _, span)| (note.index, span)).collect()
        };
        assert_eq!(spans(app), [(1, (4.0, 4.5)), (2, (5.0, 5.5))]);

        // Without its first beat, and up to the middle of its last note.
        app.project.clip_mut(b.0, b.1).unwrap().cut_to(1.0, 1.25);
        assert_eq!(spans(app), [(2, (5.0, 5.25))]);

        // Time goes on over the repeats of a loop.
        app.project.set_midi_clip_region(a.0, a.1, 0.0, 2.0);
        let timeline = app.detail_timeline().unwrap();
        assert!(!timeline.repeats());
        assert_eq!(timeline.playing_at(7.0), Some(3.0));

        // On its own, a clip shows all of its notes, and time repeats in it.
        app.select_clip(a.0, a.1, cx);
        assert_eq!(app.detail_offset(a.0, a.1), 0.0);
        assert_eq!(app.detail_timeline().unwrap().playing_at(7.0), Some(1.0));
        assert_eq!(app.editable_notes().count(), 2);
    });
}

#[gpui_kit::test]
fn no_note_stays_selected_without_its_clip(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let selected = keys([(a, &[0]), (b, &[1])]);
        app.selection.notes = selected.clone();
        // What is left stays where it is on screen: `b` counts from beat 6 on its own.
        app.detail.view.scroll_x = 100.0;
        app.select_clip_with_shift(a.0, a.1, true, cx);
        assert_eq!(app.project.selected_clip, Some(b));
        app.settle_detail_view();
        assert_eq!(app.selection.notes, [key(b, 1)].into());
        assert_eq!(app.detail.view.scroll_x, 20.0);

        app.select_clip_with_shift(a.0, a.1, true, cx);
        assert_eq!(app.selection.notes, [key(b, 1)].into());

        app.selection.notes = selected;
        app.remove_clip(b.0, b.1, cx);
        assert!(app.selection.notes.iter().all(|note| note.clip_id == a.1));
    });
}

#[gpui_kit::test]
fn the_edge_of_a_region_follows_the_pointer_beside_other_clips(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.detail.view.scroll_x = 80.0;
        app.start_drag_clip_region(a.0, a.1, RegionHandle::Start, px(400.0), cx);
        app.handle_mouse_move(&drag_by(1.0, 0.0), cx);
        let start = |app: &App| {
            let active = app.edited_clips()[0];
            active.offset + active.timeline.content_start
        };
        assert_eq!((start(app), app.detail_offset(b.0, b.1)), (1.0, 2.0));

        // The clip still starts at beat 4, and now plays its content one beat earlier. `b` stays.
        let before = x_of(app, b);
        app.handle_mouse_up(cx);
        app.settle_detail_view();
        assert_eq!(app.detail_timeline().unwrap().origin(), 3.0);
        assert_eq!(x_of(app, b), before);
    });
}

/// Through the window: what is drawn can be clicked where it is drawn.
#[gpui_kit::test]
fn clicking_a_note_or_the_bar_of_another_clip_makes_it_active(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (a, b) = app.update(cx, |app, cx| {
        let clips = edit_two_clips(app);
        // Leaves room for the notes.
        app.midi_lanes.velocity.shown = false;
        app.midi_lanes.probability.shown = false;
        app.notify_all(cx);
        clips
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    app.update(cx, |app, _| app.scroll_detail_to_note_if_needed(72, 4.0, true));
    // From the top left of the notes.
    let click = |to: Point<Pixels>, cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let at = to + app.read(cx).detail.bounds.get().origin;
            window.drag(at, at, cx);
        })
        .unwrap();
    };
    let note = app.read_with(cx, |app, _| {
        at(4.25, 72) - point(px(app.detail.view.scroll_x), px(app.detail.scroll_y))
    });
    click(note, cx);
    app.read_with(cx, |app, _| {
        assert_eq!(app.project.selected_clip, Some(b));
        assert_eq!(app.project.selected_clips, [a, b].into());
        assert_eq!(app.selection.notes, [key(b, 1)].into());
    });
    let click_bar = |clip: Key, cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let at = bar(app.read(cx), clip).center();
            window.drag(at, at, cx);
        })
        .unwrap();
    };
    click_bar(a, cx);
    app.update(cx, |app, cx| {
        assert_eq!(app.project.selected_clip, Some(a));
        app.toggle_focus_mode(cx);
    });
    // In Focus Mode as well.
    click(note, cx);
    app.read_with(cx, |app, _| {
        assert_eq!(app.project.selected_clip, Some(b));
        assert_eq!(app.selection.notes, [key(b, 1)].into());
    });
}

#[gpui_kit::test]
fn a_clip_under_the_region_of_the_active_one_can_be_clicked(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (a, next) = app.update(cx, |app, cx| {
        let (a, _) = edit_two_clips(app);
        // The region of `a` goes on for 8 beats, over the clip after it.
        app.project.set_midi_clip_region(a.0, a.1, 0.0, 12.0);
        let midi = ClipKind::Midi(MidiClip::new(vec![]));
        let next = (a.0, app.project.add_clip(a.0, "Next", 8.0, 4.0, midi).unwrap());
        app.project.selected_clips = [a, next].into();
        app.notify_all(cx);
        (a, next)
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let at = bar(app.read(cx), next).center();
        window.drag(at, at, cx);
    })
    .unwrap();
    app.read_with(cx, |app, _| {
        assert_eq!(app.project.selected_clip, Some(next));
        assert_eq!(app.project.selected_clips, [a, next].into());
    });
}

#[gpui_kit::test]
fn an_imported_clip_is_edited_on_its_own(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    let (_, b) = app.update(cx, |app, _| edit_two_clips(app));
    // One note, a quarter long.
    let path = std::env::temp_dir().join(format!("daw-import-{}.mid", std::process::id()));
    let mut file = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x0c".to_vec();
    file.extend([0, 0x90, 60, 100, 0x60, 0x80, 60, 0, 0, 0xff, 0x2f, 0]);
    std::fs::write(&path, file).unwrap();
    app.update(cx, |app, cx| app.import_files(Some(b.0), vec![path.clone()], 32.0, cx));
    cx.run_until_parked();
    std::fs::remove_file(path).unwrap();
    app.read_with(cx, |app, _| {
        let [clip] = app.edited_clips()[..] else { panic!("only the import") };
        assert_eq!((clip.track_id, clip.clip.start_beat), (b.0, 32.0));
        assert_eq!(app.project.selected_clips, [(b.0, clip.clip.id)].into());
    });
}

#[gpui_kit::test]
fn selected_notes_show_wherever_they_go(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let shown = |app: &App| app.editable_notes().map(|(key, ..)| key).collect::<BTreeSet<_>>();
        app.activate_clip(b.0, b.1, cx);
        app.select_all_notes(cx);
        app.activate_clip(a.0, a.1, cx);
        assert_eq!(app.selection.notes, keys([(a, &[0, 1]), (b, &[0, 1, 2])]));
        assert!(app.selection.notes.is_subset(&shown(app)));

        // Without the selection, what `b` leaves out is hidden again, and safe.
        app.selection.notes.clear();
        assert!(!shown(app).contains(&key(b, 0)));
        app.select_all_notes(cx);
        app.delete_selection(cx);
        assert_eq!(notes(app, b), [(50, 0.0)]);
        app.undo(cx);

        // Out of the region of `b`, and back.
        app.activate_clip(a.0, a.1, cx);
        app.selection.notes = [key(b, 2)].into();
        for _ in 0..5 {
            app.nudge_selected_midi_notes(1, 0, cx);
            assert!(shown(app).contains(&key(b, 2)));
        }
        assert_eq!(notes(app, b)[2], (74, 8.0));
        app.nudge_selected_midi_notes(-1, 0, cx);
        assert_eq!(notes(app, b)[2], (74, 7.0));
        for copy in [3, 4] {
            app.duplicate_selection(cx);
            assert_eq!(app.selection.notes, [key(b, copy)].into());
            assert!(shown(app).contains(&key(b, copy)));
        }
    });
}

#[gpui_kit::test]
fn notes_of_one_clip_are_pasted_where_they_would_be_drawn(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.selection.notes = [key(a, 0)].into();
        app.copy_selection(cx);
        for active in [a, b] {
            app.activate_clip(active.0, active.1, cx);
            app.selection.time = Some(TimeSelection::point(active.0, 9.0));
            app.paste_selection(cx);
            assert_eq!(notes(app, b).last(), Some(&(60, 3.0)));
            assert_eq!(notes(app, a).len(), 2);
            app.undo(cx);
        }

        // Over the second pass of a loop, to where it is heard from.
        app.project.set_midi_clip_region(a.0, a.1, 0.0, 2.0);
        app.selection.time = Some(TimeSelection::point(b.0, 7.0));
        app.paste_selection(cx);
        assert_eq!(notes(app, a).last(), Some(&(60, 1.0)));

        // Without an insert position, to the start of the active clip.
        app.activate_clip(b.0, b.1, cx);
        app.selection.time = None;
        app.paste_selection(cx);
        assert_eq!(notes(app, b).last(), Some(&(60, 2.0)));
    });
}

#[gpui_kit::test]
fn what_stays_in_the_clip_detail_stays_in_place(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.activate_clip(b.0, b.1, cx);
        app.detail.view.scroll_x = 100.0;
        let before = x_of(app, b);
        let check = |app: &mut App, edited: usize, change: &mut dyn FnMut(&mut App)| {
            change(app);
            app.settle_detail_view();
            assert_eq!((app.edited_clips().len(), x_of(app, b)), (edited, before));
        };
        check(app, 1, &mut |app| app.select_track(b.0, cx));
        check(app, 2, &mut |app| app.select_clip_with_shift(a.0, a.1, true, cx));
        check(app, 1, &mut |app| app.remove_clip(a.0, a.1, cx));
    });
}

#[gpui_kit::test]
fn undo_shows_other_clips_without_moving_those_that_stay(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.select_clip(b.0, b.1, cx);
        app.settle_detail_view();
        app.selection.notes = [key(b, 1)].into();
        app.nudge_selected_midi_notes(1, 0, cx);
        app.select_clip_with_shift(a.0, a.1, true, cx);
        app.settle_detail_view();
        app.detail.view.scroll_x = 90.0;
        let before = x_of(app, b);
        app.undo(cx);
        assert_eq!((app.edited_clips().len(), x_of(app, b)), (1, before));
    });
}

#[gpui_kit::test]
fn a_marquee_in_the_arrangement_leaves_the_clip_detail_in_place(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.project.move_clip(b.0, b.1, 66.0);
        app.select_clip(b.0, b.1, cx);
        app.settle_detail_view();
        let before = x_of(app, b);
        app.arrangement.view.px_per_beat = 10.0;
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(2000.0), px(1200.0)));
        app.arrangement.bounds.set(bounds);
        app.arrangement.view.bounds.set(bounds);
        app.start_marquee_select_clips(Some(a.0), point(px(0.0), px(0.0)), false, cx);
        let to = MouseMoveEvent { position: point(px(800.0), px(1000.0)), ..drag_by(0.0, 0.0) };
        app.handle_mouse_move(&to, cx);
        app.handle_mouse_up(cx);
        app.settle_detail_view();
        assert_eq!(app.project.selected_clips, [a, b].into());
        assert_eq!(app.detail_offset(b.0, b.1), 60.0);
        assert_eq!(x_of(app, b), before);
    });
}

/// Change something, draw the window, and return where the Clip Detail is scrolled to.
fn scroll_after(
    handle: AnyWindowHandle,
    app: &Entity<App>,
    cx: &mut TestAppContext,
    change: impl FnOnce(&mut App, &mut Context<App>),
) -> (f32, f32) {
    app.update(cx, |app, cx| {
        change(app, cx);
        app.notify_all(cx);
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    app.read_with(cx, |app, _| (app.detail.view.scroll_x, app.detail.scroll_y))
}

#[gpui_kit::test]
fn a_clicked_clip_is_scrolled_to_unless_it_can_be_seen(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (a, b) = app.update(cx, |app, _| edit_two_clips(app));
    let mut after = |change: &mut dyn FnMut(&mut App, &mut Context<App>)| {
        scroll_after(handle, &app, cx, change)
    };
    let edit_both = |app: &mut App, active: Key, scroll: (f32, f32)| {
        app.project.selected_clips = [a, b].into();
        app.project.selected_clip = Some(active);
        app.settle_detail_view();
        (app.detail.view.scroll_x, app.detail.scroll_y) = scroll;
    };
    // The notes of `b` that play.
    let row = f32::from(MAX_PITCH - 75) * theme().piano_roll.row_h;
    after(&mut |app, _| edit_both(app, a, (100.0, row)));
    assert_eq!(after(&mut |app, cx| app.select_clip(b.0, b.1, cx)), (20.0, row));
    // Another clip in its place, whose region starts at 2 after that of `a`.
    assert_eq!(after(&mut |app, cx| app.select_clip(a.0, a.1, cx)).0, 0.0);
    assert_eq!(after(&mut |app, cx| app.select_clip(b.0, b.1, cx)).0, 2.0 * PX_PER_BEAT - 32.0);

    // Far from the clip that is clicked, whether or not it is the active one.
    for active in [a, b] {
        after(&mut |app, _| {
            app.project.move_clip(b.0, b.1, 104.0);
            edit_both(app, active, (3900.0, row));
        });
        let (x, y) = after(&mut |app, cx| app.select_clip(a.0, a.1, cx));
        assert_eq!(x, 0.0);
        assert_ne!(y, row);
    }

    // At the right time, but not at its pitches.
    after(&mut |app, _| edit_both(app, b, (0.0, 0.0)));
    assert_ne!(after(&mut |app, cx| app.select_clip(a.0, a.1, cx)).1, 0.0);
}

#[gpui_kit::test]
fn a_clip_that_replaces_the_one_shown_leaves_the_scroll_position(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let mut after = |change: &mut dyn FnMut(&mut App, &mut Context<App>)| {
        scroll_after(handle, &app, cx, change)
    };
    let mut clip = None;
    after(&mut |app, cx| {
        let (a, _) = edit_two_clips(app);
        app.project.clip_mut(a.0, a.1).unwrap().length_beats = 64.0;
        app.project.set_midi_clip_region(a.0, a.1, 0.0, 64.0);
        app.select_clip(a.0, a.1, cx);
        clip = Some(a);
    });
    let (track, clip) = clip.unwrap();
    let scroll = (900.0, 300.0);
    let commands: [&dyn Fn(&mut App, &mut Context<App>); 3] = [
        &|app, cx| app.split_clip_at_beat(track, clip, 25.0, cx),
        &|app, cx| app.duplicate_clips(&[(track, clip)], cx),
        &|app, cx| {
            app.selection.time = Some(TimeSelection::range(track, track, 4.0, 40.0));
            app.join_selection(cx);
        },
    ];
    for command in commands {
        after(&mut |app, _| (app.detail.view.scroll_x, app.detail.scroll_y) = scroll);
        assert_eq!(after(&mut |app, cx| command(app, cx)), scroll);
        assert_eq!(after(&mut |app, cx| {
            assert_ne!(app.project.selected_clip, Some((track, clip)));
            app.undo(cx);
            assert_eq!(app.project.selected_clip, Some((track, clip)));
        }), scroll);
    }
}

#[gpui_kit::test]
fn undoing_copied_clips_leaves_the_scroll_position(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let mut after = |change: &mut dyn FnMut(&mut App, &mut Context<App>)| {
        scroll_after(handle, &app, cx, change)
    };
    let mut clips = BTreeSet::new();
    let scroll = after(&mut |app, cx| {
        let (a, b) = edit_two_clips(app);
        clips = [a, b].into();
        (app.detail.view.scroll_x, app.detail.scroll_y) = (60.0, 300.0);
        app.snapshot_selected_clips_for_drag();
        let focus = FocusTarget::Clip { track_id: a.0, clip_id: a.1, start_beat: 4.0 };
        app.begin_drag_undo("Move Clips", focus);
        app.drag.state = Some(DragState::MoveClip {
            track_id: a.0,
            clip_id: a.1,
            start_beat: 4.0,
            start_x: px(400.0),
            start_scroll_x: app.arrangement.view.scroll_x,
            current_x: px(400.0),
            has_dragged: false,
        });
        cx.notify();
    });
    assert_eq!(scroll, (60.0, 300.0));
    let copy = |beats, alt| MouseMoveEvent {
        modifiers: Modifiers { alt, ..Default::default() },
        ..drag_by(beats, 0.0)
    };
    for (beats, alt) in [(6.0, false), (7.0, true), (7.0, false), (8.0, true)] {
        assert_eq!(after(&mut |app, cx| app.handle_mouse_move(&copy(beats, alt), cx)), scroll);
    }
    assert_eq!(after(&mut |app, cx| {
        app.handle_mouse_up(cx);
        assert!(app.project.selected_clips.is_disjoint(&clips));
    }), scroll);
    assert_eq!(after(&mut |app, cx| {
        app.undo(cx);
        assert_eq!(app.project.selected_clips, clips);
    }), scroll);
}

#[gpui_kit::test]
fn following_before_the_next_draw_leaves_the_view_in_place(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.project.move_clip(b.0, b.1, 36.0);
        app.project.set_midi_clip_region(b.0, b.1, 0.0, 64.0);
        app.project.clip_mut(b.0, b.1).unwrap().length_beats = 64.0;
        app.detail.view.bounds.set(app.detail.bounds.get());
        app.select_clip(b.0, b.1, cx);
        app.settle_detail_view();
        app.detail.view.scroll_x = 200.0;
        app.settings.follow_playback = true;
        app.transport.is_playing = true;
        // 400 px into the content of `b`.
        app.playhead_samples = 46.0 * 60.0 / app.project.bpm * app.engine_sample_rate() as f64;
        app.transport.sample_position = app.playhead_samples as u64;
        app.project.selected_clips = [a, b].into();
        app.follow_playhead(cx);
        assert_eq!(x_of(app, b), -200.0);
        app.settle_detail_view();
        assert_eq!(x_of(app, b), -200.0);
    });
}

#[gpui_kit::test]
fn several_clips_share_the_grid_of_the_arrangement(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        // The Piano Roll starts at beat 3.5, off the grid.
        app.project.move_clip(a.0, a.1, 3.5);
        press(app, key(b, 1), None, cx);
        app.handle_mouse_move(&drag_by(0.0, -1.0), cx);
        assert_eq!(notes(app, b)[1], (73, 2.0));
        app.handle_mouse_move(&drag_by(1.2, 0.0), cx);
        app.handle_mouse_up(cx);
        assert_eq!(notes(app, b)[1], (72, 3.0));
        app.nudge_selected_midi_notes(1, 0, cx);
        assert_eq!(notes(app, b)[1], (72, 4.0));

        // The second note of `a` sounds from 5.5 to 6 in the arrangement.
        let resized = |app: &mut App, edge, beats, cx: &mut Context<App>| {
            app.selection.notes.clear();
            press(app, key(a, 1), Some(edge), cx);
            app.handle_mouse_move(&drag_by(beats, 0.0), cx);
            app.handle_mouse_up(cx);
            let note = app.project.midi_note(key(a, 1)).unwrap().clone();
            app.undo(cx);
            (3.5 + note.start_beat, note.duration_beats)
        };
        assert_eq!(resized(app, MidiNoteResizeEdge::End, 0.7, cx), (5.5, 1.5));
        assert_eq!(resized(app, MidiNoteResizeEdge::Start, -0.7, cx), (5.0, 1.0));

        app.start_marquee_select_notes(a.0, a.1, at(1.2, 80), false, cx);
        let to = MouseMoveEvent { position: at(5.2, 55), ..drag_by(0.0, 0.0) };
        app.handle_mouse_move(&to, cx);
        app.handle_mouse_up(cx);
        assert_eq!(app.selection.time.map(|s| (s.start(), s.end())), Some((5.0, 9.0)));
        app.start_marquee_select_notes(a.0, a.1, at(3.2, 90), false, cx);
        app.handle_mouse_up(cx);
        assert_eq!(app.insert_marker_beat, 7.0);

        // The region of `a` starts at 3.5.
        app.start_drag_clip_region(a.0, a.1, RegionHandle::Start, px(400.0), cx);
        app.handle_mouse_move(&drag_by(0.7, 0.0), cx);
        app.handle_mouse_up(cx);
        assert_eq!(app.project.midi_clip(a.0, a.1).unwrap().offset_beats, 0.5);
        app.undo(cx);

        // Of its own, a clip has a grid that starts with its content.
        app.select_clip(a.0, a.1, cx);
        assert_eq!(app.detail_grid_shift(), None);
        app.selection.notes = [key(a, 0)].into();
        app.nudge_selected_midi_notes(1, 0, cx);
        assert_eq!(notes(app, a)[0], (60, 2.0));
    });
}

#[gpui_kit::test]
fn the_grid_goes_on_before_the_start_of_the_arrangement(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (_, b) = edit_two_clips(app);
        // Its content starts at -1.5.
        app.project.move_clip(b.0, b.1, 0.5);
        assert_eq!(app.detail_grid_shift().unwrap() % 1.0, 0.5);
        app.activate_clip(b.0, b.1, cx);
        app.selection.notes = [key(b, 1)].into();
        app.nudge_selected_midi_notes(-1, 0, cx);
        assert_eq!(notes(app, b)[1], (72, 1.5));
    });
}

/// Through the window, as that is where the pointer meets the grid.
#[gpui_kit::test]
fn a_note_is_drawn_on_the_grid_of_the_arrangement(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, b) = app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.project.move_clip(a.0, a.1, 3.5);
        app.settle_detail_view();
        app.piano_roll_draw_mode = true;
        app.midi_lanes.velocity.shown = false;
        app.midi_lanes.probability.shown = false;
        app.notify_all(cx);
        (a, b)
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    app.update(cx, |app, _| app.scroll_detail_to_note_if_needed(65, 6.0, true));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let detail = &app.read(cx).detail;
        let scroll = point(px(detail.view.scroll_x), px(detail.scroll_y));
        // Beat 9.5 of the arrangement.
        let to = detail.bounds.get().origin + at(6.0, 65) - scroll;
        window.drag(to, to, cx);
    })
    .unwrap();
    app.read_with(cx, |app, _| assert_eq!(notes(app, b).last(), Some(&(65, 3.0))));
}

#[gpui_kit::test]
fn delete_with_a_time_selection_is_about_notes_in_the_piano_roll(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let placement = |app: &App| {
            [a, b].map(|(track, clip)| {
                let clip = app.project.clip(track, clip).unwrap();
                (clip.start_beat, clip.length_beats)
            })
        };
        let before = placement(app);
        app.selection.time = Some(TimeSelection::range(a.0, a.0, 5.0, 11.0));
        app.delete_selection(cx);
        assert_eq!((notes(app, a), notes(app, b)), (vec![], vec![(50, 0.0)]));
        assert_eq!(placement(app), before);
        app.undo(cx);

        app.select_clip(a.0, a.1, cx);
        app.active_panel = ActivePanel::ClipDetail;
        app.selection.notes.clear();
        app.selection.time = Some(TimeSelection::range(a.0, a.0, 5.0, 6.0));
        app.delete_selection(cx);
        assert_eq!(notes(app, a), [(62, 2.0)]);

        app.selection.time = Some(TimeSelection::range(a.0, a.0, 7.0, 8.0));
        app.delete_selection(cx);
        assert_eq!(notes(app, a), [(62, 2.0)]);
        assert_eq!(placement(app), before);
    });
}

#[gpui_kit::test]
fn notes_cut_from_their_middle_are_pasted_whole(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let both = |app: &App| {
            [a, b].map(|(track, clip)| {
                let mut notes = app.project.midi_clip(track, clip).unwrap().notes.to_vec();
                notes.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
                notes
            })
        };
        let before = both(app);
        app.selection.time = Some(TimeSelection::range(a.0, a.0, 5.25, 8.25));
        app.cut_selection(cx);
        assert_eq!((notes(app, a).len(), notes(app, b).len()), (0, 2));
        app.paste_selection(cx);
        assert_eq!(both(app), before);

        // Where the first note has no room for its beginning, only that is lost.
        app.undo(cx);
        app.selection.time = Some(TimeSelection::point(a.0, 4.125));
        app.paste_selection(cx);
        let [first, second] = &both(app)[0][..] else { panic!("two notes") };
        assert_eq!((first.start_beat, first.duration_beats), (0.0, 0.375));
        assert_eq!((second.start_beat, second.duration_beats), (0.875, 0.5));
    });
}

#[gpui_kit::test]
fn a_time_selection_reaches_the_edited_clips_from_any_track(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let first = app.project.tracks[0].id;
        assert!(first != a.0 && first != b.0);
        app.selection.time = Some(TimeSelection::range(first, b.0, 4.0, 12.0));
        app.cut_selection(cx);
        assert_eq!((notes(app, a).len(), notes(app, b).len()), (0, 1));
        assert!(matches!(&app.clipboard, Some(DawClipboard::MidiNotes { notes, .. }) if notes.len() == 4));

        app.selection.time = Some(TimeSelection::range(first, first, 4.0, 12.0));
        assert_eq!(app.detail_time_selection(), None);
    });
}

/// Clip ids repeat between projects.
#[gpui_kit::test]
fn notes_from_another_project_go_to_the_active_clip(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.selection.notes = keys([(a, &[0]), (b, &[1])]);
        app.copy_selection(cx);
        app.show_project(LoadedProject::from(Project::new_default(48_000)), None, cx);
        assert_eq!(edit_two_clips(app), (a, b));
        app.activate_clip(b.0, b.1, cx);
        app.paste_selection(cx);
        assert_eq!((notes(app, a).len(), notes(app, b).len()), (2, 5));
    });
}

#[gpui_kit::test]
fn focus_mode_needs_several_clips(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, _) = edit_two_clips(app);
        app.select_clip(a.0, a.1, cx);
        app.active_panel = ActivePanel::ClipDetail;
        app.toggle_focus_mode(cx);
        assert!(!app.focus_mode);
    });
}

#[gpui_kit::test]
fn a_lane_is_drawn_over_the_notes_of_an_offset_clip(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        app.activate_clip(b.0, b.1, cx);
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(76.0)));
        app.midi_lanes.velocity.bounds.set(bounds);
        let velocities = |app: &App, (track, clip): Key| -> Vec<u8> {
            app.project.midi_clip(track, clip).unwrap().notes.iter().map(|n| n.velocity).collect()
        };
        // A selected note of another clip does not limit the drawing.
        app.selection.notes = [key(a, 0)].into();
        let from = point(px(4.0 * PX_PER_BEAT), px(76.0));
        app.start_draw_midi_lane(b.0, b.1, MidiLaneKind::Velocity, from, false, cx);
        app.handle_mouse_up(cx);
        assert_eq!((velocities(app, a), velocities(app, b)), (vec![100; 2], vec![100, 1, 100]));
    });
}
