use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use daw_core::{AudioBuffer, AudioClip, ClipKind, MidiClip, TrackKind, WarpMarker};
use daw_ui::{RegionHandle, theme};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, KeyDownEvent, KeyUpEvent, Keystroke,
    Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, Window,
    point, px, size, test::TestWindowExt as _,
};

use crate::app::edited_clips::KEY_REPEAT;
use crate::app::edited_clips::tests::{App, Key, PX_PER_BEAT, at, edit_two_clips, key};
use crate::app::tests::open_test_daw_sized;
use crate::app::{ActivePanel, AutomationMenuKind, TimeSelection};
use crate::ui::command_palette::build_palette_model;

const NONE: Modifiers =
    Modifiers { control: false, alt: false, shift: false, platform: false, function: false };

/// Two edited clips on two tracks, and one after the first on its track.
fn open_clips(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<App>, [Key; 3]) {
    // High enough for all panels to have the height they start with.
    let (handle, app) = open_test_daw_sized(size(px(1360.0), px(930.0)), cx);
    let clips = app.update(cx, |app, cx| {
        let (a, b) = edit_two_clips(app);
        let midi = ClipKind::Midi(MidiClip::new(vec![]));
        let next = (a.0, app.project.add_clip(a.0, "Next", 8.0, 4.0, midi).unwrap());
        app.project.selected_clip = Some(a);
        app.project.selected_clips = [a, b, next].into();
        // Leaves room for the notes.
        app.midi_lanes.velocity.shown = false;
        app.midi_lanes.probability.shown = false;
        app.notify_all(cx);
        [a, next, b]
    });
    draw(handle, cx);
    app.update(cx, |app, _| app.scroll_detail_to_note_if_needed(62, 2.0, true));
    draw(handle, cx);
    (handle, app, clips)
}

fn in_window<R>(
    handle: AnyWindowHandle,
    cx: &mut TestAppContext,
    run: impl FnOnce(&mut Window, &mut gpui_kit::App) -> R,
) -> R {
    cx.update_window(handle, |_, window, cx| run(window, cx)).unwrap()
}

fn draw(handle: AnyWindowHandle, cx: &mut TestAppContext) {
    in_window(handle, cx, |window, cx| window.render_frame(cx));
}

/// The part of a clip's bar that is in view, in the window.
pub(in crate::app) fn bar(app: &App, clip: Key) -> Bounds<Pixels> {
    let rows = app.clip_bar_rows();
    let above = rows.iter().rev().position(|&track| track == clip.0).unwrap();
    let grid = app.detail.bounds.get();
    let bottom = px(theme().timeline.lane_h + above as f32 * app.clip_bar_h());
    let (start, end) = app.edited_clips().iter().find(|c| c.id() == clip).unwrap().span();
    let x_of = |beat: f64| {
        let x = beat as f32 * app.detail.view.px_per_beat - app.detail.view.scroll_x;
        grid.left() + px(x.max(0.0)).min(grid.size.width)
    };
    Bounds::from_corners(
        point(x_of(start), grid.top() - bottom - px(app.clip_bar_h())),
        point(x_of(end), grid.top() - bottom),
    )
}

/// Press at `from` and release at `to`.
fn drag(
    handle: AnyWindowHandle,
    from: Point<Pixels>,
    to: Point<Pixels>,
    modifiers: Modifiers,
    cx: &mut TestAppContext,
) {
    let hold = |modifiers| {
        PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, ..Default::default() })
    };
    in_window(handle, cx, |window, cx| {
        window.dispatch_event(hold(modifiers), cx);
        window.drag(from, to, cx);
        window.dispatch_event(hold(NONE), cx);
        window.render_frame(cx);
    });
}

fn center(app: &Entity<App>, clip: Key, cx: &TestAppContext) -> Point<Pixels> {
    app.read_with(cx, |app, _| bar(app, clip).center())
}

fn click_bar(
    handle: AnyWindowHandle,
    app: &Entity<App>,
    clip: Key,
    modifiers: Modifiers,
    cx: &mut TestAppContext,
) {
    draw(handle, cx);
    let at = center(app, clip, cx);
    drag(handle, at, at, modifiers, cx);
}

fn move_to(handle: AnyWindowHandle, position: Point<Pixels>, cx: &mut TestAppContext) {
    in_window(handle, cx, |window, cx| {
        let event = MouseMoveEvent { position, ..Default::default() };
        window.dispatch_event(PlatformInput::MouseMove(event), cx);
        window.render_frame(cx);
    });
}

/// Where a place in the notes is in the window.
fn in_grid(app: &App, place: Point<Pixels>) -> Point<Pixels> {
    let scrolled = point(px(app.detail.view.scroll_x), px(app.detail.scroll_y));
    app.detail.bounds.get().origin + place - scrolled
}

fn click_grid(
    handle: AnyWindowHandle,
    app: &Entity<App>,
    place: Point<Pixels>,
    cx: &mut TestAppContext,
) {
    let place = app.read_with(cx, |app, _| in_grid(app, place));
    drag(handle, place, place, NONE, cx);
}

/// Start and end of the region of a clip in its content.
fn region(app: &App, (track, clip): Key) -> (f64, f64) {
    let timeline = app.project.clip(track, clip).unwrap().timeline(app.project.bpm);
    (timeline.content_start, timeline.content_end())
}

