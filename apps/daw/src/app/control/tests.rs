use std::sync::Arc;

use daw_core::{AudioOutputDest, DeviceId, MidiNote, PluginKind};
use gpui_kit::{Entity, TestAppContext};

use super::*;
use crate::app::{DragState, TimeSelection};
use crate::app::DeviceStatus;
use crate::app::test_support::{
    LEVEL, PARAM_COUNT, TestPluginHost, finish_device_loads, synth_descriptor,
    unlabelled_synth_descriptor,
};
use crate::app::tests::{note_keys, open_test_daw};

type TestApp = Entity<DawApp<TestPluginHost>>;

fn open(cx: &mut TestAppContext) -> TestApp {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |a, _| {
        a.scanned_plugins = Arc::from([synth_descriptor()])
    });
    app
}

/// Run one tool the way an agent's call is run.
fn call(app: &TestApp, tool: &str, args: Value, cx: &mut TestAppContext) -> ToolResult {
    let command = Command::parse(tool, args)?;
    match app.update(cx, |a, cx| a.run_command(command, cx)) {
        Outcome::Done(result) => result,
        Outcome::Later(task) => {
            cx.executor().allow_parking();
            cx.foreground_executor().block_test(task)
        }
    }
}

fn ok(app: &TestApp, tool: &str, args: Value, cx: &mut TestAppContext) -> Value {
    call(app, tool, args.clone(), cx).unwrap_or_else(|e| panic!("{tool} {args}: {}", e.0))
}

fn err(app: &TestApp, tool: &str, args: Value, cx: &mut TestAppContext) -> String {
    match call(app, tool, args.clone(), cx) {
        Ok(value) => panic!("{tool} {args} should fail, got {value}"),
        Err(err) => err.0,
    }
}

fn track_id(app: &TestApp, index: usize, cx: &mut TestAppContext) -> u64 {
    app.read_with(cx, |a, _| a.project.tracks[index].id.0)
}

fn add_synth(app: &TestApp, track: u64, cx: &mut TestAppContext) -> u64 {
    let edits = json!({ "edits": [{ "action": "add", "track": track, "plugin": "test:synth" }] });
    let out = ok(app, "device_edit", edits, cx);
    assert_eq!(out["new"][0]["params"], json!(PARAM_COUNT));
    out["new"][0]["id"].as_u64().unwrap()
}

fn add_clip(app: &TestApp, track: u64, start: f64, length: f64, cx: &mut TestAppContext) -> u64 {
    let edit = json!({ "action": "add", "track": track, "start": start, "length": length });
    let out = ok(app, "clip_edit", json!({ "edits": [edit] }), cx);
    out["new"][0]["id"].as_u64().unwrap()
}

fn undo_steps(app: &TestApp, cx: &mut TestAppContext) -> usize {
    app.read_with(cx, |a, _| a.history.undo_labels().count())
}

#[gpui_kit::test]
fn overview_is_small_and_leaves_out_defaults(cx: &mut TestAppContext) {
    let app = open(cx);
    let out = ok(&app, "project_get", json!({}), cx);
    let midi = track_id(&app, 0, cx);
    assert_eq!(
        out["tracks"][0],
        json!({ "id": midi, "name": "1 MIDI", "kind": "midi", "clips": 0 })
    );
    assert_eq!(out["bpm"], json!(120));

    ok(
        &app,
        "mixer_set",
        json!({ "changes": [{ "track": midi, "db": -6, "mute": true }] }),
        cx,
    );
    let out = ok(&app, "project_get", json!({}), cx);
    assert_eq!(out["tracks"][0]["db"], json!(-6));
    assert_eq!(out["tracks"][0]["mute"], json!(true));
}

#[gpui_kit::test]
fn a_call_is_one_undo_step_and_keeps_the_users_selection(cx: &mut TestAppContext) {
    let app = open(cx);
    let selected = app.read_with(cx, |a, _| a.project.selected_track);
    let edits = json!({ "edits": [
        { "action": "add", "kind": "audio", "name": "Drums" },
        { "action": "add", "kind": "return", "name": "Hall" },
    ] });
    let out = ok(&app, "track_edit", edits, cx);
    assert_eq!(out["new"][0]["name"], json!("Drums"));
    app.read_with(cx, |a, _| {
        assert_eq!((a.project.tracks.len(), a.project.returns.len()), (3, 3));
        assert_eq!(a.project.selected_track, selected);
        assert!(a.has_unsaved_changes());
    });
    let list = ok(&app, "history", json!({ "action": "list" }), cx);
    assert_eq!(list["undo"], json!(["Agent: Edit Tracks"]));
    ok(&app, "history", json!({ "action": "undo" }), cx);
    app.read_with(cx, |a, _| assert_eq!(a.project.tracks.len(), 2));
    ok(&app, "history", json!({ "action": "redo" }), cx);
    app.read_with(cx, |a, _| assert_eq!(a.project.tracks.len(), 3));
}

#[gpui_kit::test]
fn agent_edits_and_history_steps_keep_following_the_playhead(cx: &mut TestAppContext) {
    let app = open(cx);
    let track = track_id(&app, 0, cx);
    app.update(cx, |a, cx| a.play_from_insert_marker(cx));
    add_clip(&app, track, 0.0, 4.0, cx);
    for (action, clips) in [("undo", 0), ("redo", 1)] {
        ok(&app, "history", json!({ "action": action }), cx);
        app.read_with(cx, |a, _| {
            assert_eq!(a.project.tracks[0].clips.len(), clips);
            assert!(a.transport.is_playing && !a.follow_is_paused(), "{action}");
        });
    }
}

