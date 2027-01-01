use daw_core::{AudioInputSource, MixerParam, MonitorMode, Project, TrackId, TrackKind};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, TestAppContext, test::TestWindowExt as _,
};

use super::super::super::test_support::TestPluginHost;
use super::super::super::tests::open_test_daw;
use super::super::super::{DawApp, MPE_ON, TrackPanel};
use super::moved_along;

type TestApp = DawApp<TestPluginHost>;

/// Two MIDI Tracks, two Audio Tracks and a Return Track, with only the first and third selected.
fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<TestApp>, [TrackId; 5]) {
    let (window, app) = open_test_daw(cx);
    let ids = app.update(cx, |a, cx| {
        a.project.tracks.clear();
        a.project.returns.clear();
        use TrackKind::{Audio, Midi, Return};
        let ids = [Midi, Midi, Audio, Audio, Return].map(|kind| a.project.add_track(kind, None));
        a.select_tracks(ids[0], [ids[2]].into(), cx);
        ids
    });
    (window, app, ids)
}

fn values(a: &TestApp, ids: &[TrackId], param: MixerParam) -> Vec<f32> {
    ids.iter().map(|id| super::mixer_value(&a.project, *id, param).unwrap()).collect()
}

fn close(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5)
}

#[gpui_kit::test]
fn dragging_a_control_moves_those_of_all_selected_tracks(cx: &mut TestAppContext) {
    let (_, app, ids) = open(cx);
    app.update(cx, |a, cx| {
        let send = MixerParam::Send(ids[4]);
        for (param, start, to, expected) in [
            // The same change in decibels.
            (MixerParam::Volume, [0.5, 0.8, 0.4, 0.8], 1.0, [1.0, 0.8, 0.8, 0.8]),
            (MixerParam::Pan, [0.0, 0.0, -0.5, 0.0], 0.25, [0.25, 0.0, -0.25, 0.0]),
            (send, [0.1, 0.0, 0.3, 0.0], 0.4, [0.4, 0.0, 0.6, 0.0]),
        ] {
            for (id, value) in ids.iter().zip(start) {
                match param {
                    MixerParam::Volume => a.set_track_volume(*id, value, cx),
                    MixerParam::Pan => a.set_track_pan(*id, value, cx),
                    _ => a.set_send(*id, ids[4], value, cx),
                }
            }
            let steps = a.history.undo_labels().count();
            let focus = daw_core::FocusTarget::Track { track_id: ids[0] };
            a.begin_drag_undo("Change", focus);
            // Too far, so that some reach the end, and back.
            for value in [100.0, -100.0, to] {
                a.drag_mixer_param(ids[0], param, value, cx);
            }
            assert!(close(&values(a, &ids[..4], param), &expected), "{param:?}");
            let before = a.drag.undo.take().unwrap();
            assert!(a.mixer_param_changed(ids[0], param, &before.before));
            a.record_undo(before);
            assert_eq!(a.history.undo_labels().count(), steps + 1);
            a.undo(cx);
            assert!(close(&values(a, &ids[..4], param), &start), "{param:?}");
            assert_eq!(a.project.selected_tracks(), [ids[0], ids[2]]);

            // Another track is changed alone.
            a.begin_drag_undo("Change", daw_core::FocusTarget::Track { track_id: ids[1] });
            a.drag_mixer_param(ids[1], param, 0.2, cx);
            a.drag.undo = None;
            let alone = [start[0], 0.2, start[2], start[3]];
            assert!(close(&values(a, &ids[..4], param), &alone), "{param:?}");
        }
    });
}

#[test]
fn silent_tracks_do_not_get_infinitely_loud() {
    assert_eq!(moved_along(MixerParam::Volume, 0.5, 0.0, 0.25), 0.75);
    assert_eq!(moved_along(MixerParam::Volume, 0.0, 0.5, 1.0), 0.0);
    assert_eq!(moved_along(MixerParam::Volume, 0.5, 1.0, 0.0), 0.0);
}