#[gpui_kit::test]
fn clicked_bars_are_selected_until_a_click_elsewhere(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    let state = |cx: &TestAppContext| {
        app.read_with(cx, |app, _| (app.project.selected_clip.unwrap(), app.selected_clip_bars()))
    };
    app.update(cx, |app, _| app.selection.notes = [key(a, 0)].into());
    click_bar(handle, &app, b, NONE, cx);
    assert_eq!(state(cx), (b, [b].into()));
    app.read_with(cx, |app, _| {
        assert!(app.selection.notes.is_empty() && !app.history.can_undo());
        assert_eq!(app.project.selected_clips, [a, next, b].into());
    });
    click_grid(handle, &app, at(1.5, 62), cx);
    assert_eq!(state(cx), (b, [].into()));

    let cmd = cx.read(Modifiers::secondary_key);
    click_bar(handle, &app, a, NONE, cx);
    click_bar(handle, &app, b, cmd, cx);
    assert_eq!(state(cx), (a, [a, b].into()));
    click_bar(handle, &app, b, cmd, cx);
    assert_eq!(state(cx), (a, [a].into()));
    // The bars of a track come before those of the next one.
    click_bar(handle, &app, b, Modifiers::shift(), cx);
    assert_eq!(state(cx), (a, [a, next, b].into()));

    app.update(cx, |app, cx| app.toggle_focus_mode(cx));
    assert_eq!(state(cx), (a, [a].into()));
    click_bar(handle, &app, next, cmd, cx);
    assert_eq!(state(cx), (next, [next].into()));

    // Selected notes and selected bars exclude each other.
    app.update(cx, |app, cx| app.select_all_notes(cx));
    app.update(cx, |app, _| app.selection.notes = [key(a, 0)].into());
    draw(handle, cx);
    assert_eq!(state(cx).1, [].into());
}

#[gpui_kit::test]
fn a_marker_can_be_dragged_without_making_its_clip_active(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    let drag_end = |clip: Key, beats: f32, cx: &mut TestAppContext| {
        draw(handle, cx);
        let bar = app.read_with(cx, |app, _| bar(app, clip));
        let end = point(bar.right() - px(2.0), bar.center().y);
        drag(handle, end, end + point(px(beats * PX_PER_BEAT), px(0.0)), NONE, cx);
    };
    let regions = |cx: &TestAppContext| {
        app.read_with(cx, |app, _| [a, next, b].map(|clip| region(app, clip)))
    };
    let before = regions(cx);
    assert_eq!(before, [(0.0, 4.0), (0.0, 4.0), (2.0, 6.0)]);
    drag_end(b, -1.0, cx);
    assert_eq!(regions(cx), [(0.0, 4.0), (0.0, 4.0), (2.0, 5.0)]);
    app.update(cx, |app, cx| {
        assert_eq!(app.project.selected_clip, Some(a));
        assert!(app.selected_clip_bars().is_empty());
        app.undo(cx);
        app.project.selected_clips = [a, next, b].into();
        app.activate_clip(a.0, a.1, cx);
    });

    // The marker of a selected bar takes those of the others with it.
    click_bar(handle, &app, a, NONE, cx);
    let cmd = cx.read(Modifiers::secondary_key);
    click_bar(handle, &app, b, cmd, cx);
    drag_end(b, -2.0, cx);
    assert_eq!(regions(cx), [(0.0, 2.0), (0.0, 4.0), (2.0, 4.0)]);
    app.update(cx, |app, cx| {
        assert_eq!(app.selected_clip_bars(), [a, b].into());
        app.undo(cx);
        assert!(!app.history.can_undo());
    });
    assert_eq!(regions(cx), before);
}

#[gpui_kit::test]
fn a_dragged_region_stops_where_the_shortest_has_to(cx: &mut TestAppContext) {
    let (_, app, [a, _, b]) = open_clips(cx);
    app.update(cx, |app, cx| {
        app.project.set_midi_clip_region(b.0, b.1, 2.0, 3.0);
        app.selection.clip_bars = [a, b].into();
        app.start_drag_clip_region(a.0, a.1, RegionHandle::End, px(400.0), cx);
        app.handle_mouse_move(&drag_from_400(-2.0), cx);
        let (start, end) = region(app, b);
        assert_eq!((region(app, a), start), ((0.0, 2.0), 2.0));
        assert!(end > start && end < 2.5);
        // Nothing is lost on the way back.
        app.handle_mouse_move(&drag_from_400(1.0), cx);
        assert_eq!((region(app, a), region(app, b)), ((0.0, 5.0), (2.0, 4.0)));
    });
}

fn drag_from_400(beats: f32) -> gpui_kit::MouseMoveEvent {
    gpui_kit::MouseMoveEvent {
        position: point(px(400.0 + beats * PX_PER_BEAT), px(0.0)),
        pressed_button: Some(gpui_kit::MouseButton::Left),
        ..Default::default()
    }
}

#[gpui_kit::test]
fn commands_are_about_the_clips_of_selected_bars(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    click_bar(handle, &app, b, NONE, cx);
    in_window(handle, cx, |window, cx| window.press("secondary-d", cx));
    app.update(cx, |app, cx| {
        let copy = app.project.selected_clip.unwrap();
        assert!(copy.0 == b.0 && copy != b);
        assert_eq!(app.project.clip(copy.0, copy.1).unwrap().start_beat, 12.0);
        // It is edited beside the others.
        assert_eq!(app.project.selected_clips, [a, next, b, copy].into());
        assert_eq!(app.selected_clip_bars(), [copy].into());
        app.undo(cx);
        assert_eq!(app.project.track(b.0).unwrap().clips.len(), 1);
        app.project.selected_clips = [a, next, b].into();
        app.activate_clip(a.0, a.1, cx);
    });

    click_bar(handle, &app, a, NONE, cx);
    in_window(handle, cx, |window, cx| window.press("delete", cx));
    app.update(cx, |app, cx| {
        assert!(app.project.clip(a.0, a.1).is_none());
        assert_eq!(app.project.selected_clips, [next, b].into());
        app.undo(cx);

        // In the arrangement, they are about all that is selected there.
        app.project.selected_clips = [a, next].into();
        app.selection.clip_bars = [a].into();
        app.active_panel = ActivePanel::Arrangement;
        assert_eq!(app.clips_to_edit(), [a, next]);
    });
}