#[gpui_kit::test]
fn a_failing_edit_changes_nothing(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let missing = err(
        &app,
        "track_edit",
        json!({ "edits": [
            { "action": "rename", "track": midi, "name": "Lead" },
            { "action": "delete", "track": 999 },
        ] }),
        cx,
    );
    assert!(missing.contains("no track 999"), "{missing}");

    // The plugin fails to start after the removal was already part of the draft.
    let device = add_synth(&app, midi, cx);
    app.update(cx, |a, _| {
        let mut broken = synth_descriptor();
        broken.id = "test:broken".into();
        a.scanned_plugins = Arc::from([broken]);
    });
    let steps = undo_steps(&app, cx);
    let edits = json!({ "edits": [
        { "action": "remove", "device": device },
        { "action": "add", "track": midi, "plugin": "test:broken" },
    ] });
    let failed = err(&app, "device_edit", edits, cx);
    assert!(failed.contains("failed to load"), "{failed}");
    app.read_with(cx, |a, _| {
        assert_eq!(a.project.tracks[0].name, "1 MIDI");
        assert_eq!(a.project.tracks[0].devices.len(), 1);
        assert!(a.plugin_instances.contains_key(&DeviceId(device)));
    });
    assert_eq!(undo_steps(&app, cx), steps);
}

#[gpui_kit::test]
fn duplicated_tracks_keep_plugin_settings(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let device = add_synth(&app, midi, cx);
    let set = json!({ "device": device, "changes": [{ "param": LEVEL, "value": 0.9 }] });
    ok(&app, "params_set", set, cx);
    let edits = json!({ "edits": [{ "action": "duplicate", "track": midi, "name": "Copy" }] });
    ok(&app, "track_edit", edits, cx);
    app.read_with(cx, |a, _| {
        let copy = &a.project.tracks[1];
        assert_eq!(copy.name, "Copy");
        let plugin = &a.plugin_instances[&copy.devices[0].id];
        assert_eq!(plugin.patch.lock().params[LEVEL as usize], 0.9);
    });
}

#[gpui_kit::test]
fn notes_are_relative_to_the_clip_and_paged(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let clip = add_clip(&app, midi, 8.0, 4.0, cx);
    // Material may start before the visible part of a clip, for example after a split.
    app.update(cx, |a, _| {
        let clip = a.project.clip_mut(TrackId(midi), ClipId(clip)).unwrap();
        let ClipKind::Midi(notes) = &mut clip.kind else {
            unreachable!()
        };
        notes.offset_beats = 2.0;
        notes.notes.push(MidiNote::new(40, 100, 0.0, 1.0));
    });
    let notes = json!([[60, 0, 1], [64, 1.1, 0.5, 80, 0.5]]);
    ok(
        &app,
        "notes_write",
        json!({ "clip": clip, "notes": notes }),
        cx,
    );
    let transform = json!({ "clip": clip, "quantize": 0.5, "transpose": 12, "from": 1 });
    let out = ok(&app, "notes_transform", transform, cx);
    assert_eq!(out["changed"], json!(1));
    let out = ok(&app, "clip_get", json!({ "clip": clip }), cx);
    assert_eq!(
        out["notes"],
        json!([[60, 0, 1, 100], [76, 1, 0.5, 80, 0.5]])
    );

    let replace = json!({ "clip": clip, "notes": [], "replace": true, "from": 0, "to": 1 });
    ok(&app, "notes_write", replace, cx);
    let out = ok(&app, "clip_get", json!({ "clip": clip }), cx);
    assert_eq!(out["notes"], json!([[76, 1, 0.5, 80, 0.5]]));

    let late = err(
        &app,
        "notes_write",
        json!({ "clip": clip, "notes": [[60, 4, 1]] }),
        cx,
    );
    assert!(late.contains("clip ends at 4"), "{late}");

    let many: Vec<_> = (0..300)
        .map(|i| json!([i % 100, (i / 3) as f64 * 0.03, 0.1]))
        .collect();
    ok(
        &app,
        "notes_write",
        json!({ "clip": clip, "notes": many, "replace": true }),
        cx,
    );
    let first = ok(&app, "clip_get", json!({ "clip": clip }), cx);
    let from = first["next_from"].clone();
    let second = ok(&app, "clip_get", json!({ "clip": clip, "from": from }), cx);
    let count = |page: &Value| page["notes"].as_array().unwrap().len();
    assert_eq!(count(&first) + count(&second), 300);
}

#[gpui_kit::test]
fn chords_of_any_size_can_be_read(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let clip = add_clip(&app, midi, 0.0, 4.0, cx);
    let line: Vec<_> = (0..400).map(|i| json!([f64::from(i) * 0.001, 0.25])).collect();
    // The last chord starts almost, but not quite, together.
    let dense = |i: u32| {
        let start = f64::from(i / 5) + if i > 10 { f64::from(i) * 2e-5 } else { 0.0 };
        json!([60 + i, start, 0.5, { "slide": line }])
    };
    let many = |i: u32| json!([i * 128 / 300, 3, 0.01]);
    let notes: Vec<_> = (0..15).map(dense).chain((0..300).map(many)).collect();
    ok(&app, "notes_write", json!({ "clip": clip, "notes": notes }), cx);

    let mut read = Vec::new();
    let mut from = json!(0);
    while !from.is_null() {
        let page = ok(&app, "clip_get", json!({ "clip": clip, "from": from }), cx);
        read.extend(page["notes"].as_array().unwrap().iter().map(|note| note[0].clone()));
        assert!(read.len() <= notes.len(), "{read:?}");
        from = page["next_from"].clone();
    }
    assert!(read.iter().eq(notes.iter().map(|note| &note[0])));
}

