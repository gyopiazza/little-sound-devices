//! Bridge and app halves talking over a real socket.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

use daw_control::server::ControlServer;
use daw_control::{Command, bridge};
use serde_json::json;

#[test]
fn calls_reach_the_app_and_answers_come_back() {
    let dir = std::env::temp_dir().join(format!("control-{}", std::process::id()));
    let unreachable = bridge::call(&dir, "project_get", json!({})).unwrap_err().0;
    assert!(unreachable.contains("not reachable"), "{unreachable}");

    let (server, calls) = ControlServer::start_in(&dir).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "other users must not reach the socket");
    let app = std::thread::spawn(move || {
        while let Ok(call) = calls.recv_blocking() {
            let track = match &call.command {
                Command::ProjectGet(args) => args.track,
                other => panic!("unexpected {other:?}"),
            };
            call.answer.send(match track {
                Some(track) => Ok(json!({ "track": track })),
                None => Err("pick a track".into()),
            });
        }
    });

    assert_eq!(
        bridge::call(&dir, "project_get", json!({"track": 7})),
        Ok(json!({"track": 7}))
    );
    assert_eq!(
        bridge::call(&dir, "project_get", json!({})).unwrap_err().0,
        "pick a track"
    );
    let invalid = bridge::call(&dir, "project_get", json!({"trak": 7}))
        .unwrap_err()
        .0;
    assert!(invalid.contains("unknown field `trak`"), "{invalid}");

    drop(server);
    app.join().unwrap();
    assert!(bridge::call(&dir, "project_get", json!({})).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