/// A place in the first lane of the arrangement.
fn arrangement_lane(app: &Entity<App>, cx: &TestAppContext) -> Point<Pixels> {
    let origin = app.read_with(cx, |app, _| app.arrangement.bounds.get().origin);
    origin + point(px(300.0), px(10.0))
}

/// Set whenever the Clip Detail has to be drawn again.
fn clip_detail_redraws(app: &Entity<App>, cx: &mut TestAppContext) -> Rc<Cell<bool>> {
    let redrawn = Rc::new(Cell::new(false));
    let panel = app.read_with(cx, |app, _| app.panels.clip_detail.clone());
    let is_redrawn = redrawn.clone();
    cx.update(|cx| cx.observe(&panel, move |_, _| is_redrawn.set(true))).detach();
    redrawn
}

fn press(button: MouseButton, position: Point<Pixels>) -> PlatformInput {
    let press = MouseDownEvent { button, position, click_count: 1, ..Default::default() };
    PlatformInput::MouseDown(press)
}

fn zoom(position: Point<Pixels>, cx: &TestAppContext) -> PlatformInput {
    PlatformInput::Scroll(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(20.0))),
        modifiers: cx.read(Modifiers::secondary_key),
        ..Default::default()
    })
}

#[gpui_kit::test]
fn notes_are_deselected_once_the_arrangement_is_active(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    let (lane, redrawn) = (arrangement_lane(&app, cx), clip_detail_redraws(&app, cx));
    let send = |event: &PlatformInput, cx: &mut TestAppContext| {
        in_window(handle, cx, |window, cx| {
            window.dispatch_event(event.clone(), cx);
            window.render_frame(cx);
        });
    };
    let state = |cx: &TestAppContext| {
        app.read_with(cx, |app, _| (app.active_panel, app.selection.notes.clone()))
    };
    for clips in [vec![a], vec![a, next, b]] {
        for way in [zoom(lane, cx), press(MouseButton::Right, lane)] {
            let selected: BTreeSet<_> = [key(a, 0)].into();
            app.update(cx, |app, cx| {
                app.project.selected_clip = Some(a);
                app.project.selected_clips = clips.iter().copied().collect();
                app.activate_panel(ActivePanel::ClipDetail, cx);
                app.selection.notes = selected.clone();
                app.nudge_selected_midi_notes(1, 0, cx);
                app.selection.warp_marker = Some((a.0, a.1, 0));
            });
            assert_eq!(state(cx), (ActivePanel::ClipDetail, selected.clone()));
            redrawn.set(false);
            send(&way, cx);
            assert_eq!(state(cx), (ActivePanel::Arrangement, [].into()));
            assert!(redrawn.replace(false));
            app.read_with(cx, |app, _| assert_eq!(app.selection.warp_marker, None));
            in_window(handle, cx, |window, cx| window.press("escape", cx));
            // There is nothing left to deselect.
            redrawn.set(false);
            send(&zoom(lane, cx), cx);
            assert!(!redrawn.get());

            app.update(cx, |app, cx| app.undo(cx));
            assert_eq!(state(cx), (ActivePanel::ClipDetail, selected.clone()));
            send(&zoom(lane, cx), cx);
            app.update(cx, |app, cx| app.redo(cx));
            assert_eq!(state(cx), (ActivePanel::ClipDetail, selected));
            app.update(cx, |app, cx| app.undo(cx));
        }
    }
}

#[gpui_kit::test]
fn commands_are_about_notes_pasted_from_the_arrangement(cx: &mut TestAppContext) {
    let (_, app, [a, ..]) = open_clips(cx);
    app.update(cx, |app, cx| {
        let count = |app: &App| app.project.midi_clip(a.0, a.1).unwrap().notes.len();
        app.selection.notes = [key(a, 0)].into();
        app.copy_selection(cx);
        app.activate_panel(ActivePanel::Arrangement, cx);
        app.paste_selection(cx);
        assert_eq!((count(app), app.selection.notes.len()), (3, 1));
        app.delete_selection(cx);
        assert_eq!(count(app), 2);
    });
}

#[gpui_kit::test]
fn dragged_notes_stay_selected_over_the_arrangement(cx: &mut TestAppContext) {
    let (handle, app, [a, ..]) = open_clips(cx);
    let lane = arrangement_lane(&app, cx);
    let from = app.read_with(cx, |app, _| in_grid(app, at(2.25, 62)));
    let to = from + point(px(PX_PER_BEAT), px(0.0));
    in_window(handle, cx, |window, cx| {
        window.dispatch_event(press(MouseButton::Left, from), cx);
        let pressed_button = Some(MouseButton::Left);
        let drag = MouseMoveEvent { position: to, pressed_button, ..Default::default() };
        window.dispatch_event(PlatformInput::MouseMove(drag), cx);
    });
    let zooming = zoom(lane, cx);
    in_window(handle, cx, |window, cx| {
        window.dispatch_event(zooming, cx);
        window.dispatch_event(press(MouseButton::Right, lane), cx);
    });
    app.update(cx, |app, cx| {
        assert!(app.drag.state.is_some());
        app.handle_mouse_up(cx);
        assert_eq!(app.active_panel, ActivePanel::ClipDetail);
        assert_eq!(app.selection.notes, [key(a, 1)].into());
        assert_eq!(app.project.midi_note(key(a, 1)).unwrap().start_beat, 3.0);
    });
}