#[gpui_kit::test]
fn notes_keep_their_expression(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let clip = add_clip(&app, midi, 0.0, 4.0, cx);
    let bent = json!({ "pitch_bend": [[0, 0], [1, 2.5]], "pressure": [[0.5, 0.75]],
                       "release_velocity": 20 });
    let notes = json!([[60, 0, 1, 100, bent], [64, 1, 1, 100, 0.5, { "slide": [[0, 1]] }]]);
    ok(&app, "notes_write", json!({ "clip": clip, "notes": notes }), cx);
    let written = ok(&app, "clip_get", json!({ "clip": clip }), cx);
    assert_eq!(written["notes"], notes);

    let transform = json!({ "clip": clip, "to": 1, "shift": 1, "length_scale": 2 });
    ok(&app, "notes_transform", transform, cx);
    let out = ok(&app, "clip_get", json!({ "clip": clip }), cx);
    let stretched = json!({ "pitch_bend": [[0, 0], [2, 2.5]], "pressure": [[1, 0.75]],
                            "release_velocity": 20 });
    assert_eq!(out["notes"][0], json!([60, 1, 2, 100, stretched]));

    // Dense expression is spread over pages.
    let line: Vec<_> = (0..400).map(|i| json!([i as f64 * 0.001, 0.25])).collect();
    let dense: Vec<_> =
        (0..5).map(|i| json!([60, i as f64 * 0.5, 0.5, { "slide": line }])).collect();
    let dense = json!({ "clip": clip, "notes": dense, "replace": true });
    ok(&app, "notes_write", dense, cx);
    let page = ok(&app, "clip_get", json!({ "clip": clip }), cx);
    assert_eq!(page["notes"].as_array().unwrap().len(), 2);
    assert_eq!(page["next_from"], json!(1));
}

#[gpui_kit::test]
fn mpe_is_switched_on_midi_tracks(cx: &mut TestAppContext) {
    let app = open(cx);
    let (midi, audio) = (track_id(&app, 0, cx), track_id(&app, 1, cx));
    let set = |track: u64, mpe: bool| json!({ "changes": [{ "track": track, "mpe": mpe }] });
    let out = ok(&app, "mixer_set", set(midi, true), cx);
    assert_eq!(out["tracks"][0]["mpe"], json!(true));
    let out = ok(&app, "mixer_set", set(midi, false), cx);
    assert_eq!(out["tracks"][0].get("mpe"), None);
    assert!(err(&app, "mixer_set", set(audio, true), cx).contains("Only MIDI tracks"));
}

#[gpui_kit::test]
fn clips_may_trade_places_but_not_overlap(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let a = add_clip(&app, midi, 0.0, 4.0, cx);
    let b = add_clip(&app, midi, 4.0, 4.0, cx);
    let volume = json!({ "track": midi, "target": "volume", "points": [[0, -12], [3, -12]] });
    ok(&app, "automation_write", volume, cx);

    let onto = json!({ "edits": [{ "action": "set", "clip": a, "start": 2 }] });
    let overlap = err(&app, "clip_edit", onto, cx);
    assert!(overlap.contains(&format!("overlap clip {b}")), "{overlap}");

    let swap = json!({ "edits": [
        { "action": "set", "clip": a, "start": 4 },
        { "action": "set", "clip": b, "start": 0 },
    ] });
    ok(&app, "clip_edit", swap, cx);
    app.read_with(cx, |app, _| {
        let track = &app.project.tracks[0];
        assert_eq!(
            app.project.clip(track.id, ClipId(a)).unwrap().start_beat,
            4.0
        );
        let lane = &track.automation[0];
        assert!(
            lane.points.iter().any(|p| p.beat == 7.0),
            "automation follows its clip"
        );
    });

    let wrong =
        json!({ "edits": [{ "action": "set", "clip": a, "track": track_id(&app, 1, cx) }] });
    assert!(err(&app, "clip_edit", wrong, cx).contains("does not take MIDI"));
}

fn volume_points(app: &TestApp, track: u64, cx: &mut TestAppContext) -> Value {
    let args = json!({ "track": track, "points": true });
    ok(app, "project_get", args, cx)["automation"][0]["points"].clone()
}

#[gpui_kit::test]
fn automation_follows_clips_to_other_places_and_tracks(cx: &mut TestAppContext) {
    let app = open(cx);
    let first = track_id(&app, 0, cx);
    let add = json!({ "edits": [{ "action": "add", "kind": "midi" }] });
    let second = ok(&app, "track_edit", add, cx)["new"][0]["id"].as_u64();
    let second = second.unwrap();
    let clip = add_clip(&app, first, 0.0, 4.0, cx);
    let volume = json!({ "track": first, "target": "volume", "points": [[0, -20], [4, -10]] });
    ok(&app, "automation_write", volume, cx);

    // The copy sounds like the clip did before the call moved it.
    let edits = json!({ "edits": [
        { "action": "set", "clip": clip, "start": 16 },
        { "action": "duplicate", "clip": clip, "start": 32 },
    ] });
    ok(&app, "clip_edit", edits, cx);
    let points = volume_points(&app, first, cx);
    let points = points.as_array().unwrap();
    for point in [json!([32, -20]), json!([36, -10])] {
        assert!(points.contains(&point), "{point} not in {points:?}");
    }
    ok(&app, "history", json!({ "action": "undo" }), cx);

    let other_track =
        json!({ "edits": [{ "action": "set", "clip": clip, "track": second, "start": 8 }] });
    ok(&app, "clip_edit", other_track, cx);
    assert_eq!(volume_points(&app, second, cx), json!([[8, -20], [12, -10]]));
}

