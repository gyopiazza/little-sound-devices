use daw_core::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationValueKind, ControlKind, DeviceId,
    PluginDescriptor, PluginInstance as _, TrackId,
};
use daw_host::MeterSource;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, Pixels, Point, TestAppContext, Window, point, px, size,
    test::TestWindowExt as _,
};

use super::ControlState;
use crate::app::DawApp;
use crate::app::test_support::{
    DETUNE, LEVEL, MODE, POWER, SUGGESTED, TestPluginHost, finish_device_loads,
    small_synth_descriptor, suggesting_synth_descriptor, synth_descriptor,
};
use crate::app::tests::{cursor_after, drag_to, open_test_daw, open_test_daw_sized, press_at, release_at};
use crate::ui::command_palette::{PaletteCommand, build_palette_model, execute_palette_command};
use crate::ui::devices::devices_panel_h;

type TestApp = Entity<DawApp<TestPluginHost>>;

fn add(app: &TestApp, plugin: PluginDescriptor, cx: &mut TestAppContext) -> (TrackId, DeviceId) {
    let added = app.update(cx, |a, cx| {
        let track_id = a.project.tracks[0].id;
        a.insert_plugin(track_id, plugin, cx);
        (track_id, a.project.tracks[0].devices.last().unwrap().id)
    });
    finish_device_loads(cx);
    added
}

fn draw(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
}

fn step(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    run: impl FnOnce(&mut Window, &mut gpui_kit::App),
) {
    draw(cx, handle);
    cx.update_window(handle, |_, window, cx| run(window, cx)).unwrap();
    draw(cx, handle);
}

fn center(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &'static str, param: u32) -> Point<Pixels> {
    draw(cx, handle);
    let bounds = cx.update_window(handle, |_, w, _| w.find((id, u64::from(param))).bounds());
    bounds.unwrap().center()
}

/// Press at `from`, move by `up` and let go.
fn drag_up(cx: &mut TestAppContext, handle: AnyWindowHandle, from: Point<Pixels>, up: f32) {
    let to = from - point(px(0.0), px(up));
    cursor_after(cx, handle, [press_at(from), drag_to(to, false), release_at(to)]);
}

fn param(app: &TestApp, device: DeviceId, id: u32, cx: &mut TestAppContext) -> f64 {
    app.read_with(cx, |a, _| a.plugin_instances[&device].patch.lock().params[id as usize])
}

/// The parameters with a control, in order.
fn shown(app: &TestApp, device: DeviceId, cx: &mut TestAppContext) -> Vec<u32> {
    app.read_with(cx, |a, _| {
        a.controls_of(a.device_slot(device).unwrap()).iter().map(|c| c.param_id).collect()
    })
}

fn automate(app: &TestApp, (track, device): (TrackId, DeviceId), param_id: u32, cx: &mut TestAppContext) -> AutomationTarget {
    let target = AutomationTarget::Device { device_id: device, param_id };
    app.update(cx, |a, cx| {
        let mut lane = AutomationLane::new(target, "Param", AutomationValueKind::Continuous, 0.5);
        lane.points = vec![AutomationPoint { beat: 0.0, value: 0.9, curve: 0.0 }];
        a.project.track_mut(track).unwrap().automation.push(lane);
        a.sync_track_automation(track, cx);
    });
    target
}

#[gpui_kit::test]
fn a_small_plugin_shows_its_parameters_by_itself(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, small) = add(&app, small_synth_descriptor(), cx);
    let (_, large) = add(&app, synth_descriptor(), cx);
    draw(cx, handle);
    app.read_with(cx, |a, _| {
        let controls = a.shown_controls(a.device_slot(small).unwrap());
        let kinds: Vec<_> = controls.iter().map(|c| c.kind).collect();
        use ControlKind::{Knob, Menu, Toggle};
        assert_eq!(kinds, [Knob, Toggle, Menu, Knob]);
        assert!(controls.iter().all(|c| c.state == ControlState::Ready && c.text == "50 %"));
        assert!(controls[DETUNE as usize].bipolar);
        assert!(a.shown_controls(a.device_slot(large).unwrap()).is_empty());
    });
}