#[gpui_kit::test]
fn bars_are_deselected_once_the_arrangement_is_active(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    let (lane, redrawn) = (arrangement_lane(&app, cx), clip_detail_redraws(&app, cx));
    type Run<'a> = &'a dyn Fn(&mut App, &mut gpui_kit::Context<App>);
    let window_events =
        [zoom(lane, cx), press(MouseButton::Left, lane), press(MouseButton::Right, lane)];
    let calls: [Run; 5] = [
        &|app, cx| app.start_pan(ActivePanel::Arrangement, lane, true, cx),
        &|app, cx| app.start_scrub_area(lane.x, &NONE, cx),
        &|app, cx| app.start_drag_loop_region(RegionHandle::End, lane.x, cx),
        &|app, cx| app.select_track(a.0, cx),
        &|app, cx| app.prepare_automation_menu(a.0, AutomationMenuKind::Parameter, cx),
    ];
    for way in 0..window_events.len() + calls.len() {
        app.update(cx, |app, cx| {
            app.handle_mouse_up(cx);
            app.project.selected_clip = Some(a);
            app.project.selected_clips = [a, next, b].into();
            app.notify_all(cx);
        });
        click_bar(handle, &app, a, NONE, cx);
        app.read_with(cx, |app, _| assert_eq!(app.clips_to_edit(), [a], "{way}"));
        redrawn.set(false);
        match window_events.get(way) {
            Some(event) => in_window(handle, cx, |window, cx| {
                window.dispatch_event(event.clone(), cx);
            }),
            None => app.update(cx, |app, cx| calls[way - window_events.len()](app, cx)),
        }
        app.read_with(cx, |app, _| {
            assert_eq!(app.active_panel, ActivePanel::Arrangement, "{way}");
            assert!(app.selected_clip_bars().is_empty() && redrawn.get(), "{way}");
        });
        in_window(handle, cx, |window, cx| window.press("escape", cx));
        // They stay so when it is active again.
        app.update(cx, |app, cx| {
            app.activate_panel(ActivePanel::ClipDetail, cx);
            assert!(app.selected_clip_bars().is_empty(), "{way}");
        });
    }
}

#[gpui_kit::test]
fn only_a_warp_marker_that_is_shown_is_deleted(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    let audio = app.update(cx, |app, cx| {
        let track = app.project.add_track(TrackKind::Audio, None);
        let samples = vec![0.5; 48_000];
        let source = Arc::new(AudioBuffer::from_stereo(48_000, samples.clone(), samples));
        let mut audio = AudioClip::new(source, "loop.wav".into(), None);
        audio.warp.markers =
            [0.0, 1.0, 2.0].map(|beat| WarpMarker { source_sec: beat / 2.0, beat }).into();
        let clip = app.project.add_clip(track, "Loop", 0.0, 2.0, ClipKind::Audio(audio)).unwrap();
        app.select_clip(track, clip, cx);
        app.selection.warp_marker = Some((track, clip, 1));
        (track, clip)
    });
    draw(handle, cx);
    app.update(cx, |app, cx| {
        assert_eq!(app.selection.warp_marker, Some((audio.0, audio.1, 1)));
        app.project.selected_clips = [a, next, b].into();
        app.project.selected_clip = Some(a);
        app.notify_all(cx);
    });
    click_bar(handle, &app, b, NONE, cx);
    in_window(handle, cx, |window, cx| window.press("backspace", cx));
    app.read_with(cx, |app, _| {
        assert!(app.project.clip(b.0, b.1).is_none());
        let ClipKind::Audio(audio) = &app.project.clip(audio.0, audio.1).unwrap().kind else {
            panic!("an audio clip");
        };
        assert_eq!(audio.warp.markers.len(), 3);
        assert_eq!(app.selection.warp_marker, None);
    });
}

#[gpui_kit::test]
fn clips_are_joined_and_looped_by_their_bars(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    let cmd = cx.read(Modifiers::secondary_key);
    let last = app.update(cx, |app, cx| {
        let midi = ClipKind::Midi(MidiClip::new(vec![]));
        let last = (b.0, app.project.add_clip(b.0, "Last", 12.0, 4.0, midi).unwrap());
        app.project.selected_clip = Some(a);
        app.project.selected_clips = [a, next, b, last].into();
        app.notify_all(cx);
        last
    });
    draw(handle, cx);
    let count = |cx: &TestAppContext| {
        app.read_with(cx, |app, _| {
            [a.0, b.0].map(|track| app.project.track(track).unwrap().clips.len())
        })
    };
    let commands = |cx: &TestAppContext| {
        app.read_with(cx, |app, _| {
            build_palette_model(app).commands.iter().map(Vec::len).sum::<usize>()
        })
    };
    // Not even with a range of time, which is about notes here.
    let range = TimeSelection::range(a.0, a.0, 4.0, 12.0);
    for time in [None, Some(range)] {
        app.update(cx, |app, _| app.selection.time = time);
        in_window(handle, cx, |window, cx| window.press("secondary-j", cx));
        assert_eq!(count(cx), [2, 2]);
    }
    app.update(cx, |app, _| app.selection.time = None);

    click_bar(handle, &app, next, NONE, cx);
    in_window(handle, cx, |window, cx| window.press("secondary-l", cx));
    app.update(cx, |app, cx| {
        assert_eq!((app.project.loop_start_beat, app.project.loop_end_beat()), (8.0, 12.0));
        app.undo(cx);
        app.project.loop_enabled = false;
        app.project.selected_clips = [a, next, b, last].into();
        app.notify_all(cx);
        app.deselect_clip_bars(cx);
    });
    let without = commands(cx);
    click_bar(handle, &app, next, NONE, cx);
    let with_one = commands(cx);
    click_bar(handle, &app, a, cmd, cx);
    // Duplicate, Copy and Delete, and then Join.
    assert_eq!((with_one, commands(cx)), (without + 3, without + 4));
    in_window(handle, cx, |window, cx| window.press("secondary-j", cx));
    assert_eq!(count(cx), [1, 2]);

    app.update(cx, |app, cx| {
        app.undo(cx);
        app.project.selected_clips = [a, next, b, last].into();
        app.activate_panel(ActivePanel::Arrangement, cx);
        app.join_selection(cx);
    });
    assert_eq!(count(cx), [1, 1]);
}