#[gpui_kit::test]
fn a_clip_moved_and_shortened_leaves_the_automation_of_others(cx: &mut TestAppContext) {
    let app = open(cx);
    let first = track_id(&app, 0, cx);
    let add = json!({ "edits": [{ "action": "add", "kind": "midi" }] });
    let second = ok(&app, "track_edit", add, cx)["new"][0]["id"].as_u64();
    let second = second.unwrap();
    let clip = add_clip(&app, first, 0.0, 8.0, cx);
    let envelope = json!([[20, -3], [22, -12], [24, -3]]);
    for track in [first, second] {
        add_clip(&app, track, 20.0, 4.0, cx);
        let volume = json!({ "track": track, "target": "volume", "points": envelope });
        ok(&app, "automation_write", volume, cx);
    }
    let own = json!({ "track": first, "target": "volume", "points": [[0, -20], [8, -20]] });
    ok(&app, "automation_write", own, cx);

    for track in [first, second] {
        let edit = json!({ "action": "set", "clip": clip, "track": track, "start": 16,
                           "length": 4 });
        ok(&app, "clip_edit", json!({ "edits": [edit] }), cx);
        let points = volume_points(&app, track, cx);
        let points = points.as_array().unwrap();
        assert!(points.contains(&json!([16, -20])), "{points:?}");
        assert!(points.ends_with(&envelope.as_array().unwrap()[1..]), "{points:?}");
        ok(&app, "history", json!({ "action": "undo" }), cx);
    }

    // The right half stays, and so does its automation.
    let ramp = json!({ "track": first, "target": "volume",
                       "points": [[0, -20], [4, -20], [5, -6], [8, -3]] });
    ok(&app, "automation_write", ramp, cx);
    let edits = json!({ "edits": [
        { "action": "split", "clip": clip, "start": 4 },
        { "action": "set", "clip": clip, "start": 12 },
    ] });
    ok(&app, "clip_edit", edits, cx);
    let points = volume_points(&app, first, cx);
    let points = points.as_array().unwrap();
    assert!(points.contains(&json!([5, -6])), "{points:?}");
    assert!(!points.contains(&json!([17, -6])), "{points:?}");
}

#[gpui_kit::test]
fn short_clips_are_duplicated_at_their_length(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let clip = add_clip(&app, midi, 0.0, 0.125, cx);
    let edits = json!({ "edits": [
        { "action": "duplicate", "clip": clip, "start": 2 },
        { "action": "duplicate", "clip": clip, "start": 2.125 },
    ] });
    let out = ok(&app, "clip_edit", edits, cx);
    for copy in out["new"].as_array().unwrap() {
        assert_eq!(copy["length"], json!(0.125));
    }
}

#[gpui_kit::test]
fn rewriting_automation_leaves_no_old_points_at_its_edges(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    for points in [json!([[0, -30], [8, 0]]), json!([[0, -20], [8, -6]])] {
        let args = json!({ "track": midi, "target": "volume", "points": points });
        assert_eq!(ok(&app, "automation_write", args, cx)["points"], json!(2));
        assert_eq!(volume_points(&app, midi, cx), points);
    }
}

#[gpui_kit::test]
fn long_lists_say_where_they_continue(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let points: Vec<_> = (0..100).map(|i| json!([i as f64 / 3.0, 0.5])).collect();
    let args = json!({ "track": midi, "target": "pan", "points": points });
    ok(&app, "automation_write", args, cx);
    let page = |from: Value, cx: &mut TestAppContext| {
        let args = json!({ "track": midi, "points": true, "from": from });
        ok(&app, "project_get", args, cx)["automation"][0].clone()
    };
    let first = page(json!(0), cx);
    let second = page(first["next_from"].clone(), cx);
    let count = |page: &Value| page["points"].as_array().unwrap().len();
    assert_eq!((count(&first), count(&second)), (64, 36));
    assert_eq!(second.get("next_from"), None);

    for bpm in 100..111 {
        ok(&app, "transport", json!({ "bpm": bpm }), cx);
    }
    let list = ok(&app, "history", json!({ "action": "list" }), cx);
    assert_eq!(list["next_offset"], json!(10));
    let rest = json!({ "action": "list", "offset": 10 });
    let rest = ok(&app, "history", rest, cx);
    assert_eq!(rest["undo"], json!(["Agent: Change Tempo", "Agent: Automation"]));
    assert_eq!(rest.get("next_offset"), None);
}

#[gpui_kit::test]
fn edits_keep_selections_that_still_exist(cx: &mut TestAppContext) {
    let app = open(cx);
    let first = track_id(&app, 0, cx);
    let add = json!({ "edits": [{ "action": "add", "kind": "midi" }] });
    let second = ok(&app, "track_edit", add, cx)["new"][0]["id"].as_u64();
    let second = second.unwrap();
    let clip = add_clip(&app, first, 0.0, 4.0, cx);
    let notes = json!({ "clip": clip, "notes": [[60, 0, 1], [62, 1, 1], [64, 2, 1]] });
    ok(&app, "notes_write", notes, cx);
    app.update(cx, |a, _| {
        let key = (TrackId(first), ClipId(clip));
        a.project.selected_clip = Some(key);
        a.project.selected_clips = [key].into();
        a.selection.notes = note_keys(key.0, key.1, [0, 2]);
    });
    let selected = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, _| {
            a.selection.notes.iter().map(|n| n.index).collect::<Vec<_>>()
        })
    };

    ok(&app, "notes_write", json!({ "clip": clip, "notes": [[65, 3, 1]] }), cx);
    ok(&app, "notes_transform", json!({ "clip": clip, "transpose": 1 }), cx);
    assert_eq!(selected(cx), [0, 2]);
    // The first note is replaced, so the third becomes the second.
    let replace = json!({ "clip": clip, "notes": [[48, 0, 1]], "replace": true, "to": 1 });
    ok(&app, "notes_write", replace, cx);
    assert_eq!(selected(cx), [1]);

    let other_track = json!({ "edits": [{ "action": "set", "clip": clip, "track": second }] });
    ok(&app, "clip_edit", other_track, cx);
    assert_eq!(selected(cx), [1]);
    // Stored as 63, 65, 66 and 48; the left half has 48 and 63, in the order they play.
    app.update(cx, |a, _| {
        a.selection.notes = note_keys(TrackId(second), ClipId(clip), [0, 1]);
    });
    let split = json!({ "edits": [{ "action": "split", "clip": clip, "start": 2 }] });
    ok(&app, "clip_edit", split, cx);
    let left = ok(&app, "clip_get", json!({ "clip": clip }), cx);
    assert_eq!(left["notes"], json!([[48, 0, 1, 100], [63, 1, 1, 100]]));
    assert_eq!(selected(cx), [1]);
    app.read_with(cx, |a, _| {
        let key = (TrackId(second), ClipId(clip));
        assert_eq!(a.project.selected_clip, Some(key));
        assert!(a.project.selected_clips.iter().eq([&key]));
    });
}