#[gpui_kit::test]
fn dragging_a_knob_is_one_undo_step(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (track, device) = add(&app, small_synth_descriptor(), cx);
    let knob = center(cx, handle, "control-knob", LEVEL);
    drag_up(cx, handle, knob, 40.0);
    assert_eq!(param(&app, device, LEVEL, cx), 0.75);
    app.read_with(cx, |a, _| {
        assert_eq!(a.selected_device(), Some((track, device)));
        assert_eq!(a.shown_controls(a.device_slot(device).unwrap())[0].text, "75 %");
    });

    app.update(cx, |a, cx| a.undo(cx));
    assert_eq!(param(&app, device, LEVEL, cx), 0.5);
    draw(cx, handle);
    app.read_with(cx, |a, _| {
        assert_eq!(a.shown_controls(a.device_slot(device).unwrap())[0].text, "50 %");
    });
    app.update(cx, |a, cx| a.redo(cx));
    assert_eq!(param(&app, device, LEVEL, cx), 0.75);

    // A click changes nothing, so there is nothing to undo but the drag.
    drag_up(cx, handle, knob, 0.0);
    app.update(cx, |a, cx| a.undo(cx));
    assert_eq!(param(&app, device, LEVEL, cx), 0.5);
}

#[gpui_kit::test]
fn an_open_plugin_window_follows_a_drag(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (track, device) = add(&app, small_synth_descriptor(), cx);
    let knob = center(cx, handle, "control-knob", LEVEL);
    let to = knob - point(px(0.0), px(40.0));
    for (is_open, shown) in [(false, None), (true, Some((LEVEL, 0.75)))] {
        app.update(cx, |a, cx| {
            if is_open {
                a.open_device_editor(track, device, cx);
            } else {
                a.plugin_instances.get_mut(&device).unwrap().close_editor();
            }
        });
        // Still held down.
        cursor_after(cx, handle, [press_at(knob), drag_to(to, false)]);
        app.read_with(cx, |a, _| assert_eq!(a.plugin_instances[&device].shown, shown));
        cursor_after(cx, handle, [release_at(to)]);
        app.update(cx, |a, cx| a.undo(cx));
    }
}

#[gpui_kit::test]
fn toggles_and_menus_set_their_values(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, device) = add(&app, small_synth_descriptor(), cx);
    app.update(cx, |a, cx| {
        a.plugin_instances[&device].patch.lock().params[POWER as usize] = 0.0;
        a.forget_control_values(device, cx);
    });
    step(cx, handle, |w, cx| w.click(("control-toggle", u64::from(POWER)), cx));
    assert_eq!(param(&app, device, POWER, cx), 1.0);

    step(cx, handle, |w, cx| w.click(("control-menu", u64::from(MODE)), cx));
    step(cx, handle, |w, cx| w.within("popup-menu").click(3usize, cx));
    assert_eq!(param(&app, device, MODE, cx), 0.75);
    app.update(cx, |a, cx| a.undo(cx));
    assert_eq!(param(&app, device, MODE, cx), 0.5);
}

#[gpui_kit::test]
fn a_knob_cannot_fight_automation(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (track, device) = add(&app, small_synth_descriptor(), cx);
    let knob = center(cx, handle, "control-knob", LEVEL);
    let state = |app: &TestApp, cx: &mut TestAppContext| {
        draw(cx, handle);
        app.read_with(cx, |a, _| a.shown_controls(a.device_slot(device).unwrap())[0].state)
    };
    let target = automate(&app, (track, device), LEVEL, cx);
    assert_eq!(state(&app, cx), ControlState::Automated);
    drag_up(cx, handle, knob, 40.0);
    assert_eq!(param(&app, device, LEVEL, cx), 0.5);

    // Playback has left the parameter somewhere.
    app.update(cx, |a, cx| {
        a.plugin_instances[&device].patch.lock().params[LEVEL as usize] = 0.9;
        a.clear_automation_lane(track, target, cx);
    });
    assert_eq!(state(&app, cx), ControlState::Ready);
    app.read_with(cx, |a, _| {
        assert_eq!(a.shown_controls(a.device_slot(device).unwrap())[0].text, "90 %");
    });
}

