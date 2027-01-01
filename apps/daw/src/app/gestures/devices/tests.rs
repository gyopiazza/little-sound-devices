use std::time::Duration;

use daw_core::{DeviceId, DeviceStates, Project, TrackId, TrackKind};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, PlatformInput, Point,
    TestAppContext, point, px, size, test::TestWindowExt as _,
};

use super::super::super::{DawApp, test_support};
use super::super::super::test_support::{TestPluginHost, finish_device_loads, synth_descriptor};
use super::super::super::tests::{cursor_after, drag_to, open_test_daw, open_test_daw_sized, press_at, release_at, secondary};
use super::DeviceDrop;

type TestApp = Entity<DawApp<TestPluginHost>>;

/// A parameter that tells the devices apart.
const MARK: usize = 3;
/// The one that sets how loud the synth is.
const LEVEL: usize = test_support::LEVEL as usize;

/// The first track with that many synths, which are told apart by a setting.
fn add_synths(app: &TestApp, count: usize, cx: &mut TestAppContext) -> (TrackId, Vec<DeviceId>) {
    let track = app.update(cx, |a, cx| {
        let track = a.project.tracks[0].id;
        a.select_track(track, cx);
        for _ in 0..count {
            a.insert_plugin(track, synth_descriptor(), cx);
        }
        track
    });
    finish_device_loads(cx);
    let ids = chain(app, track, cx);
    app.update(cx, |a, _| {
        for (i, id) in ids.iter().enumerate() {
            a.plugin_instances[id].patch.lock().params[MARK] = mark(i);
        }
    });
    (track, ids)
}

fn mark(place: usize) -> f64 {
    place as f64 / 8.0
}

fn chain(app: &TestApp, track: TrackId, cx: &mut TestAppContext) -> Vec<DeviceId> {
    app.read_with(cx, |a, _| a.project.track(track).unwrap().devices.iter().map(|d| d.id).collect())
}

/// Which of the synths of [`add_synths`] the devices of a track are, or are copies of.
fn marks(app: &TestApp, track: TrackId, cx: &mut TestAppContext) -> Vec<usize> {
    finish_device_loads(cx);
    let ids = chain(app, track, cx);
    let place = |mark: f64| (mark * 8.0) as usize;
    app.read_with(cx, |a, _| {
        ids.iter().map(|id| place(a.plugin_instances[id].patch.lock().params[MARK])).collect()
    })
}

fn draw(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(window, |_, w, cx| w.render_frame(cx)).unwrap();
}

/// A point in the title bar of a card, `part` of its width from the left.
fn on_card(app: &TestApp, place: usize, part: f32, cx: &mut TestAppContext) -> Point<Pixels> {
    app.read_with(cx, |a, _| {
        let card = a.devices_scroll.bounds_for_item(place).unwrap();
        card.origin + a.devices_scroll.offset() + point(card.size.width * part, px(12.0))
    })
}

fn click(app: &TestApp, window: AnyWindowHandle, place: usize, modifiers: Modifiers, cx: &mut TestAppContext) {
    draw(cx, window);
    let at = on_card(app, place, 0.4, cx);
    let press = PlatformInput::MouseDown(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 1,
        modifiers,
        ..Default::default()
    });
    cursor_after(cx, window, [press, release_at(at)]);
}

fn press_key(key: &str, window: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.update_window(window, |_, w, cx| w.press(key, cx)).unwrap();
    draw(cx, window);
}

fn selected(app: &TestApp, cx: &mut TestAppContext) -> Vec<DeviceId> {
    app.read_with(cx, |a, _| a.selected_devices())
}

fn shift() -> Modifiers {
    Modifiers { shift: true, ..Default::default() }
}

#[gpui_kit::test]
fn clicks_select_several_devices(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    let (_, ids) = add_synths(&app, 4, cx);
    let mut after = |place: usize, modifiers: Modifiers| -> Vec<usize> {
        click(&app, window, place, modifiers, cx);
        let selected = selected(&app, cx);
        (0..ids.len()).filter(|i| selected.contains(&ids[*i])).collect()
    };
    let (plain, cmd) = (Modifiers::default(), secondary());
    assert_eq!(after(1, plain), [1]);
    assert_eq!(after(3, shift()), [1, 2, 3]);
    assert_eq!(after(0, shift()), [0, 1], "from the same one again");
    assert_eq!(after(3, cmd), [0, 1, 3]);
    assert_eq!(after(1, cmd), [0, 3]);
    assert_eq!(after(3, plain), [3], "a click leaves one of several");
    assert_eq!(after(3, cmd), [0; 0]);
    assert_eq!(after(2, shift()), [2], "nothing to select from");
}