#[gpui_kit::test]
fn edits_of_one_clip_keep_the_notes_selected_in_another(cx: &mut TestAppContext) {
    let app = open(cx);
    let track = track_id(&app, 0, cx);
    let clips = [0.0, 4.0].map(|start| add_clip(&app, track, start, 4.0, cx));
    for clip in clips {
        let notes = json!({ "clip": clip, "notes": [[60, 0, 1], [62, 1, 1], [64, 2, 1]] });
        ok(&app, "notes_write", notes, cx);
    }
    let keys = clips.map(|clip| (TrackId(track), ClipId(clip)));
    let selected = |first: &[usize], second: &[usize]| {
        let notes = [(keys[0], first), (keys[1], second)].into_iter();
        notes
            .flat_map(|((track, clip), notes)| {
                note_keys::<Vec<_>>(track, clip, notes.iter().copied())
            })
            .collect()
    };
    app.update(cx, |a, _| {
        a.project.selected_clip = Some(keys[0]);
        a.project.selected_clips = keys.into();
        a.selection.notes = selected(&[0, 2], &[0, 2]);
    });
    // The first note is replaced, so the third becomes the second.
    let replace = json!({ "clip": clips[1], "notes": [[48, 0, 1]], "replace": true, "to": 1 });
    ok(&app, "notes_write", replace, cx);
    app.read_with(cx, |a, _| assert_eq!(a.selection.notes, selected(&[0, 2], &[1])));

    let delete = json!({ "edits": [{ "action": "delete", "clip": clips[1] }] });
    ok(&app, "clip_edit", delete, cx);
    app.read_with(cx, |a, _| {
        assert_eq!(a.selection.notes, selected(&[0, 2], &[]));
        assert_eq!(a.project.selected_clips, [keys[0]].into());
    });

    // Without the active clip, another selected one is active.
    let third = add_clip(&app, track, 8.0, 4.0, cx);
    let other = (TrackId(track), ClipId(third));
    app.update(cx, |a, _| a.project.selected_clips = [keys[0], other].into());
    let delete = json!({ "edits": [{ "action": "delete", "clip": clips[0] }] });
    ok(&app, "clip_edit", delete, cx);
    app.read_with(cx, |a, _| assert_eq!(a.project.selected_clip, Some(other)));
}

#[gpui_kit::test]
fn plugins_are_found_by_words_and_kind(cx: &mut TestAppContext) {
    let app = open(cx);
    app.update(cx, |a, _| {
        let effects = (0..25).map(|i| {
            let mut effect = synth_descriptor();
            effect.id = format!("test:delay{i}");
            effect.name = format!("Delay {i}");
            effect.kind = PluginKind::Effect;
            effect
        });
        a.scanned_plugins = effects.chain([synth_descriptor()]).collect();
    });
    let out = ok(&app, "plugin_find", json!({ "query": "synth tests" }), cx);
    let synth = json!({ "id": "test:synth", "name": "Test Synth", "vendor": "Tests",
                        "kind": "instrument", "format": "NATIVE" });
    assert_eq!(out, json!({ "total": 1, "plugins": [synth] }));

    let page = ok(&app, "plugin_find", json!({ "kind": "effect" }), cx);
    assert_eq!((&page["total"], &page["next_offset"]), (&json!(25), &json!(20)));
    let rest = ok(&app, "plugin_find", json!({ "kind": "effect", "offset": 20 }), cx);
    assert_eq!(rest["plugins"].as_array().unwrap().len(), 5);
    let exact = ok(&app, "plugin_find", json!({ "query": "delay 7" }), cx);
    assert_eq!(exact["plugins"][0]["id"], json!("test:delay7"));

    app.update(cx, |a, _| a.scanning_plugins = true);
    let none = ok(&app, "plugin_find", json!({ "query": "reverb" }), cx);
    assert_eq!(none["total"], json!(0));
    assert!(none["note"].as_str().unwrap().contains("still being scanned"));
    let wrong = err(&app, "plugin_find", json!({ "kind": "synth" }), cx);
    assert!(wrong.contains("`instrument`"), "{wrong}");
}

#[gpui_kit::test]
fn likely_mistakes_are_explained(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let clip = add_clip(&app, midi, 0.0, 4.0, cx);
    ok(&app, "notes_write", json!({ "clip": clip, "notes": [[120, 0, 1]] }), cx);
    ok(&app, "history", json!({ "action": "undo" }), cx);
    ok(&app, "history", json!({ "action": "redo" }), cx);
    let send = json!([{ "to": 999, "db": -6 }]);
    let many_sends: Vec<_> = (0..65).map(|_| json!({ "to": 1, "db": 0 })).collect();
    for (tool, args, expected) in [
        ("project_get", json!({ "track": 999 }), "no track 999"),
        ("clip_get", json!({ "clip": 999 }), "no clip 999"),
        ("params_inspect", json!({ "device": 999 }), "no device 999"),
        ("params_find", json!({ "device": 999 }), "no device 999"),
        ("history", json!({ "action": "redo" }), "nothing to redo"),
        (
            "mixer_set",
            json!({ "changes": [{ "track": midi, "sends": send }] }),
            "has no send to 999",
        ),
        (
            "mixer_set",
            json!({ "changes": [{ "track": midi, "sends": many_sends }] }),
            "a list of 65",
        ),
        (
            "notes_transform",
            json!({ "clip": clip, "pitches": [61], "transpose": 1 }),
            "No notes match",
        ),
        (
            "notes_transform",
            json!({ "clip": clip, "transpose": 12 }),
            "outside the pitch range",
        ),
        (
            "notes_transform",
            json!({ "clip": clip, "pitches": vec![60; 129] }),
            "a list of 129",
        ),
        (
            "automation_write",
            json!({ "track": midi, "target": "volume", "points": [] }),
            "Give `points`",
        ),
        (
            "automation_write",
            json!({ "track": midi, "target": "send", "to_track": 999, "points": [[0, 0]] }),
            "has no send to 999",
        ),
    ] {
        let message = err(&app, tool, args, cx);
        assert!(message.contains(expected), "{tool}: {message}");
    }
    while undo_steps(&app, cx) > 0 {
        ok(&app, "history", json!({ "action": "undo" }), cx);
    }
    assert!(err(&app, "history", json!({ "action": "undo" }), cx).contains("nothing to undo"));
}

