# AGENTS.md — DAW

Desktop DAW (`crates/daw-{core,engine,host,ui}`, `apps/daw`).

## Domain Vocabulary
Use the terms in [GLOSSARY.md](GLOSSARY.md) for names in code and UI text. A change that adds, renames or removes a user-facing concept must update it in the same commit: one or two sentences on what it is, no implementation details, and rejected synonyms under `_Avoid_`.

## Code Layout
`app.rs` holds the state of `DawApp`, its constructor and the root view. Its methods live by topic in `app/*.rs` (`transport`, `clips`, `notes`, `recording`, `gestures`, …): add a method to the topic it belongs to, not to `app.rs`.

- **Commands**: `actions.rs` declares each command once, with its shortcuts (`secondary` is Cmd or Ctrl) and what it does. Menu bar and command palette refer to it. macOS runs the menu item of any shortcut the window leaves alone, whatever its context: the root claims those that are off while typing (`is_shortcut_off_while_typing`).
- **Dragging**: `app/gestures.rs` passes the mouse on to one method per gesture in `app/gestures/*.rs`. `gestures/cursor.rs` says which mouse cursor each drag keeps and keeps everything else from being hovered, so views only set the cursor for hovering, and what is dragged shows it with `.active(…)`. A press on a track header or strip drags the track (`gestures/tracks.rs`), so controls in them go in `track_controls`, unless they stop the press themselves.
- **Clip Detail** may show several MIDI clips on one time axis, so its beats are not content beats of the active clip: convert with `detail_timeline` and `detail_offset` (`edited_clips.rs`), snap with `snap_detail_beat`, and go through `editable_clips` for what an edit of notes may change. Clips that stay shown hold their place by themselves (`settle_detail_view`); only what the user clicks to see it is scrolled to (`choose_clip`). The bars of several clips are in `clip_bars.rs`; commands about clips take them from `clips_to_edit` or `clip_selection`, which know about selected bars. Set the active panel with `activate_panel` only: when the Clip Detail is left, it deselects what only that shows (notes, bars, a warp marker), as commands are then about the clips selected in the Arrangement.
- **Devices Panel**: a click in it makes commands about its selected device (`select_device`), or about nothing without one, so that a second Delete never reaches the clips or track behind it. `activate_panel` ends that. What selects clips without it, such as pasting, calls `leave_devices`. The panel is not in the resizable group of the others: its height is a number of rows in the settings (`device_rows`), which its own edge changes.
- **Controls on device cards** (`app/device_controls.rs`): asking a plugin for parameters can hold up its audio, so cards draw from `control_values`, and what changes a plugin calls `forget_control_values`. Get texts with `parameter_texts`, all at once. A drag sends `SetDeviceParameter` to the audio thread, and `show_parameter` to the plugin window if it is open; only its end sets the plugin itself and makes the undo step (`record_param_changes`). During playback, automated knobs and faders are drawn by the overlay (`overlay/macos/automated.rs`) and glide with the playhead; `settle_automated_controls` takes over where it stops. Toggles and menus are switched by the view. Open windows get `show_automation`.
- **Engine**: `graph.rs` runs a block, `graph/render.rs` renders one track, and `graph/mix.rs` sums tracks and returns into the output; devices, buses, clips and commands are in `graph/*.rs`. A track reads from the tracks before it and writes only to its own buffers, so that tracks can render at the same time.
- **Order of tracks**: the engine keeps its tracks in the order of their IDs, so moving a track changes nothing that plays. Never tell it a track by its place in the project. In the app, what stores a place instead of an ID must be looked after in `DawApp::move_track`.
- **MPE**: on tracks with `routing.mpe`, `graph/mpe.rs` gives each clip note a channel and sends its expression; all others play as if it did not exist, and get only the notes of those that feed them. What moves or cuts notes must keep their expression in place: change them through `MidiNote::set_start` and `stretch_to`, and build new ones from the old with `..note.clone()`. When MIDI buffers are full, expression gives way to notes (`MidiEventKind::is_expression`).
- **Audio threads**: `rebuild_routing_plan` stores which tracks and returns wait for which, `graph/schedule.rs` decides per block whether several threads are worth it, and `workers.rs` runs them (real-time priority and workgroup in `realtime/`). Whatever a task reads from another one needs a link in that plan. `DAW_AUDIO_THREADS=1` renders everything on the audio callback.
- **Engine changes must not change the sound**: compare the output with that of the previous version, bit for bit, as described in `graph/tests/random_projects.rs`, also with several threads. After changes to what tracks share, run the engine tests with ThreadSanitizer: `RUSTC_BOOTSTRAP=1 RUSTFLAGS="-Zsanitizer=thread -Cunsafe-allow-abi-mismatch=sanitizer" cargo test -p daw-engine --release --lib --target aarch64-apple-darwin --target-dir target/tsan`.
- **Meters**: `graph/meter.rs` measures every block and decides how levels rise, hold and fall; `daw-core/src/meter.rs` has the scale. Devices are only measured on the track that `WatchDevices` names, the selected one. The same devices leave their latest samples in `Scopes` (`daw-core/src/scope.rs`), which the overlay reads without a lock. What draws them only draws them, so that no peak is lost between two frames.
- **Overlay**: what it draws is in `overlay/macos/*.rs`, a type each for playheads, readouts, automated controls, meters and scopes. What is known in advance glides from one 8 Hz tick to the next. What shows the sound as it is now, such as a meter, is a `LiveView` (`live.rs`): all of them share one 60 Hz clock and one commit, so never add a timer for one. Change layers only through `Layer` and `Commit`, so that an update that changes nothing costs nothing.