#[gpui_kit::test]
fn commands_do_nothing_without_a_selected_bar(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    app.update(cx, |app, cx| app.select_track(a.0, cx));
    app.update(cx, |app, cx| {
        app.project.selected_clips = [a, next, b].into();
        app.active_panel = ActivePanel::ClipDetail;
        app.notify_all(cx);
    });
    let keys = ["backspace", "delete", "secondary-x", "secondary-c", "secondary-d"];
    let press_all = |cx: &mut TestAppContext| {
        for key in keys {
            in_window(handle, cx, |window, cx| window.press(key, cx));
            app.read_with(cx, |app, _| {
                assert!(!app.history.can_undo() && app.clipboard.is_none(), "{key}");
                assert_eq!(app.project.selected_clips, [a, next, b].into());
            });
        }
    };
    press_all(cx);
    let cmd = cx.read(Modifiers::secondary_key);
    click_bar(handle, &app, a, NONE, cx);
    click_bar(handle, &app, a, cmd, cx);
    press_all(cx);
    click_bar(handle, &app, a, NONE, cx);
    click_grid(handle, &app, at(0.2, 63), cx);
    press_all(cx);

    // They are still about the selected clips of the arrangement, and about a clip on its own.
    app.update(cx, |app, cx| {
        app.active_panel = ActivePanel::Arrangement;
        assert_eq!(app.clips_to_edit(), [a, next, b]);
        app.active_panel = ActivePanel::ClipDetail;
        app.project.selected_clips = [a].into();
        app.delete_selection(cx);
        assert!(app.project.clip(a.0, a.1).is_none());
    });
}

#[gpui_kit::test]
fn the_context_menu_of_a_bar_selects_it(cx: &mut TestAppContext) {
    let (handle, app, [a, _, b]) = open_clips(cx);
    // Its commands are about the clip, even if the bar was selected before.
    for was_selected in [false, true] {
        app.update(cx, |app, cx| {
            app.project.selected_clips = [a, b].into();
            app.activate_clip(b.0, b.1, cx);
            app.selection.clip_bars = if was_selected { [b].into() } else { [].into() };
            app.active_panel = ActivePanel::Arrangement;
            app.selection.track_active = true;
        });
        draw(handle, cx);
        let (button, position) = (MouseButton::Right, center(&app, b, cx));
        in_window(handle, cx, |window, cx| {
            let press = MouseDownEvent { button, position, click_count: 1, ..Default::default() };
            window.dispatch_event(PlatformInput::MouseDown(press), cx);
        });
        app.read_with(cx, |app, _| {
            assert_eq!(app.project.selected_clip, Some(b));
            assert_eq!(app.selected_clip_bars(), [b].into());
            assert!(app.active_panel == ActivePanel::ClipDetail && !app.selection.track_active);
        });
        in_window(handle, cx, |window, cx| window.press("escape", cx));
    }
}

#[gpui_kit::test]
fn a_press_on_a_bar_is_not_about_its_track_any_more(cx: &mut TestAppContext) {
    let (handle, app, [a, next, _]) = open_clips(cx);
    let cmd = cx.read(Modifiers::secondary_key);
    let beat = point(px(PX_PER_BEAT), px(0.0));
    // From the left of the bar: its body, and its start marker, which is clicked or dragged.
    for (x, moved, modifiers) in [
        (80.0, 0.0, NONE),
        (2.0, 0.0, NONE),
        (2.0, 1.0, NONE),
        (2.0, 0.0, cmd),
        (2.0, 1.0, cmd),
        (80.0, 0.0, Modifiers::shift()),
    ] {
        app.update(cx, |app, cx| {
            app.project.selected_clips = [a, next].into();
            app.activate_clip(a.0, a.1, cx);
            app.select_track(a.0, cx);
            app.detail.view.scroll_x = 0.0;
        });
        draw(handle, cx);
        app.read_with(cx, |app, _| assert!(app.selection.track_active));
        let left = app.read_with(cx, |app, _| bar(app, a));
        let from = point(left.left() + px(x), left.center().y);
        drag(handle, from, from + beat * moved, modifiers, cx);
        app.read_with(cx, |app, _| {
            assert!(!app.selection.track_active, "{x} {moved} {modifiers:?}");
            assert_eq!(app.active_panel, ActivePanel::ClipDetail);
        });
        in_window(handle, cx, |window, cx| window.press("backspace", cx));
        app.update(cx, |app, cx| {
            let clips = app.project.track(a.0).map(|track| track.clips.len());
            assert!(clips.is_some_and(|clips| clips > 0), "{x} {moved} {modifiers:?}");
            while app.history.can_undo() {
                app.undo(cx);
            }
        });
    }
}