#[gpui_kit::test]
fn switches_give_all_selected_tracks_the_same_state(cx: &mut TestAppContext) {
    let (_, app, ids) = open(cx);
    app.update(cx, |a, cx| {
        let which = |a: &TestApp, is_on: fn(&daw_core::Track) -> bool| -> Vec<usize> {
            (0..5).filter(|i| is_on(a.project.track(ids[*i]).unwrap())).collect()
        };
        a.project.track_mut(ids[2]).unwrap().muted = true;
        a.toggle_mute(ids[0], cx);
        assert_eq!(which(a, |t| t.muted), [0, 2]);
        a.toggle_mute(ids[2], cx);
        assert_eq!(which(a, |t| t.muted), [0; 0]);
        a.toggle_mute(ids[1], cx);
        assert_eq!(which(a, |t| t.muted), [1]);

        a.toggle_solo(ids[2], false, cx);
        assert_eq!(which(a, |t| t.soloed), [0, 2]);
        a.toggle_armed(ids[0], false, cx);
        assert_eq!(which(a, |t| t.armed), [0, 2]);
        a.undo(cx);
        assert_eq!(which(a, |t| t.armed), [0; 0], "one step");

        a.set_monitor_mode(ids[0], MonitorMode::In, cx);
        assert_eq!(which(a, |t| t.routing.monitor == MonitorMode::In), [0, 2]);
        a.toggle_track_automation_expanded(ids[0], cx);
        assert_eq!(which(a, |t| t.automation_expanded), [0, 2]);

        for id in ids {
            a.set_track_volume(id, 0.5, cx);
        }
        a.reset_track_volume(ids[2], cx);
        assert_eq!(which(a, |t| t.volume == 1.0), [0, 2]);
    });
}

#[gpui_kit::test]
fn routing_changes_on_selected_tracks_of_the_same_kind(cx: &mut TestAppContext) {
    let (_, app, ids) = open(cx);
    app.update(cx, |a, cx| {
        a.select_tracks(ids[0], ids.into(), cx);
        a.toggle_mpe(ids[1], cx);
        let is_mpe = |a: &TestApp| ids.map(|id| a.project.track(id).unwrap().routing.mpe);
        assert_eq!(is_mpe(a), [true, true, false, false, false]);
        assert_eq!(a.history.undo_labels().next(), Some(MPE_ON));

        // None gets its input from itself.
        let from = AudioInputSource::Track(ids[2]);
        a.update_track_routing(ids[3], "Set Audio Input", |r| r.audio_in = from.clone(), cx);
        let input = |a: &TestApp, i: usize| a.project.track(ids[i]).unwrap().routing.audio_in.clone();
        assert_eq!(input(a, 3), from);
        assert_eq!(input(a, 2), AudioInputSource::ExtIn);
        assert_eq!(input(a, 0), AudioInputSource::NoInput);
    });
}

#[gpui_kit::test]
fn selected_tracks_are_duplicated_and_deleted_as_one_step(cx: &mut TestAppContext) {
    let (window, app, ids) = open(cx);
    let order = |app: &Entity<TestApp>, cx: &mut TestAppContext| -> Vec<TrackId> {
        app.read_with(cx, |a, _| a.project.all_tracks().map(|t| t.id).collect())
    };
    let [t0, t1, t2, t3, ret] = ids;
    app.update(cx, |a, cx| a.select_tracks(t0, [t2, ret, Project::MASTER_ID].into(), cx));
    let press = |key: &str, cx: &mut TestAppContext| {
        cx.update_window(window, |_, w, cx| w.press(key, cx)).unwrap();
        cx.run_until_parked();
    };
    press("secondary-d", cx);
    let copies = app.read_with(cx, |a, _| {
        assert_eq!(a.project.selected_track, a.project.tracks[3].id);
        a.project.selected_tracks()
    });
    let [c0, c2, cret] = copies[..] else { panic!("{copies:?}") };
    assert_eq!(order(&app, cx), [t0, t1, t2, c0, c2, t3, ret, cret, Project::MASTER_ID]);
    press("secondary-z", cx);
    assert_eq!(order(&app, cx), [t0, t1, t2, t3, ret, Project::MASTER_ID]);
    press("backspace", cx);
    assert_eq!(order(&app, cx), [t1, t3, Project::MASTER_ID]);
    press("secondary-z", cx);
    assert_eq!(order(&app, cx), [t0, t1, t2, t3, ret, Project::MASTER_ID]);
    app.read_with(cx, |a, _| assert_eq!(a.project.selected_tracks().len(), 4, "selected again"));
}

#[gpui_kit::test]
fn a_control_keeps_its_track_selected_with_the_others(cx: &mut TestAppContext) {
    let (_, app, ids) = open(cx);
    app.update(cx, |a, cx| {
        a.select_track_of_control(ids[2], TrackPanel::Mixer, cx);
        assert_eq!(a.project.selected_tracks(), [ids[0], ids[2]]);
        assert_eq!(a.project.selected_track, ids[0]);
        a.select_track_of_control(ids[3], TrackPanel::Mixer, cx);
        assert_eq!(a.project.selected_tracks(), [ids[3]]);
    });
}
