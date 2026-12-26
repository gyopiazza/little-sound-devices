# AGENTS.md — DAW

Desktop DAW (`crates/daw-{core,engine,host,ui}`, `apps/daw`).

## Domain Vocabulary
Use the terms in [GLOSSARY.md](GLOSSARY.md) for names in code and UI text. A change that adds, renames or removes a user-facing concept must update it in the same commit: one or two sentences on what it is, no implementation details, and rejected synonyms under `_Avoid_`.

## Code Layout
`app.rs` holds the state of `DawApp`, its constructor and the root view. Its methods live by topic in `app/*.rs` (`transport`, `clips`, `notes`, `recording`, `gestures`, …): add a method to the topic it belongs to, not to `app.rs`.

- **Commands**: `actions.rs` declares each command once, with its shortcuts (`secondary` is Cmd or Ctrl) and what it does. Menu bar and command palette refer to it.
- **Dragging**: `app/gestures.rs` passes the mouse on to one method per gesture in `app/gestures/*.rs`. `gestures/cursor.rs` says which mouse cursor each drag keeps and keeps everything else from being hovered, so views only set the cursor for hovering, and what is dragged shows it with `.active(…)`.
- **Engine**: `graph.rs` runs a block, `graph/render.rs` renders one track, and `graph/mix.rs` sums tracks and returns into the output; devices, buses, clips and commands are in `graph/*.rs`. A track reads from the tracks before it and writes only to its own buffers, so that tracks can render at the same time.
- **Audio threads**: `rebuild_routing_plan` stores which tracks and returns wait for which, `graph/schedule.rs` decides per block whether several threads are worth it, and `workers.rs` runs them (real-time priority and workgroup in `realtime/`). Whatever a task reads from another one needs a link in that plan. `DAW_AUDIO_THREADS=1` renders everything on the audio callback.
- **Engine changes must not change the sound**: compare the output with that of the previous version, bit for bit, as described in `graph/tests/random_projects.rs`, also with several threads. After changes to what tracks share, run the engine tests with ThreadSanitizer: `RUSTC_BOOTSTRAP=1 RUSTFLAGS="-Zsanitizer=thread -Cunsafe-allow-abi-mismatch=sanitizer" cargo test -p daw-engine --release --lib --target aarch64-apple-darwin --target-dir target/tsan`.
- **Meters**: `graph/meter.rs` measures every block and decides how levels rise, hold and fall; `daw-core/src/meter.rs` has the scale. What draws them only draws them, so that no peak is lost between two frames.
- **Overlay**: what it draws is in `overlay/macos/*.rs`, a type each for playheads, readouts and meters. What shows the sound as it is now, such as a meter, is a `LiveView` (`live.rs`): all of them share one 60 Hz clock and one commit, so never add a timer for one. Change layers only through `Layer` and `Commit`, so that an update that changes nothing costs nothing.

## Launching & Profiling (Mandatory)
- Always pass `DAW_NO_ACTIVATE=1 DAW_SILENT_OUTPUT=1` when launching or profiling `daw` (`scripts/profile-daw.py` sets both). Never steal OS focus or mute/bypass tracks to silence audio (invalidates CPU measurements).
- Verify rendering/caching/audio changes on `--release` via `scripts/profile-daw.py` at both default (`1360x840`) and 4K (`--window-size 3360x1890`) windows: `present_hz = 0`, `overlay_hz ≈ 8`, flat `full_renders`. The live clock (60 Hz) only shows in `overlay_commits_hz`, and only while something moves. `--bench-audio --live --device-work 80 --threads 6` measures just the engine, on the output device.

## Saving
- A project refers to audio only by path. Edits may create audio in memory with `source_path: None`; `app/audio_files.rs` gives it a file when the project is saved, so never write files from an edit.
- Write user files with `daw_core::write_atomic`, never `fs::write`, so a crash cannot leave half a file.