#[gpui_kit::test]
fn picking_controls_can_be_undone(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    let (_, device) = add(&app, synth_descriptor(), cx);
    app.update(cx, |a, cx| {
        a.pick_controls(device, cx);
        for id in [5, 1, 9] {
            a.toggle_control(device, id, cx);
        }
    });
    assert_eq!(shown(&app, device, cx), [5, 1, 9]);
    app.update(cx, |a, cx| a.move_control(device, 9, -1, cx));
    assert_eq!(shown(&app, device, cx), [5, 9, 1]);
    // At the start already.
    app.update(cx, |a, cx| a.move_control(device, 5, -1, cx));
    app.update(cx, |a, cx| a.undo(cx));
    assert_eq!(shown(&app, device, cx), [5, 1, 9], "a move to nowhere is no step");
    app.update(cx, |a, cx| a.toggle_control(device, 1, cx));
    assert_eq!(shown(&app, device, cx), [5, 9]);
    app.update(cx, |a, cx| a.set_control_kind(device, 9, ControlKind::Fader, cx));
    app.read_with(cx, |a, _| {
        assert_eq!(a.shown_controls(a.device_slot(device).unwrap())[1].kind, ControlKind::Fader);
    });
    app.update(cx, |a, cx| a.reset_controls(device, cx));
    assert!(shown(&app, device, cx).is_empty());
}

#[gpui_kit::test]
fn removing_one_of_the_automatic_controls_keeps_the_others(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, device) = add(&app, small_synth_descriptor(), cx);
    draw(cx, handle);
    app.update(cx, |a, cx| a.toggle_control(device, POWER, cx));
    assert_eq!(shown(&app, device, cx), [LEVEL, MODE, DETUNE]);
}

#[gpui_kit::test]
fn the_picker_stays_open_for_more(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, device) = add(&app, synth_descriptor(), cx);
    step(cx, handle, |w, cx| w.click(("dev-add-control", device.0), cx));
    app.read_with(cx, |a, _| {
        assert!(a.palette.open);
        let model = build_palette_model(a);
        assert_eq!(model.groups.len(), 4, "the groups of the plugin");
        assert!(matches!(model.commands[0][0], PaletteCommand::ToggleControl(d, 0) if d == device));
    });
    // The first parameter is selected.
    for expected in [vec![0], vec![]] {
        step(cx, handle, |w, cx| w.press("enter", cx));
        assert_eq!(shown(&app, device, cx), expected);
        assert!(app.read_with(cx, |a, _| a.palette.open));
    }
    step(cx, handle, |w, cx| w.press("escape", cx));
    app.update(cx, |a, cx| {
        assert!(!a.palette.open);
        a.open_command_palette(cx);
        let commands = build_palette_model(a).commands;
        assert!(!commands.iter().flatten().any(|c| matches!(c, PaletteCommand::ToggleControl(..))));
    });
    step(cx, handle, |w, cx| {
        app.update(cx, |a, cx| execute_palette_command(a, PaletteCommand::PickControls(device), w, cx));
    });
    assert_eq!(app.read_with(cx, |a, _| a.palette.device), Some(device));
}

#[gpui_kit::test]
fn default_controls_are_for_new_devices(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    let (_, old) = add(&app, synth_descriptor(), cx);
    let (_, model) = add(&app, synth_descriptor(), cx);
    app.update(cx, |a, cx| {
        a.pick_controls(model, cx);
        a.toggle_control(model, 5, cx);
        a.save_default_controls(model, cx);
    });
    let (_, new) = add(&app, synth_descriptor(), cx);
    let (_, other) = add(&app, small_synth_descriptor(), cx);
    assert_eq!(shown(&app, new, cx), [5]);
    assert!(shown(&app, old, cx).is_empty());
    app.read_with(cx, |a, _| assert_eq!(a.device_slot(other).unwrap().controls, None));
    app.update(cx, |a, cx| a.reset_controls(old, cx));
    assert_eq!(shown(&app, old, cx), [5]);
}