#[gpui_kit::test]
fn a_click_on_a_marker_is_one_on_its_bar(cx: &mut TestAppContext) {
    let (handle, app, [a, next, b]) = open_clips(cx);
    // The markers cover all of these bars.
    app.update(cx, |app, cx| {
        app.detail.view.px_per_beat = 5.0;
        app.notify_all(cx);
    });
    let state = |cx: &TestAppContext| {
        app.read_with(cx, |app, _| {
            assert!(!app.history.can_undo());
            (app.project.selected_clip.unwrap(), app.selected_clip_bars())
        })
    };
    let cmd = cx.read(Modifiers::secondary_key);
    for x in [2.0, 7.0, 13.0, 18.0] {
        let click = |clip: Key, modifiers, cx: &mut TestAppContext| {
            draw(handle, cx);
            let bar = app.read_with(cx, |app, _| bar(app, clip));
            let position = point(bar.left() + px(x), bar.center().y);
            move_to(handle, position, cx);
            // A hand is never quite still.
            drag(handle, position, position + point(px(1.0), px(1.0)), modifiers, cx);
        };
        click(b, NONE, cx);
        assert_eq!(state(cx), (b, [b].into()), "{x}");
        click(a, NONE, cx);
        assert_eq!(state(cx), (a, [a].into()), "{x}");
        click(b, cmd, cx);
        assert_eq!(state(cx), (a, [a, b].into()), "{x}");
        click(b, cmd, cx);
        assert_eq!(state(cx), (a, [a].into()), "{x}");
        click(b, Modifiers::shift(), cx);
        assert_eq!(state(cx), (a, [a, next, b].into()), "{x}");
        click(a, NONE, cx);
        assert_eq!(state(cx), (a, [a].into()), "{x}");
    }
}

#[gpui_kit::test]
fn the_bars_are_resized_within_limits(cx: &mut TestAppContext) {
    let (handle, app, _) = open_clips(cx);
    let sizes = &theme().clip_detail;
    let height = |cx: &TestAppContext| app.read_with(cx, |app, _| app.clip_bar_h());
    let drag_edge = |by: f32, cx: &mut TestAppContext| {
        let grid = app.read_with(cx, |app, _| app.detail.bounds.get().origin);
        let edge = grid + point(px(300.0), px(2.0 - theme().timeline.lane_h));
        drag(handle, edge, edge + point(px(0.0), px(by)), NONE, cx);
    };
    assert_eq!(height(cx), sizes.bar_h);
    // Two rows share it.
    drag_edge(8.0, cx);
    assert_eq!(height(cx), sizes.bar_h + 4.0);
    drag_edge(-300.0, cx);
    assert_eq!(height(cx), sizes.bar_min_h);
    drag_edge(300.0, cx);
    assert!(height(cx) > sizes.bar_h && height(cx) <= sizes.bar_max_h);
    app.read_with(cx, |app, _| assert!(!app.history.can_undo()));
}

#[gpui_kit::test]
fn the_bars_leave_room_for_the_notes(cx: &mut TestAppContext) {
    let (handle, app, _) = open_clips(cx);
    let resize_window = |height: f32, cx: &mut TestAppContext| {
        let window = VisualTestContext::from_window(handle, cx);
        window.simulate_resize(size(px(1360.0), px(height)));
        // Without another reason to draw.
        cx.run_until_parked();
    };
    for tracks in [2, 6, 12, 20] {
        app.update(cx, |app, cx| {
            while app.clip_bar_rows().len() < tracks {
                let track = app.project.add_track(TrackKind::Midi, None);
                let midi = ClipKind::Midi(MidiClip::new(vec![]));
                let edited = app.project.selected_clips.clone();
                let clip = app.project.add_clip(track, "More", 0.0, 4.0, midi).unwrap();
                app.project.selected_clips = edited;
                app.project.selected_clips.insert((track, clip));
            }
            app.notify_all(cx);
        });
        for (chosen, window_h) in
            [(None, 840.0), (Some(theme().clip_detail.bar_max_h), 840.0), (None, 500.0)]
        {
            app.update(cx, |app, _| app.clip_bar_h = chosen);
            draw(handle, cx);
            resize_window(window_h, cx);
            app.read_with(cx, |app, _| {
                let view = app.overlay_layout.borrow().detail_clip;
                let notes = f32::from(app.detail.bounds.get().top());
                let left = view.y + view.h - notes;
                let bars_h = app.clip_bar_h() * tracks as f32;
                let what = format!("{tracks} {chosen:?} {window_h}: {left} of {}", view.h);
                assert!(left >= theme().piano_roll.grid_min_h / 2.0 && left > bars_h, "{what}");
                // The bars are drawn as high as is said, so that their edge is in view too.
                let above = theme().timeline.ruler_h + theme().timeline.lane_h;
                assert!((notes - view.y - above - bars_h).abs() < 1.0, "{what}");
            });
        }
        resize_window(840.0, cx);
    }
}

#[gpui_kit::test]
fn the_bars_get_lower_while_the_panel_does(cx: &mut TestAppContext) {
    let (handle, app, _) = open_clips(cx);
    let view = app.read_with(cx, |app, _| app.overlay_layout.borrow().detail_clip);
    let edge = view.y + view.h - theme().panels.clip_detail.initial;
    let mut send = |event: PlatformInput| {
        in_window(handle, cx, |window, cx| window.dispatch_event(event, cx));
        // Without another reason to draw.
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            let grid = app.detail.bounds.get().top();
            let above = theme().timeline.ruler_h + theme().timeline.lane_h;
            let drawn = f32::from(grid) - app.overlay_layout.borrow().detail_clip.y - above;
            assert!((drawn - 2.0 * app.clip_bar_h()).abs() < 1.0, "{drawn}");
            app.clip_bar_h()
        })
    };
    let at = |y: f32| point(px(600.0), px(edge + y));
    let (button, pressed_button) = (MouseButton::Left, Some(MouseButton::Left));
    let press = MouseDownEvent { button, position: at(0.0), click_count: 1, ..Default::default() };
    let before = send(PlatformInput::MouseDown(press));
    let mut height = before;
    for y in [5.0, 40.0, 80.0] {
        let drag = MouseMoveEvent { position: at(y), pressed_button, ..Default::default() };
        height = send(PlatformInput::MouseMove(drag));
    }
    assert!(height < before);
}