## Launching & Profiling (Mandatory)
- Always pass `DAW_NO_ACTIVATE=1 DAW_SILENT_OUTPUT=1` when launching or profiling `daw` (`scripts/profile-daw.py` sets both). Never steal OS focus or mute/bypass tracks to silence audio (invalidates CPU measurements).
- Verify rendering/caching/audio changes on `--release` via `scripts/profile-daw.py` at both default (`1360x930`) and 4K (`--window-size 3360x1890`) windows: `present_hz = 0`, `overlay_hz ≈ 8`, flat `full_renders`. The live clock (60 Hz) only shows in `overlay_commits_hz`, and only while something moves. `--bench-audio --live --device-work 80 --threads 6` measures just the engine, on the output device.

## Saving
- Clips refer to audio by `AudioFileId`; `Project::audio_files` says where each file is. It is not subject to undo, and files that moved are found again by `app/missing_audio.rs`. So keep IDs, not paths, and use `audio_files.add` for a file that is new to the project. What finds or moves files is not an undo step: count it in `located_audio.changes`, so that it is saved.
- Audio of the project itself is in `Media/` beside the project file and is copied along by Save As; all other files stay where they are. Edits may create audio in memory that `audio_files` does not list. `app/audio_files.rs` gives it a file when the project is saved, so never write files from an edit.
- Takes go to disk while they are recorded: `daw-engine/src/recorder.rs` empties the ring buffer of the audio thread on a thread of its own. The UI only looks at the progress, so nothing it does may be needed to keep a take.
- Making audio from clips takes their rendered audio, which may be on its way: wait as `join_selection` does. Everything else keeps `source` and the settings.
- `app/saving.rs` saves in the background: the UI thread only collects plugin settings, one plugin at a time, and a copy of the project, which shares its audio. Whatever changes meanwhile stays unsaved. Keep file access out of the UI thread, also for new kinds of files.
- VST3 plugins and Audio Units cannot play while they are asked for their settings. During playback a save reuses the last known settings; call `plugin_settings_may_change` wherever something can change them.
- Warped, pitched and resampled clips play a render made in the background (`daw-engine/src/render.rs`). Renders are told apart by the ID and version of the audio file and the settings, and those that stay in use are kept in the cache folder of the system (`render_files.rs`), never in the project. After changing how a clip renders, bump `RENDER_VERSION`, or old renders are played.
- What only changes the view is not an undo step and does not count as unsaved, but is saved along: of a track in `Project`, which lanes the Piano Roll shows in `ProjectFile::midi_lanes`.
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

## Design
Read [DESIGN.md](DESIGN.md) before changing anything that is seen: colours, sizes and spacing (a control at the end of a bar has [even insets](DESIGN.md#even-insets), and what sits in a rounded corner a [smaller radius](DESIGN.md#nested-corners)), which component to take, the theme, and how UI text is written. A change to how the app looks in general must update it in the same commit.

## Agent Control (`crates/daw-control`, `apps/daw/src/app/control`)
AI agents control the open project over MCP (`daw --mcp`). Read [docs/mcp.md](docs/mcp.md) before changing tools, agent edits, or plugin undo, and update it when behaviour changes.