#[gpui_kit::test]
fn a_click_beside_the_cards_or_escape_deselects_all(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    add_synths(&app, 2, cx);
    for by_key in [false, true] {
        click(&app, window, 0, Modifiers::default(), cx);
        click(&app, window, 1, shift(), cx);
        assert_eq!(selected(&app, cx).len(), 2);
        if by_key {
            press_key("escape", window, cx);
        } else {
            let last = on_card(&app, 1, 1.0, cx);
            let beside = last + point(px(60.0), px(0.0));
            cursor_after(cx, window, [press_at(beside), release_at(beside)]);
        }
        assert!(selected(&app, cx).is_empty());
        // Nor is it about the track then.
        press_key("backspace", window, cx);
        app.read_with(cx, |a, _| assert_eq!(a.project.tracks[0].devices.len(), 2));
    }
}

#[gpui_kit::test]
fn cut_and_copied_devices_are_pasted_on_another_track(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    let (from, ids) = add_synths(&app, 3, cx);
    let to = app.update(cx, |a, cx| {
        a.project.device_mut(from, ids[2]).unwrap().bypassed = true;
        a.add_track(TrackKind::Midi, cx);
        let to = a.project.selected_track;
        a.select_track(from, cx);
        to
    });
    click(&app, window, 0, Modifiers::default(), cx);
    click(&app, window, 2, secondary(), cx);
    press_key("secondary-c", window, cx);
    assert_eq!(marks(&app, from, cx), [0, 1, 2]);

    app.update(cx, |a, cx| a.select_track(to, cx));
    press_key("secondary-v", window, cx);
    assert_eq!(marks(&app, to, cx), [0, 2]);
    app.read_with(cx, |a, _| {
        let devices = &a.project.track(to).unwrap().devices;
        assert_eq!([devices[0].bypassed, devices[1].bypassed], [false, true]);
        assert!(devices.iter().all(|d| !ids.contains(&d.id)));
        assert_eq!(a.selected_devices(), [devices[0].id, devices[1].id]);
    });

    app.update(cx, |a, cx| a.select_track(from, cx));
    click(&app, window, 1, Modifiers::default(), cx);
    press_key("secondary-x", window, cx);
    assert_eq!(marks(&app, from, cx), [0, 2]);
    // In front of the selected one.
    app.update(cx, |a, cx| a.select_track(to, cx));
    click(&app, window, 1, Modifiers::default(), cx);
    press_key("secondary-v", window, cx);
    assert_eq!(marks(&app, to, cx), [0, 1, 2]);

    for (step, on_from, on_to) in [
        ("secondary-z", vec![0, 2], vec![0, 2]),
        ("secondary-z", vec![0, 1, 2], vec![0, 2]),
        ("secondary-z", vec![0, 1, 2], vec![]),
        ("secondary-shift-z", vec![0, 1, 2], vec![0, 2]),
        ("secondary-shift-z", vec![0, 2], vec![0, 2]),
        ("secondary-shift-z", vec![0, 2], vec![0, 1, 2]),
    ] {
        press_key(step, window, cx);
        assert_eq!((marks(&app, from, cx), marks(&app, to, cx)), (on_from, on_to));
    }
}

#[gpui_kit::test]
fn an_instrument_is_not_pasted_where_there_are_no_notes(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    let (_, ids) = add_synths(&app, 1, cx);
    app.update(cx, |a, cx| {
        a.copy_devices(&ids, cx);
        let steps = a.history.undo_labels().count();
        let audio = a.project.tracks[1].id;
        assert_eq!(a.project.tracks[1].kind, TrackKind::Audio);
        assert_eq!(a.devices_to_paste(audio), 0);
        for track in [audio, Project::MASTER_ID] {
            a.select_track(track, cx);
            a.paste_selection(cx);
            assert!(a.project.track(track).unwrap().devices.is_empty());
        }
        assert_eq!(a.history.undo_labels().count(), steps);
        assert_eq!(
            a.status_message.as_deref(),
            Some("Test Synth needs notes: add it to a MIDI track instead")
        );
    });
}

