mod actions;
#[cfg(target_os = "macos")]
mod alloc;
mod app;
mod ui;

use std::sync::Arc;

use actions::{
    ContinuePlay, CopySelection, DeleteSelection, DuplicateSelection, JoinClips, NarrowGrid,
    NewProject, OpenProject, OpenSettings, OptimizeTrackHeights, PasteSelection,
    PasteWithoutAutomation, PlayFromInsertMarker, PlaySelection, Redo, RenameTrack, RequestQuit,
    SaveProject, SaveProjectAs, SearchBrowser, SplitClip, StopAndRewind, StopTransport,
    ToggleBrowser, ToggleCollapseAllTracks, ToggleCommandPalette, ToggleFollow, ToggleLoop, TogglePlay, ToggleRecord, ToggleSnapToGrid, Undo, WidenGrid,
    setup_menus_and_keybindings,
};
use app::{DawApp, DawShell};
use daw_control::bridge;
use daw_core::APP_NAME;
use daw_host::{RackPluginHost, install_ctrl_c_handler, run_scanner_cli};
use gpui_kit::{
    component::{Theme, ThemeMode},
    *,
};

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: alloc::ReturningAllocator = alloc::ReturningAllocator;

fn main() {
    // Out-of-process plugin scanner mode: runs in a short-lived child process so
    // unused third-party plugin binaries never dlopen into the main DAW process.
    let args: Vec<String> = std::env::args().collect();
    if args
        .get(1)
        .is_some_and(|a| a == "--scan-plugins" || a == "--scan-single")
    {
        std::process::exit(run_scanner_cli(&args[1..]));
    }
    if args.get(1).is_some_and(|a| a == "--bench-audio") {
        std::process::exit(run_bench_audio_cli(&args[2..]));
    }

    // Agent connection: a small process between an MCP client and the running app.
    if args.get(1).is_some_and(|a| a == bridge::FLAG) {
        std::process::exit(bridge::run());
    }

    // Ensure Ctrl+C (SIGINT) in the terminal always terminates the app cleanly.
    install_ctrl_c_handler();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            // Boost input selection contrast against the dark studio background (`#181A1F`)
            // so selected text in inline editors (track rename, BPM, time, bars) is clearly visible.
            {
                let theme = Theme::global_mut(cx);
                theme.colors.selection = hsla(0.59, 0.85, 0.56, 0.55);
                theme.colors.caret = rgb(0xE6E8EC).into();
            }
            setup_menus_and_keybindings(cx);

            let host = Arc::new(RackPluginHost::with_current_exe());
            // `DAW_WINDOW_SIZE=WxH` (profiling only) overrides the default window size so
            // large-display rendering cost can be benchmarked reproducibly.
            let (win_w, win_h) = std::env::var("DAW_WINDOW_SIZE")
                .ok()
                .and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))
                })
                .unwrap_or((1360.0, 840.0));
            let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(900.0), px(560.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(APP_NAME.into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let (_window_handle, shell_entity) = gpui_kit::open_window(options, cx, |window, cx| {
                let app_entity = cx.new(|cx| DawApp::new(host, window, cx));
                let weak = app_entity.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    weak.update(cx, |app, cx| app.should_close_window(window, cx))
                        .unwrap_or(true)
                });
                cx.new(|_| DawShell { app: app_entity })
            })
            .expect("failed to open DAW window");
            let app_entity = shell_entity.read(cx).app.clone();

            // Route global menu bar & shortcut actions directly to `DawApp` without
            // re-borrowing the `Window` (which is already borrowed during key dispatch).
            macro_rules! bind_app_action {
                ($action:ty, |$app:ident, $cx:ident| $body:expr) => {{
                    let entity = app_entity.downgrade();
                    cx.on_action(move |_: &$action, cx| {
                        let _ = entity.update(cx, |$app, $cx| {
                            $body;
                        });
                    });
                }};
            }

            bind_app_action!(NewProject, |app, cx| app.request_new_project(cx));
            bind_app_action!(OpenProject, |app, cx| app.request_open_project(cx));
            bind_app_action!(SaveProject, |app, cx| app.save_project(cx));
            bind_app_action!(SaveProjectAs, |app, cx| app.save_project_as(cx));
            bind_app_action!(OpenSettings, |app, cx| app.open_settings(cx));
            bind_app_action!(ToggleCommandPalette, |app, cx| {
                app.toggle_command_palette(cx)
            });
            bind_app_action!(ToggleBrowser, |app, cx| app.toggle_browser(cx));
            bind_app_action!(SearchBrowser, |app, cx| app.search_browser(cx));
            bind_app_action!(RequestQuit, |app, cx| app.request_quit(cx));
            bind_app_action!(Undo, |app, cx| app.undo(cx));
            bind_app_action!(Redo, |app, cx| app.redo(cx));
            bind_app_action!(CopySelection, |app, cx| app.copy_selection(cx));
            bind_app_action!(PasteSelection, |app, cx| app.paste_selection(cx));
            bind_app_action!(PasteWithoutAutomation, |app, cx| {
                app.paste_selection_without_automation(cx)
            });
            bind_app_action!(DuplicateSelection, |app, cx| app.duplicate_selection(cx));
            bind_app_action!(DeleteSelection, |app, cx| app.delete_selection(cx));
            bind_app_action!(SplitClip, |app, cx| app.split_at_selection(cx));
            bind_app_action!(JoinClips, |app, cx| app.join_selection(cx));
            bind_app_action!(RenameTrack, |app, cx| app.request_rename_selected_track(cx));
            bind_app_action!(TogglePlay, |app, cx| app.toggle_play(cx));
            bind_app_action!(ContinuePlay, |app, cx| app.continue_play(cx));
            bind_app_action!(PlaySelection, |app, cx| app.play_selection(cx));
            bind_app_action!(PlayFromInsertMarker, |app, cx| {
                app.play_from_insert_marker(cx)
            });
            bind_app_action!(StopTransport, |app, cx| app.stop_transport(cx));
            bind_app_action!(ToggleRecord, |app, cx| app.toggle_record(cx));
            bind_app_action!(ToggleLoop, |app, cx| app.toggle_loop(cx));
            bind_app_action!(ToggleFollow, |app, cx| app.toggle_follow(cx));
            bind_app_action!(StopAndRewind, |app, cx| app.stop_and_rewind(cx));
            bind_app_action!(ToggleSnapToGrid, |app, cx| app.toggle_snap_to_grid(cx));
            bind_app_action!(NarrowGrid, |app, cx| app.narrow_grid(cx));
            bind_app_action!(WidenGrid, |app, cx| app.widen_grid(cx));
            bind_app_action!(OptimizeTrackHeights, |app, cx| {
                app.toggle_optimize_track_heights(cx)
            });
            bind_app_action!(ToggleCollapseAllTracks, |app, cx| {
                app.toggle_collapse_all_tracks(cx)
            });

            // Bring app to foreground on macOS unless running under non-intrusive profiling/automation.
            if std::env::var_os("DAW_READY").is_none()
                && std::env::var_os("DAW_NO_ACTIVATE").is_none()
            {
                cx.activate(true);
            }
        });
}