#[gpui_kit::test]
fn automation_uses_the_same_units_both_ways(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let device = add_synth(&app, midi, cx);
    for (args, name) in [
        (
            json!({ "track": midi, "target": "volume", "points": [[0, -60], [4, -6]] }),
            "volume",
        ),
        (
            json!({ "track": midi, "target": "pan", "points": [[0, -1], [4, 0.5]] }),
            "pan",
        ),
        (
            json!({ "track": midi, "target": "param", "device": device, "param": "Level",
                    "points": [[0, 0], [4, 0.75]] }),
            "param",
        ),
    ] {
        ok(&app, "automation_write", args.clone(), cx);
        let out = ok(
            &app,
            "project_get",
            json!({ "track": midi, "points": true }),
            cx,
        );
        let lanes = out["automation"].as_array().unwrap();
        let lane = lanes.iter().find(|l| l["target"] == json!(name)).unwrap();
        assert_eq!(lane["points"], args["points"], "{name}");
    }
    let clear = json!({ "track": midi, "target": "pan", "points": [], "clear": true });
    ok(&app, "automation_write", clear, cx);
    let empty = json!({ "track": midi, "target": "volume", "points": [], "from": 2 });
    ok(&app, "automation_write", empty, cx);
    app.read_with(cx, |a, _| {
        assert_eq!(a.project.tracks[0].automation.len(), 2);
        let last = a.project.tracks[0].automation[0]
            .points
            .last()
            .unwrap()
            .beat;
        assert!(last <= 4.0, "{last}");
    });
}

#[gpui_kit::test]
fn big_plugins_are_summarized_and_searched(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let device = add_synth(&app, midi, cx);
    let out = ok(&app, "params_inspect", json!({ "device": device }), cx);
    assert_eq!(out["total"], json!(PARAM_COUNT));
    assert!(out.get("params").is_none() && out["groups"].as_array().unwrap().len() == 4);

    let rest = json!({ "device": device, "offset": 3 });
    let rest = ok(&app, "params_inspect", rest, cx);
    assert_eq!(rest["groups"], json!([["Effects", 50]]));

    let find = json!({ "device": device, "query": "cutoff" });
    let out = ok(&app, "params_find", find, cx);
    assert_eq!(out["total"], json!(2));
    assert_eq!(out["params"][0]["range"], json!(["0 %", "50 %", "100 %"]));

    let all = ok(&app, "params_find", json!({ "device": device }), cx);
    assert_eq!(all["next_offset"], json!(20));
    assert!(all.to_string().len() < 3_000, "one page must stay small");

    let set =
        |param: Value| json!({ "device": device, "changes": [{ "param": param, "value": 0.25 }] });
    let ambiguous = err(&app, "params_set", set(json!("Cutoff")), cx);
    assert!(ambiguous.contains("1 (Filter: Cutoff)"), "{ambiguous}");
    let out = ok(&app, "params_set", set(json!(5)), cx);
    assert_eq!(out["params"][0]["text"], json!("25 %"));
    let changed = json!({ "device": device, "changed": true });
    assert_eq!(ok(&app, "params_find", changed, cx)["total"], json!(1));
}

#[gpui_kit::test]
fn undoing_parameter_changes_spares_what_the_user_changed_since(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let device = add_synth(&app, midi, cx);
    let changes = json!([{ "param": 10, "value": 0.2 }, { "param": 11, "value": 0.3 }]);
    ok(
        &app,
        "params_set",
        json!({ "device": device, "changes": changes }),
        cx,
    );
    app.update(cx, |a, cx| {
        assert!(a.has_unsaved_changes());
        a.plugin_instances[&DeviceId(device)].patch.lock().params[11] = 0.8;
        a.undo(cx);
        let patch = a.plugin_instances[&DeviceId(device)]
            .patch
            .lock()
            .params
            .clone();
        assert_eq!((patch[10], patch[11]), (0.5, 0.8));
    });
}

#[gpui_kit::test]
fn undoing_parameter_changes_leaves_the_users_own_to_the_plugin_window(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let device = add_synth(&app, midi, cx);
    let id = DeviceId(device);
    app.update(cx, |a, cx| a.open_device_editor(TrackId(midi), id, cx));
    let set = json!({ "device": device, "changes": [{ "param": LEVEL, "value": 0.9 }] });
    ok(&app, "params_set", set, cx);
    app.update(cx, |a, cx| {
        // Still holding the knob.
        a.plugin_instances[&id].patch.lock().params[3] = 0.8;
        a.undo(cx);
        a.step_plugin_history(id, daw_core::DeviceHistory::undo, cx);
        let patch = a.plugin_instances[&id].patch.lock().params.clone();
        assert_eq!((patch[LEVEL as usize], patch[3]), (0.5, 0.5));
    });
}