#[gpui_kit::test]
fn several_devices_are_duplicated_and_removed_as_one_step(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    let (track, _) = add_synths(&app, 3, cx);
    click(&app, window, 0, Modifiers::default(), cx);
    click(&app, window, 1, shift(), cx);
    press_key("secondary-d", window, cx);
    assert_eq!(marks(&app, track, cx), [0, 1, 0, 1, 2]);
    press_key("backspace", window, cx);
    assert_eq!(marks(&app, track, cx), [0, 1, 2]);
    press_key("secondary-z", window, cx);
    assert_eq!(marks(&app, track, cx), [0, 1, 0, 1, 2]);
    press_key("secondary-z", window, cx);
    assert_eq!(marks(&app, track, cx), [0, 1, 2]);
}

#[gpui_kit::test]
fn dragged_devices_land_where_the_line_is(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    let (track, ids) = add_synths(&app, 4, cx);
    // Dragged, selected with it, where to, and what comes of it.
    let cases: [(usize, Option<usize>, usize, f32, Option<[usize; 4]>); 7] = [
        (0, None, 2, 0.6, Some([1, 2, 0, 3])),
        (3, None, 0, 0.3, Some([3, 0, 1, 2])),
        (1, None, 2, 0.3, None),
        (1, None, 0, 0.7, None),
        (0, Some(2), 3, 0.7, Some([1, 3, 0, 2])),
        (2, Some(0), 1, 0.6, Some([1, 0, 2, 3])),
        (1, Some(2), 2, 0.7, None),
    ];
    for (from, with, over, part, expected) in cases {
        click(&app, window, from, Modifiers::default(), cx);
        if let Some(with) = with {
            click(&app, window, with, secondary(), cx);
        }
        let before = selected(&app, cx);
        let (start, to) = (on_card(&app, from, 0.4, cx), on_card(&app, over, part, cx));
        cursor_after(cx, window, [press_at(start)]);
        assert_eq!(app.read_with(cx, |a, _| a.device_drop()), None);
        assert_eq!(cursor_after(cx, window, [drag_to(to, false)]), "ClosedHand");
        let drop = app.read_with(cx, |a, _| a.device_drop());
        assert_eq!(drop.is_some(), expected.is_some(), "{from} over {over}");
        cursor_after(cx, window, [release_at(to)]);
        let order = expected.unwrap_or([0, 1, 2, 3]);
        assert_eq!(chain(&app, track, cx), order.map(|i| ids[i]), "{from} over {over}");
        assert_eq!(selected(&app, cx).len(), before.len(), "still selected");
        if expected.is_some() {
            press_key("secondary-z", window, cx);
        }
        assert_eq!(chain(&app, track, cx), ids);
    }
}

#[gpui_kit::test]
fn escape_and_other_places_leave_devices_where_they_are(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    let (track, ids) = add_synths(&app, 2, cx);
    draw(cx, window);
    let (start, to) = (on_card(&app, 0, 0.4, cx), on_card(&app, 1, 0.8, cx));
    cursor_after(cx, window, [press_at(start), drag_to(to, false)]);
    let line = app.read_with(cx, |a, _| a.device_drop());
    assert!(matches!(line, Some(DeviceDrop { gap: 2, line }) if line > 0.0));
    press_key("escape", window, cx);
    cursor_after(cx, window, [release_at(to)]);
    assert_eq!(chain(&app, track, cx), ids);
    assert_eq!(selected(&app, cx), [ids[0]], "the drag ends before the selection");

    let above = to - point(px(0.0), px(300.0));
    cursor_after(cx, window, [press_at(start), drag_to(above, false), release_at(above)]);
    assert_eq!(chain(&app, track, cx), ids);
}