fn run_bench_audio_cli(args: &[String]) -> i32 {
    let Some(path) = args.first() else {
        eprintln!("Usage: daw --bench-audio <project.daw> [--seconds 10] [--block-size 512]");
        return 2;
    };
    let mut seconds = 10.0f64;
    let mut block_size = 512usize;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--seconds" => {
                if let Some(val) = args.get(i + 1).and_then(|s| s.parse::<f64>().ok()) {
                    seconds = val;
                    i += 2;
                    continue;
                }
            }
            "--block-size" => {
                if let Some(val) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    block_size = val;
                    i += 2;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let path_ref = std::path::Path::new(path);
    let pf = match daw_core::ProjectFile::load_from_path(path_ref) {
        Ok(pf) => pf,
        Err(err) => {
            eprintln!("Failed to load '{}': {err}", path_ref.display());
            return 1;
        }
    };
    let loaded = pf.into_project(daw_engine::load_audio_file);
    let tracks = loaded.project.tracks.len();
    let clips: usize = loaded.project.tracks.iter().map(|t| t.clips.len()).sum();
    let res = daw_engine::AudioEngine::bench_project_offline(&loaded.project, seconds, block_size);
    println!(
        "AUDIO_BENCH song={} tracks={} clips={} audio_secs={:.2} wall_secs={:.4} cpu_percent={:.4} blocks={} peak={:.4}",
        path_ref.display(),
        tracks,
        clips,
        res.audio_secs,
        res.wall_secs,
        res.cpu_percent,
        res.blocks,
        res.peak
    );
    0
}