#[gpui_kit::test]
fn a_track_is_heard_alone_through_the_tracks_it_plays_into(cx: &mut TestAppContext) {
    let app = open(cx);
    let (midi, bus) = (track_id(&app, 0, cx), track_id(&app, 1, cx));
    let add = json!({ "edits": [{ "action": "add", "kind": "midi" }] });
    let other = ok(&app, "track_edit", add, cx)["new"][0]["id"].as_u64();
    let other = other.unwrap();
    for (track, level) in [(midi, 0.1), (other, 0.9)] {
        let device = add_synth(&app, track, cx);
        let changes = json!([{ "param": LEVEL, "value": level }]);
        ok(&app, "params_set", json!({ "device": device, "changes": changes }), cx);
        app.update(cx, |a, _| {
            let track = a.project.track_mut(TrackId(track)).unwrap();
            track.routing.audio_out = AudioOutputDest::Track(TrackId(bus));
        });
    }
    let peak = |track: u64, cx: &mut TestAppContext| {
        let out = ok(&app, "render_analyze", json!({ "track": track, "to": 1 }), cx);
        out["peak_db"].as_f64().unwrap_or_else(|| panic!("{out}"))
    };
    let (quiet, loud, both) = (peak(midi, cx), peak(other, cx), peak(bus, cx));
    assert!((loud - quiet - 19.1).abs() < 0.2, "{quiet} {loud}");
    // The synths are out of phase, so together they are not simply louder.
    assert!((both - loud).abs() > 0.2, "each alone is without the other: {both} {loud}");
}

#[gpui_kit::test]
fn rendering_hears_plugin_settings(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let nothing = err(&app, "render_analyze", json!({}), cx);
    assert!(nothing.contains("nothing to render"), "{nothing}");
    let device = add_synth(&app, midi, cx);
    add_clip(&app, midi, 0.0, 4.0, cx);

    let peak = |level: f64, cx: &mut TestAppContext| {
        let changes = json!([{ "param": LEVEL, "value": level }]);
        ok(
            &app,
            "params_set",
            json!({ "device": device, "changes": changes }),
            cx,
        );
        let out = ok(
            &app,
            "render_analyze",
            json!({ "track": midi, "to": 4 }),
            cx,
        );
        assert_eq!(out["seconds"], json!(2));
        assert_eq!(out["band_share_db"]["mid"], json!(0));
        out["peak_db"].as_f64().unwrap()
    };
    let difference = peak(0.5, cx) - peak(0.05, cx);
    assert!((difference - 20.0).abs() < 0.2, "{difference}");
    ok(&app, "track_edit", json!({ "edits": [{ "action": "delete", "track": midi }] }), cx);
    let out = ok(&app, "render_analyze", json!({ "to": 4 }), cx);
    assert_eq!(out["silent"], json!(true));

    let too_long = err(&app, "render_analyze", json!({ "to": 1000 }), cx);
    assert!(too_long.contains("At most 120 seconds"), "{too_long}");
}

#[gpui_kit::test]
fn audio_files_are_imported(cx: &mut TestAppContext) {
    let app = open(cx);
    let audio = track_id(&app, 1, cx);
    let path = std::env::temp_dir().join(format!("import-{}.wav", std::process::id()));
    daw_engine::write_wav_f32(&path, 48_000, &vec![0.1; 48_000], &vec![0.1; 48_000]).unwrap();
    let args = json!({ "path": path, "track": audio, "start": 4 });
    let out = ok(&app, "audio_import", args.clone(), cx);
    assert_eq!(out["new"][0]["length"], json!(2));
    assert!(err(&app, "audio_import", args, cx).contains("would overlap"));
    std::fs::remove_file(path).unwrap();
    let relative = json!({ "path": "loop.wav", "track": audio, "start": 0 });
    assert!(err(&app, "audio_import", relative, cx).contains("absolute path"));
}

#[gpui_kit::test]
fn transport_reports_the_resulting_state(cx: &mut TestAppContext) {
    let app = open(cx);
    let args = json!({ "bpm": 90, "loop_on": true, "loop_start": 4, "loop_end": 12, "beat": 4,
                       "playback": "play" });
    let out = ok(&app, "transport", args, cx);
    assert_eq!(out["loop"], json!([4, 12]));
    assert_eq!(
        (&out["bpm"], &out["beat"], &out["playing"]),
        (&json!(90), &json!(4), &json!(true))
    );
    ok(&app, "transport", json!({ "playback": "stop" }), cx);
    let backwards = json!({ "loop_start": 8, "loop_end": 2 });
    assert!(err(&app, "transport", backwards, cx).contains("end after it starts"));

    // Where the user last clicked does not matter once the agent has moved the playhead.
    app.update(cx, |a, _| {
        a.selection.time = Some(TimeSelection::point(a.project.selected_track, 8.0));
    });
    ok(&app, "transport", json!({ "beat": 2 }), cx);
    let out = ok(&app, "transport", json!({ "playback": "play" }), cx);
    assert_eq!((&out["beat"], &out["playing"]), (&json!(2), &json!(true)));
}