#[gpui_kit::test]
fn the_edge_of_the_panel_snaps_to_rows(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let edge = |cx: &mut TestAppContext| {
        draw(cx, handle);
        let bounds = cx.update_window(handle, |_, w, _| w.find("devices-edge").bounds());
        bounds.unwrap().center()
    };
    let rows = |app: &TestApp, cx: &mut TestAppContext| app.read_with(cx, |a, _| a.device_rows());
    assert_eq!(rows(&app, cx), 2);
    let row = devices_panel_h(2) - devices_panel_h(1);

    let start = edge(cx);
    drag_up(cx, handle, start, 0.4 * row);
    assert_eq!((rows(&app, cx), edge(cx)), (2, start), "not far enough");
    drag_up(cx, handle, start, 0.6 * row);
    assert_eq!(rows(&app, cx), 3);
    assert_eq!(edge(cx), start - point(px(0.0), px(row)));
    let start = edge(cx);
    drag_up(cx, handle, start, -500.0);
    assert_eq!(rows(&app, cx), 1);
    app.read_with(cx, |a, _| assert_eq!(a.settings.devices.rows, 1));
}

#[gpui_kit::test]
fn a_low_window_has_fewer_rows(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw_sized(size(px(900.0), px(560.0)), cx);
    app.update(cx, |a, _| a.settings.devices.rows = 3);
    draw(cx, handle);
    app.read_with(cx, |a, _| {
        assert!(a.device_rows() < 3);
        assert_eq!(a.settings.devices.rows, 3, "for when the window is high again");
    });
}

/// Points at beats, for [`automate`]d parameters.
fn set_points(app: &TestApp, track: TrackId, param_id: u32, points: &[(f64, f32)], cx: &mut TestAppContext) {
    app.update(cx, |a, cx| {
        let track_ref = a.project.track_mut(track).unwrap();
        let lane = track_ref.automation.iter_mut().find(|lane| {
            matches!(lane.target, AutomationTarget::Device { param_id: id, .. } if id == param_id)
        });
        lane.unwrap().points =
            points.iter().map(|&(beat, value)| AutomationPoint { beat, value, curve: 0.0 }).collect();
        a.sync_track_automation(track, cx);
    });
}

#[gpui_kit::test]
fn automated_controls_follow_playback_and_stay_where_it_stops(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (track, device) = add(&app, small_synth_descriptor(), cx);
    for param in [LEVEL, POWER, DETUNE] {
        automate(&app, (track, device), param, cx);
    }
    set_points(&app, track, LEVEL, &[(0.0, 0.0), (4.0, 1.0)], cx);
    set_points(&app, track, POWER, &[(0.0, 0.0), (2.0, 0.0), (2.0, 1.0)], cx);
    draw(cx, handle);

    let shown = |cx: &mut TestAppContext, param: u32| {
        app.read_with(cx, |a, _| {
            let controls = a.shown_controls(a.device_slot(device).unwrap());
            controls.into_iter().find(|control| control.param_id == param).unwrap().value
        })
    };
    let resting = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, _| {
            let layout = a.overlay_layout.borrow();
            assert!(!layout.devices_clip.is_empty());
            let controls = layout.automated_controls.iter();
            controls.map(|control| (control.param_id, control.resting)).collect::<Vec<_>>()
        })
    };
    // The overlay moves the knobs, the app switches the toggle.
    assert_eq!(resting(cx), [(LEVEL, 0.5), (DETUNE, 0.5)]);

    let play_to = |cx: &mut TestAppContext, beat: f64| {
        app.update(cx, |a, cx| {
            a.transport.is_playing = true;
            a.playhead_samples = daw_core::beats_to_samples(beat, 48_000.0, a.project.bpm) as f64;
            a.transport.sample_rate = 48_000;
            assert!(a.has_automated_choices());
            a.follow_automated_choices(cx);
        });
    };
    play_to(cx, 1.0);
    assert_eq!((shown(cx, LEVEL), shown(cx, POWER)), (0.25, 0.0), "without the overlay");
    play_to(cx, 3.0);
    assert_eq!((shown(cx, LEVEL), shown(cx, POWER)), (0.75, 1.0));

    app.update(cx, |a, cx| {
        a.settle_automated_controls(cx);
        a.transport.is_playing = false;
        assert_eq!(a.overlay_layout.borrow().automated_controls[0].resting, 0.75);
    });
    draw(cx, handle);
    assert_eq!(shown(cx, LEVEL), 0.75);
    assert_eq!(resting(cx), [(LEVEL, 0.75), (DETUNE, 0.9)]);
}