## Real-Time Audio Thread (`crates/daw-engine`)
- Strictly lock-free, allocation-free, and proportional to active audio work.
- Never drop heap allocations on the audio thread — hand replaced heap objects to `RetireQueue`, which the UI thread empties.
- Call `processor.prepare(...)` on the UI thread before `EngineCommand::InsertDevice`.
- Keep hot loops branch-free, use bulk `rtrb` chunk ops, and precompute routing/solo topology on state change only.

## GPUI (`gpui-fast`) & Overlay (`crates/daw-host/src/overlay.rs`)
- **Zero-present steady playback**: no unconditional polling timers; page-turn auto-follow only.
- **Cached panel isolation**: emit targeted `notify_*` invalidations (e.g. `notify_mixer`, `notify_arrangement`) rather than root refreshes so `DawShell` stays on `splice_cached`.
- **Zero-alloc paint/drag & 4K scaling**: reuse scratch buffers, never emit 1 GPUI `Quad` per pixel column across large viewports (use atlas-backed `RenderImage` tiles and call `window.drop_image` on eviction), anchor timeline previews to clip-local coordinates.
- **Out-of-process plugin scan**: keep `--scan-plugins` out-of-process, and never scan in the app when that fails; re-assert `install_ctrl_c_handler` after plugin ops.
- **Starting plugins**: go through `app/device_loads.rs`, so the device shows at once. Only plugins that macOS runs in another process may start off the main thread (`starts_in_background`): VST3 and JUCE plugins crash there.
- **Plugin windows** take their size from the plugin's view. After changing them, run `DAW_TEST_PLUGINS=all cargo test -p daw-host --test editor_windows`.

## UI Components (`crates/daw-ui`)
- **Reuse before building**: check `crates/daw-ui` (`TogglePill`, `HorizontalSlider`, `EditableReadout`, `SettingRow`, `TimeRuler`, `OverlayScrollbar`, `RegionHandles`, `ModalBackdrop` with `dialog_card`, the smaller pieces in `parts.rs` such as `panel_header` and `control_field`, the painters in `paint.rs`, …), `apps/daw/src/ui/widgets.rs`, then `gpui-kit` before writing a new control, so the same control looks and behaves the same everywhere.
- **Extend, don't fork**: if a component almost fits, add a builder option to it instead of a local copy. Move a control to `crates/daw-ui` once a second view needs it, keeping it free of app state.
- **One of each**: what does something at once is a `button`, or a `dialog_button` in a dialog (`button.rs`), with `.primary()`, `.danger()` or `.ghost()` if need be. What is on or off is a `TogglePill` in a panel and a `Switch` in the settings. Every menu is a `PopupMenu` of `gpui-kit`. A field that opens one to pick a value is a `Chooser`, wired up with `value_menu` in `widgets.rs`, which also hides the overlay while the menu is open.
- **Shared styling**: every colour, size, weight, opacity and icon is a value of the `Theme` in `crates/daw-ui/src/theme`. Read it with `let t = theme();` and `t.colors.accent`, `t.space.s8`, `t.mixer.strip_w`. A view or component has no literals of its own, which `daw_views_have_no_literal_styles` checks. Value text comes from `format_db` / `format_pan`.
- **Changing the look**: edit `theme/dark.rs`. To try another look next to it, add a `Theme` to `THEMES` (`Theme { colors: StudioPalette { accent: …, ..DARK.colors }, ..DARK }`) and start the app with `DAW_THEME=<name>`. A size that only one area has goes into the struct of that area in `theme/metrics.rs`; what several share goes into `theme/scale.rs`. The scales are short on purpose (five text sizes, six gaps, three radii, two line widths, three control heights): take the nearest step, never add one in between. Name a token by what it is for.
- **Outside of GPUI**: the native overlay in `daw-host` gets its looks as an `OverlayStyle`, and `gpui-kit` widgets get theirs from `apply_theme`: their sizes follow `text.body`, and their buttons and switches take the colours of ours. Track colours are saved in projects and stay in `daw-core`.

## Agent Control (`crates/daw-control`, `apps/daw/src/app/control`)
AI agents control the open project over MCP (`daw --mcp`). Read [docs/mcp.md](docs/mcp.md) before changing tools, agent edits, or plugin undo, and update it when behaviour changes.
