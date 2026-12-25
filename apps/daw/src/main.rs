mod actions;
#[cfg(target_os = "macos")]
mod alloc;
mod app;
mod ui;

use std::sync::Arc;

use actions::{run_commands_on, setup_menus_and_keybindings};
use app::{DawApp, DawShell};
use daw_control::bridge;
use daw_core::APP_NAME;
use daw_host::{RackPluginHost, SCAN_FLAG, install_ctrl_c_handler, run_scanner_cli};
use gpui_kit::{
    component::{Theme, ThemeMode},
    *,
};
use ui::widgets::PALETTE;
use daw_ui::tint;

/// Width and height of the window at first, and the least it can have.
const DEFAULT_WINDOW: (f32, f32) = (1360.0, 840.0);
const MIN_WINDOW: (f32, f32) = (900.0, 560.0);

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: alloc::ReturningAllocator = alloc::ReturningAllocator;

fn main() {
    // Out-of-process plugin scanner mode: runs in a short-lived child process so
    // unused third-party plugin binaries never dlopen into the main DAW process.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == SCAN_FLAG) {
        std::process::exit(run_scanner_cli());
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
                theme.colors.selection = tint(PALETTE.text_selection, 0.55).into();
                theme.colors.caret = rgb(PALETTE.text_primary).into();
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
                .unwrap_or(DEFAULT_WINDOW);
            let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(MIN_WINDOW.0), px(MIN_WINDOW.1))),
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
            run_commands_on(&app_entity, cx);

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
        eprintln!("Usage: daw --bench-audio <project.daw> [--seconds 10] [--block-size 512] [--device-work 0] [--threads 1] [--live]");
        return 2;
    };
    let mut seconds = 10.0f64;
    let mut block_size = 512usize;
    let mut device_work = 0usize;
    let mut threads = 1usize;
    let mut is_live = false;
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
            "--live" => is_live = true,
            "--threads" => {
                if let Some(val) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    threads = val;
                    i += 2;
                    continue;
                }
            }
            "--device-work" => {
                if let Some(val) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    device_work = val;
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
    let res = daw_engine::AudioEngine::bench_project(
        &loaded.project,
        daw_engine::AudioBenchOptions {
            seconds,
            block_size,
            device_work,
            threads,
            is_live,
        },
    );
    let res = match res {
        Ok(res) => res,
        Err(err) => {
            eprintln!("Failed to run the benchmark: {err}");
            return 1;
        }
    };
    println!(
        "AUDIO_BENCH song={} tracks={} clips={} audio_secs={:.2} wall_secs={:.4} cpu_percent={:.4} peak_block_percent={:.2} blocks={} peak={:.4}",
        path_ref.display(),
        tracks,
        clips,
        res.audio_secs,
        res.wall_secs,
        res.cpu_percent,
        res.load.peak * 100.0,
        res.blocks,
        res.peak
    );
    0
}