#[gpui_kit::test]
fn the_chain_scrolls_while_a_device_is_held_at_its_edge(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw_sized(size(px(1000.0), px(840.0)), cx);
    let (track, ids) = add_synths(&app, 8, cx);
    draw(cx, window);
    let start = on_card(&app, 0, 0.4, cx);
    let edge = app.read_with(cx, |a, _| point(a.devices_scroll.bounds().right() - px(2.0), start.y));
    cursor_after(cx, window, [press_at(start), drag_to(edge, false)]);
    for _ in 0..300 {
        cx.run_until_parked();
        // As if frames took this long, which tests do not.
        app.update(cx, |a, _| a.drag.last_scroll -= Duration::from_millis(50));
        cx.update_window(window, |_, w, cx| {
            w.simulate_next_frame(cx);
            w.render_frame(cx);
        })
        .unwrap();
    }
    app.read_with(cx, |a, _| {
        assert_eq!(a.devices_scroll.offset().x, -a.devices_scroll.max_offset().x);
    });
    cursor_after(cx, window, [release_at(edge)]);
    assert_eq!(chain(&app, track, cx).last(), Some(&ids[0]));
}

/// The synths replace what comes in, so the last one is heard.
#[gpui_kit::test]
fn the_engine_follows_moves_and_their_undo(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        a.engine = Some(daw_engine::AudioEngine::start_offline(48_000, 512));
        a.sync_engine(cx);
    });
    let (track, ids) = add_synths(&app, 3, cx);
    app.update(cx, |a, cx| {
        for (id, level) in ids.iter().zip([0.0, 0.25, 0.75]) {
            a.plugin_instances[id].patch.lock().params[LEVEL] = level;
        }
        a.play_from_insert_marker(cx);
        let heard = |a: &mut DawApp<TestPluginHost>| {
            let mut out = vec![0.0f32; 1024];
            // Past any fade.
            for _ in 0..40 {
                a.engine.as_mut().unwrap().process_offline(&mut out, 2);
            }
            out.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        };
        let last = heard(a);
        assert!(last > 0.1);
        a.move_devices(track, &ids[1..2], 3, cx);
        let ratio = heard(a) / last;
        assert!((ratio - 1.0 / 3.0).abs() < 0.02, "{ratio}");
        a.move_devices(track, &ids[..1], 3, cx);
        assert!(heard(a) < 1e-4);
        for expected in [1.0 / 3.0, 1.0] {
            a.undo(cx);
            let ratio = heard(a) / last;
            assert!((ratio - expected).abs() < 0.02, "{ratio} for {expected}");
        }
        a.redo(cx);
        let ratio = heard(a) / last;
        assert!((ratio - 1.0 / 3.0).abs() < 0.02, "{ratio}");
    });
}

#[gpui_kit::test]
fn a_command_on_another_card_leaves_the_selected_devices_alone(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    let (track, ids) = add_synths(&app, 3, cx);
    click(&app, window, 0, Modifiers::default(), cx);
    click(&app, window, 1, shift(), cx);
    app.update(cx, |a, cx| {
        let bypassed = |a: &DawApp<TestPluginHost>| -> Vec<bool> {
            a.project.track(track).unwrap().devices.iter().map(|d| d.bypassed).collect()
        };
        a.toggle_device_bypass(track, ids[1], cx);
        assert_eq!(bypassed(a), [true, true, false]);
        a.toggle_device_bypass(track, ids[2], cx);
        assert_eq!(bypassed(a), [true, true, true]);
        a.remove_device(track, ids[2], cx);
        assert_eq!(a.selected_devices(), ids[..2]);
        a.remove_device(track, ids[0], cx);
        assert!(a.project.track(track).unwrap().devices.is_empty());
        let states: DeviceStates = a.capture_all_device_states();
        assert!(states.is_empty());
    });
}

#[gpui_kit::test]
fn buttons_on_a_card_change_all_selected_devices(cx: &mut TestAppContext) {
    let (window, app) = open_test_daw(cx);
    let (track, ids) = add_synths(&app, 3, cx);
    click(&app, window, 0, Modifiers::default(), cx);
    click(&app, window, 2, secondary(), cx);
    cx.update_window(window, |_, w, cx| w.click(("dev-bypass", ids[2].0), cx)).unwrap();
    draw(cx, window);
    app.read_with(cx, |a, _| {
        let devices = &a.project.track(track).unwrap().devices;
        assert_eq!([0, 1, 2].map(|i| devices[i].bypassed), [true, false, true]);
        assert_eq!(a.selected_devices(), [ids[0], ids[2]]);
        assert!(a.drag.state.is_none());
    });
    cx.update_window(window, |_, w, cx| w.click(("dev-remove", ids[0].0), cx)).unwrap();
    assert_eq!(chain(&app, track, cx), [ids[1]]);
}