#[gpui_kit::test]
fn the_region_of_a_pointed_bar_only_shows_in_the_notes(cx: &mut TestAppContext) {
    let (handle, app, [a, _, b]) = open_clips(cx);
    app.update(cx, |app, cx| {
        app.midi_lanes.velocity.shown = true;
        app.notify_all(cx);
    });
    draw(handle, cx);
    let lines = |cx: &mut TestAppContext| {
        VisualTestContext::from_window(handle, cx).debug_bounds("pointed-region-lines")
    };
    assert_eq!(lines(cx), None);
    let on_bar = center(&app, b, cx);
    move_to(handle, on_bar, cx);
    let notes = app.read_with(cx, |app, _| app.detail.bounds.get());
    assert_eq!(lines(cx), Some(notes));
    app.update(cx, |app, cx| {
        app.project.selected_clips = [a].into();
        app.start_drag_clip_region(a.0, a.1, RegionHandle::End, px(400.0), cx);
    });
    draw(handle, cx);
    assert_eq!(lines(cx), None);
}

#[gpui_kit::test]
fn a_hovered_bar_is_pointed_at_until_the_pointer_leaves(cx: &mut TestAppContext) {
    let (handle, app, [_, _, b]) = open_clips(cx);
    let pointed = |cx: &TestAppContext| app.read_with(cx, |app, _| app.pointed_clip_bar());
    let on_bar = center(&app, b, cx);
    move_to(handle, on_bar, cx);
    assert_eq!(pointed(cx), Some(b));
    move_to(handle, on_bar + point(px(0.0), px(60.0)), cx);
    assert_eq!(pointed(cx), None);

    // A clip that is no longer edited takes its bar with it.
    move_to(handle, on_bar, cx);
    app.update(cx, |app, cx| {
        app.project.remove_clip(b.0, b.1);
        app.notify_all(cx);
    });
    draw(handle, cx);
    assert_eq!(pointed(cx), None);
}

#[gpui_kit::test]
fn a_clip_without_a_name_of_its_own_is_called_like_its_track(cx: &mut TestAppContext) {
    let (_, app, [a, ..]) = open_clips(cx);
    app.update(cx, |app, _| {
        app.project.track_mut(a.0).unwrap().name = "Bass".into();
        for (name, title) in [("MIDI Clip", "Bass"), (" ", "Bass"), ("Riff", "Riff")] {
            app.project.clip_mut(a.0, a.1).unwrap().name = name.into();
            assert_eq!(app.edited_clips()[0].title(), title);
        }
    });
}

#[gpui_kit::test]
fn a_clip_that_is_pointed_at_has_its_color_for_itself(cx: &mut TestAppContext) {
    let (_, app, [a, next, b]) = open_clips(cx);
    app.update(cx, |app, cx| {
        let color = |clip: Key| Some(app.project.track(clip.0).unwrap().color);
        let (of_a, of_b) = (color(a), color(b));
        assert!(of_a != of_b && of_a == color(next));
        // Of the bars and of the notes.
        let colors = |app: &App| {
            let clips = app.edited_clips();
            let of = |id: Key| clips.iter().find(|clip| clip.id() == id).unwrap();
            let clips = [a, next, b].map(of);
            (clips.map(|clip| app.bar_color(clip)), clips.map(|clip| app.note_color(clip)))
        };
        let all = [of_a, of_a, of_b];
        assert_eq!(colors(app), (all, all));
        app.hover_clip_bar(next, true, cx);
        assert_eq!(colors(app), (all, [None, of_a, of_b]));
        app.hover_clip_bar(b, true, cx);
        assert_eq!(colors(app), (all, all));

        app.toggle_focus_mode(cx);
        assert_eq!(colors(app), ([of_a, None, of_b], [of_a, None, of_b]));
        app.hover_clip_bar(b, false, cx);
        assert_eq!(colors(app), ([of_a, None, None], [of_a, None, None]));
    });
}

fn key_down(is_held: bool) -> PlatformInput {
    key_down_with(NONE, is_held)
}

fn key_down_with(modifiers: Modifiers, is_held: bool) -> PlatformInput {
    let keystroke = Keystroke { modifiers, ..Keystroke::parse("n").unwrap() };
    PlatformInput::KeyDown(KeyDownEvent { keystroke, is_held, prefer_character_input: false })
}

fn key_up() -> PlatformInput {
    PlatformInput::KeyUp(KeyUpEvent { keystroke: Keystroke::parse("n").unwrap() })
}