/// The whole way: the bridge's side of a real socket, the server, and the app.
#[gpui_kit::test]
fn calls_wait_until_the_user_lets_go(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    let dir = std::env::temp_dir().join(format!("agent-{}", std::process::id()));
    app.update(cx, |a, cx| {
        let (server, calls) = ControlServer::start_in(&dir).unwrap();
        a.serve_agents(server, calls, cx);
        a.drag.state = Some(DragState::Bpm {
            start_bpm: 120.0,
            start_y: Default::default(),
        });
    });
    let agent = std::thread::spawn({
        let dir = dir.clone();
        move || {
            let args = json!({ "changes": [{ "track": midi, "pan": -0.5 }] });
            daw_control::bridge::call(&dir, "mixer_set", args)
        }
    });
    let pump = |cx: &mut TestAppContext| {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(GESTURE_POLL);
            cx.run_until_parked();
        }
    };
    pump(cx);
    app.update(cx, |a, _| {
        assert_eq!(a.project.tracks[0].pan, 0.0, "must not change mid-drag");
        a.drag.state = None;
    });
    pump(cx);
    let result = agent.join().unwrap();
    assert_eq!(result.unwrap()["tracks"][0]["pan"], json!(-0.5));
    app.update(cx, |a, _| {
        assert_eq!(a.project.tracks[0].pan, -0.5);
        a.control_server = None;
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn plugins_that_need_midi_only_go_on_midi_tracks(cx: &mut TestAppContext) {
    let app = open(cx);
    let add = json!({ "edits": [{ "action": "add", "kind": "audio", "name": "Vocals" }] });
    let audio = ok(&app, "track_edit", add, cx)["new"][0]["id"].as_u64().unwrap();
    let steps = undo_steps(&app, cx);
    for kind in [PluginKind::Instrument, PluginKind::NoteEffect] {
        app.update(cx, |a, _| {
            let mut plugin = synth_descriptor();
            plugin.kind = kind;
            a.scanned_plugins = Arc::from([plugin]);
        });
        let edit = json!({ "action": "add", "track": audio, "plugin": "test:synth" });
        let refused = err(&app, "device_edit", json!({ "edits": [edit] }), cx);
        assert!(refused.contains("'Vocals' is not a MIDI track"), "{refused}");

        app.update(cx, |a, cx| {
            let plugin = a.scanned_plugins[0].clone();
            a.insert_plugin(TrackId(audio), plugin, cx);
            assert!(a.project.track(TrackId(audio)).unwrap().devices.is_empty());
            assert!(a.status_message.as_ref().unwrap().contains("needs a MIDI track"));
        });
    }
    assert_eq!(undo_steps(&app, cx), steps);
}

#[gpui_kit::test]
fn plugins_that_turn_out_to_need_midi_are_refused(cx: &mut TestAppContext) {
    let app = open(cx);
    let add = json!({ "edits": [{ "action": "add", "kind": "audio", "name": "Vocals" }] });
    let audio = ok(&app, "track_edit", add, cx)["new"][0]["id"].as_u64().unwrap();
    let steps = undo_steps(&app, cx);
    app.update(cx, |a, _| a.scanned_plugins = Arc::from([unlabelled_synth_descriptor()]));
    let edit = json!({ "action": "add", "track": audio, "plugin": "test:unlabelled-synth" });
    let refused = err(&app, "device_edit", json!({ "edits": [edit] }), cx);
    assert!(refused.contains("'Vocals' is not a MIDI track"), "{refused}");
    assert_eq!(undo_steps(&app, cx), steps);
    app.read_with(cx, |a, _| {
        assert!(a.project.track(TrackId(audio)).unwrap().devices.is_empty());
        assert_eq!(a.scanned_plugins[0].kind, PluginKind::Instrument);
    });

    // The user can, and the copy of a track is as good as the original.
    app.update(cx, |a, cx| {
        a.insert_plugin(TrackId(audio), unlabelled_synth_descriptor(), cx);
    });
    let edits = json!({ "edits": [{ "action": "duplicate", "track": audio, "name": "Copy" }] });
    let copy = ok(&app, "track_edit", edits, cx)["new"][0]["id"].as_u64().unwrap();
    app.read_with(cx, |a, _| {
        let device = &a.project.track(TrackId(copy)).unwrap().devices[0];
        assert_eq!(device.descriptor.kind, PluginKind::Instrument);
    });
}

#[gpui_kit::test]
fn copies_of_plugins_not_found_yet_wait_for_the_scan(cx: &mut TestAppContext) {
    let app = open(cx);
    let midi = track_id(&app, 0, cx);
    app.update(cx, |a, cx| {
        a.scanning_plugins = true;
        a.scanned_plugins = Arc::from([]);
        let mut plugin = synth_descriptor();
        plugin.id = "test:not-found-yet".into();
        a.insert_plugin(TrackId(midi), plugin, cx);
    });
    let edits = json!({ "edits": [{ "action": "duplicate", "track": midi, "name": "Copy" }] });
    let copy = ok(&app, "track_edit", edits, cx)["new"][0]["id"].as_u64().unwrap();
    finish_device_loads(cx);
    app.read_with(cx, |a, _| {
        let device = a.project.track(TrackId(copy)).unwrap().devices[0].id;
        assert_eq!(a.device_status(device), DeviceStatus::Loading);
    });
}

#[gpui_kit::test]
fn tracks_move_among_those_of_their_kind(cx: &mut TestAppContext) {
    let app = open(cx);
    let add = json!({ "edits": [
        { "action": "add", "kind": "audio" },
        { "action": "add", "kind": "return" },
    ] });
    ok(&app, "track_edit", add, cx);
    let order = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, _| {
            let ids = |tracks: &[daw_core::Track]| tracks.iter().map(|t| t.id.0).collect::<Vec<_>>();
            (ids(&a.project.tracks), ids(&a.project.returns), a.history.undo_labels().count())
        })
    };
    let (tracks, returns, steps) = order(cx);
    let [a, b, c] = tracks[..] else { panic!("{tracks:?}") };
    let [d, e, f] = returns[..] else { panic!("{returns:?}") };
    let mut after = |track: u64, index: usize| {
        let edits = json!({ "edits": [{ "action": "move", "track": track, "index": index }] });
        ok(&app, "track_edit", edits, cx);
        order(cx)
    };
    assert_eq!(after(a, 1), (vec![b, a, c], returns.clone(), steps + 1));
    assert_eq!(after(a, 1), (vec![b, a, c], returns.clone(), steps + 1));
    assert_eq!(after(c, 0), (vec![c, b, a], returns.clone(), steps + 2));
    assert_eq!(after(c, usize::MAX), (vec![b, a, c], returns.clone(), steps + 3));
    assert_eq!(after(d, 2), (vec![b, a, c], vec![e, f, d], steps + 4));
    assert_eq!(after(f, 0), (vec![b, a, c], vec![f, e, d], steps + 5));

    let master = json!({ "edits": [{ "action": "move", "track": Project::MASTER_ID.0, "index": 0 }] });
    err(&app, "track_edit", master, cx);
    let label = app.read_with(cx, |a, _| a.history.undo_label().map(str::to_string));
    assert_eq!(label.as_deref(), Some("Agent: Move Track"));
}