#[gpui_kit::test]
fn open_windows_are_told_about_automation_during_playback(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (track, device) = add(&app, small_synth_descriptor(), cx);
    draw(cx, handle);
    app.update(cx, |a, cx| {
        a.transport.is_playing = true;
        a.open_device_editor(track, device, cx);
        assert!(!a.automates_open_window(), "nothing is automated");
    });
    automate(&app, (track, device), DETUNE, cx);
    app.update(cx, |a, _| {
        assert!(a.automates_open_window());
        a.show_automation_in_windows();
        assert_eq!(a.plugin_instances[&device].shown_automation, [DETUNE]);
        a.transport.is_playing = false;
        assert!(!a.automates_open_window());
        a.transport.is_playing = true;
        a.plugin_instances.get_mut(&device).unwrap().close_editor();
        assert!(!a.automates_open_window());
    });
}

#[gpui_kit::test]
fn cards_have_a_meter_in_view_of_the_overlay(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, first) = add(&app, small_synth_descriptor(), cx);
    let (_, second) = add(&app, synth_descriptor(), cx);
    draw(cx, handle);
    app.read_with(cx, |a, _| {
        let layout = a.overlay_layout.borrow();
        let sources: Vec<_> = layout.device_meters.iter().map(|slot| slot.source).collect();
        assert_eq!(sources, [first, second].map(MeterSource::Device));
        assert_eq!(a.watched_track, Some(a.project.selected_track));
        let (clip, meter) = (layout.devices_clip, layout.device_meters[0].bounds);
        assert!(meter.y > clip.y && meter.y + meter.h < clip.y + clip.h, "{meter:?} in {clip:?}");
        assert!(meter.h > 40.0 && meter.w > 5.0, "{meter:?}");
    });
    app.update(cx, |a, cx| {
        let other = a.project.tracks[1].id;
        a.select_track(other, cx);
    });
    draw(cx, handle);
    app.read_with(cx, |a, _| {
        assert_eq!(a.watched_track, Some(a.project.tracks[1].id));
        assert!(a.overlay_layout.borrow().device_meters.is_empty());
    });
}

#[gpui_kit::test]
fn a_scope_is_shown_and_hidden_with_undo(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, device) = add(&app, small_synth_descriptor(), cx);
    let scopes = |cx: &mut TestAppContext| {
        draw(cx, handle);
        app.read_with(cx, |a, _| a.overlay_layout.borrow().device_scopes.clone())
    };
    assert!(scopes(cx).is_empty());
    app.update(cx, |a, cx| a.toggle_scope(device, cx));
    let shown = scopes(cx);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].device_id == device && shown[0].bounds.w > 100.0 && shown[0].bounds.h > 40.0);
    app.update(cx, |a, cx| a.undo(cx));
    assert!(scopes(cx).is_empty());
}

#[gpui_kit::test]
fn a_large_plugin_starts_with_the_controls_it_suggests(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, device) = add(&app, suggesting_synth_descriptor(), cx);
    draw(cx, handle);
    let shown = |cx: &mut TestAppContext| -> Vec<u32> {
        app.read_with(cx, |a, _| {
            let slot = a.device_slot(device).unwrap();
            a.shown_controls(slot).iter().map(|c| c.param_id).collect()
        })
    };
    assert_eq!(shown(cx), SUGGESTED);
    // The first change makes them the user's own.
    app.update(cx, |a, cx| a.toggle_control(device, LEVEL, cx));
    assert_eq!(shown(cx), [SUGGESTED[0], SUGGESTED[2]]);
    app.update(cx, |a, cx| a.reset_controls(device, cx));
    assert_eq!(shown(cx), SUGGESTED);
}