#[gpui_kit::test]
fn focus_mode_lasts_as_long_as_its_key_is_held_while_the_mouse_is_used(cx: &mut TestAppContext) {
    let (handle, app, [a, _, b]) = open_clips(cx);
    in_window(handle, cx, |window, cx| {
        window.activate_window();
        window.focus(&app.read(cx).focus_handle.clone(), cx);
        window.render_frame(cx);
    });
    let send = |inputs: &[PlatformInput], cx: &mut TestAppContext| {
        in_window(handle, cx, |window, cx| {
            for input in inputs {
                window.dispatch_event(input.clone(), cx);
            }
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| app.focus_mode)
    };
    // A short press toggles, and so does a long one without the mouse.
    assert!(send(&[key_down(false), key_up()], cx));
    assert!(!send(&[key_down(false), key_down(true), key_down(true), key_up()], cx));

    assert!(send(&[key_down(false), key_down(true)], cx));
    click_bar(handle, &app, b, NONE, cx);
    assert!(send(&[key_down(true)], cx));
    assert!(!send(&[key_up()], cx));
    app.read_with(cx, |app, _| assert_eq!(app.project.selected_clip, Some(b)));

    // The key is not heard of once another window has the keyboard.
    assert!(send(&[key_down(false)], cx));
    click_bar(handle, &app, a, NONE, cx);
    VisualTestContext::from_window(handle, cx).deactivate_window();
    cx.run_until_parked();
    app.read_with(cx, |app, _| assert!(!app.focus_mode));
    assert!(send(&[key_down(false), key_up()], cx));
}

#[gpui_kit::test]
fn repeats_of_the_focus_key_do_nothing_with_other_keys(cx: &mut TestAppContext) {
    let (handle, app, [a, _, b]) = open_clips(cx);
    in_window(handle, cx, |window, cx| {
        window.activate_window();
        window.focus(&app.read(cx).focus_handle.clone(), cx);
        window.render_frame(cx);
    });
    let cmd = cx.read(Modifiers::secondary_key);
    let hold = |modifiers| {
        PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, ..Default::default() })
    };
    let send = |inputs: &[PlatformInput], cx: &mut TestAppContext| {
        in_window(handle, cx, |window, cx| {
            for input in inputs {
                window.dispatch_event(input.clone(), cx);
            }
        });
        cx.run_until_parked();
        // No New Project.
        app.read_with(cx, |app, _| {
            assert!(app.pending_unsaved_action.is_none() && app.project.clip(a.0, a.1).is_some());
            app.focus_mode
        })
    };
    assert!(send(&[key_down(false)], cx));
    assert!(send(&[hold(cmd), key_down_with(cmd, true), key_down_with(cmd, true)], cx));
    // Releases Cmd, after which N may be up or not.
    click_bar(handle, &app, b, cmd, cx);
    let after_cmd = app.read_with(cx, |app, _| app.focus_mode);
    for _ in 0..5 {
        cx.executor().advance_clock(KEY_REPEAT / 2);
        assert_eq!(send(&[key_down(true)], cx), after_cmd);
        assert_eq!(send(&[hold(cmd), key_down_with(cmd, true), hold(NONE)], cx), after_cmd);
    }
    assert!(!send(&[key_up()], cx));
    // Both a press after a release and one after a release that was not heard of count.
    assert!(send(&[key_down(false)], cx));
    assert!(send(&[hold(cmd), hold(NONE)], cx));
    cx.executor().advance_clock(KEY_REPEAT);
    assert!(!send(&[key_down(false), key_up()], cx));
}

#[gpui_kit::test]
fn the_focus_key_can_be_typed_after_cmd_was_held_with_it(cx: &mut TestAppContext) {
    let (handle, app, _) = open_clips(cx);
    in_window(handle, cx, |window, cx| {
        window.focus(&app.read(cx).focus_handle.clone(), cx);
        window.render_frame(cx);
        window.dispatch_event(key_down(false), cx);
    });
    app.update(cx, |app, cx| {
        app.end_focus_hold(cx);
        app.search_browser(cx);
    });
    draw(handle, cx);
    draw(handle, cx);
    in_window(handle, cx, |window, cx| {
        assert!(app.read(cx).focus_key.is_some());
        assert!(!app.read(cx).focus_handle.is_focused(window));
        let keystroke = Keystroke { key_char: Some("n".into()), ..Keystroke::parse("n").unwrap() };
        let typed = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
        assert!(window.dispatch_event(PlatformInput::KeyDown(typed), cx).propagate);
    });
}

#[gpui_kit::test]
fn a_note_is_drawn_on_into_the_next_clips(cx: &mut TestAppContext) {
    let (_, app, [a, next, b]) = open_clips(cx);
    app.update(cx, |app, cx| {
        let notes = |app: &App, clip: Key| -> Vec<(f64, f64)> {
            let midi = app.project.midi_clip(clip.0, clip.1).unwrap();
            let drawn = midi.notes.iter().filter(|note| note.pitch == 65);
            drawn.map(|note| (note.start_beat, note.duration_beats)).collect()
        };
        app.start_draw_midi_note(65, 3.0, px(400.0), cx);
        app.handle_mouse_move(&drag_from_400(3.0), cx);
        // `next` and `b` both start where `a` ends, but only one is on its track.
        assert_eq!(notes(app, a), [(3.0, 1.0)]);
        assert_eq!((notes(app, next), notes(app, b)), (vec![(0.0, 2.0)], vec![]));
        // The mouse goes back, and on again.
        app.handle_mouse_move(&drag_from_400(0.5), cx);
        assert_eq!((notes(app, a), notes(app, next)), (vec![(3.0, 1.0)], vec![]));
        app.handle_mouse_move(&drag_from_400(2.0), cx);
        app.handle_mouse_up(cx);
        assert_eq!(notes(app, next), [(0.0, 1.0)]);
        assert_eq!(app.selection.notes, [key(a, 2), key(next, 0)].into());
        app.undo(cx);
        assert_eq!((notes(app, a), notes(app, next)), (vec![], vec![]));
        app.redo(cx);
        assert_eq!(app.selection.notes, [key(a, 2), key(next, 0)].into());
        app.undo(cx);

        app.project.selected_clips = [a, next, b].into();
        app.activate_clip(a.0, a.1, cx);
        app.toggle_focus_mode(cx);
        app.start_draw_midi_note(65, 3.0, px(400.0), cx);
        app.handle_mouse_move(&drag_from_400(3.0), cx);
        app.handle_mouse_up(cx);
        assert_eq!((notes(app, a), notes(app, next)), (vec![(3.0, 3.0)], vec![]));
    });
}

#[gpui_kit::test]
fn copied_notes_go_to_the_clip_that_was_activated_since(cx: &mut TestAppContext) {
    let (_, app, [a, _, b]) = open_clips(cx);
    app.update(cx, |app, cx| {
        let count =
            |app: &App, clip: Key| app.project.midi_clip(clip.0, clip.1).unwrap().notes.len();
        app.selection.notes = [key(a, 0), key(b, 1)].into();
        app.copy_selection(cx);
        app.paste_selection(cx);
        assert_eq!((count(app, a), count(app, b)), (3, 4));
        app.activate_clip(b.0, b.1, cx);
        app.paste_selection(cx);
        assert_eq!((count(app, a), count(app, b)), (3, 6));
    });
}
