use std::sync::Arc;

use daw_core::{DeviceId, MidiNote};
use gpui_kit::{Entity, TestAppContext};

use super::*;
use crate::app::DragState;
use crate::app::test_support::{LEVEL, PARAM_COUNT, TestPluginHost, synth_descriptor};
use crate::app::tests::open_test_daw;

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
        a.drag_state = Some(DragState::Volume {
            track_id: TrackId(midi),
            start_val: 1.0,
            start_x: Default::default(),
            start_y: Default::default(),
            vertical: true,
            length: 100.0,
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
        a.drag_state = None;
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
