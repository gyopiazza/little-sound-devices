# AGENTS.md — DAW

The DAW is a desktop digital audio workstation in the `little-sound-devices` workspace, built with `gpui-kit` (`gpui-fast`), a lock-free CPAL/midir audio engine, and cross-format VST3/CLAP/AudioUnit hosting. Workspace-wide conventions and performance standards live in [../../AGENTS.md](../../AGENTS.md).

## Commands

Run from the workspace root:

- Run DAW (dev): `cargo run -p daw`
- Release build: `cargo build --release -p daw`
- Test DAW and its crates: `cargo test -p daw -p daw-core -p daw-engine -p daw-host -p daw-ui`
- Full workspace tests: `cargo test --workspace`
- Out-of-process plugin scanner (invoked automatically by `RackPluginHost`): `daw --scan-plugins` / `daw --scan-single <path>`

## Crate Architecture & Boundaries

The DAW spans five workspace crates with strict unidirectional boundaries:

- **`crates/daw-core`**: Pure domain model (`Project`, `Track`, `Clip`, `UndoHistory`, `WaveformPyramid`, versioned `.daw` JSON `ProjectFile`, persistent `DawSettings`) and backend contracts (`AudioBackend`, `AudioProcessor`, `PluginHost`, `PluginInstance`, `EngineCommand`). Zero UI, OS, or audio-backend dependencies.
- **`crates/daw-engine`**: Lock-free real-time `AudioGraph`, CPAL output/input streams (`CpalBackend`, optional `asio`/`jack` features), `midir` (`MidiRuntime`), Symphonia audio/MIDI loaders, and the UI-thread `AudioEngine` facade (falls back cleanly to offline/headless mode if no audio output device is available).
- **`crates/daw-host`**: Cross-format plugin host (`RackPluginHost`) supporting VST3 (`vst3-host`), CLAP (`clack-host`), and macOS AudioUnit (`truce-rack`), plus native plugin editor windows (`NativeEditorWindow`), out-of-process scanning, `SpacebarMonitor`, and `install_ctrl_c_handler`.
- **`crates/daw-ui`**: Reusable `gpui-kit` audio components and utilities (`TimelineViewport`, `PlayheadClock`, `PeakMeter`, `HorizontalSlider`, `VerticalFader`, `StudioPalette`, waveform painting, badges, plugin menus). Depends only on `daw-core` and `gpui-kit` — zero coupling to `DawApp`, `daw-engine`, or `daw-host`.
- **`apps/daw`**: Desktop binary (`src/main.rs`), global actions/menus/keybindings (`src/actions.rs`), root `DawApp<H: PluginHost>` state coordinator (`src/app.rs`), and panel views (`src/ui/{arrangement,clip_detail,devices,dialogs,mixer,settings,transport,widgets}.rs`).

**UI stack separation**: The DAW uses `gpui-kit` + `crates/daw-ui`, completely separate from the `nice-plug-iced` plugin UI stack in `crates/ui`. Never pull `iced` or `crates/ui` into the DAW crates, and keep OS/AppKit hosting code inside `crates/daw-host` rather than `apps/daw`.

## Real-Time Audio Engine Invariants (`crates/daw-engine`)

The audio callback (`AudioGraph`) must remain strictly lock-free and allocation-free:

- **Lock-free communication**: UI commands flow through a bounded `rtrb` ring buffer (`EngineCommand`); transport state flows back via `SharedTransport` atomics, and metering via a pre-allocated `triple_buffer` (`MeterSnapshot`, pre-reserved to `MAX_TRACKS`/`MAX_RETURNS`).
- **Pre-allocated capacities**: Track/return arrays, inline `DeviceChain` slots, and MIDI buffers use fixed bounds (`MAX_TRACKS = 128`, `MAX_RETURNS = 16`, `MAX_DEVICES_PER_TRACK = 16`, `MAX_MIDI_EVENTS = 512`) so edits and processing never allocate on the audio thread.
- **Deferred deallocation**: Heap-owning objects (`RetiredResource`: track states, vectors, boxed `AudioProcessor`s) must be sent back over `drop_tx` and dropped on the UI thread via `AudioEngine::drain_retired()`. Never drop heap allocations on the audio thread.
- **Resilient I/O**: Hardware audio input and external MIDI I/O communicate over dedicated `rtrb` ring buffers. Input device or MIDI port failures must degrade gracefully without blocking playback.

## Plugin Hosting & Platform Invariants (`crates/daw-host`)

- **Out-of-process scanning**: Plugin discovery spawns the `daw` executable in scanner mode (`--scan-plugins` / `--scan-single`) so unused third-party plugin binaries never `dlopen` into the main DAW process. VST3 bundle scanning reads `moduleinfo.json` without `dlopen` when present.
- **Main-thread native editors**: `NativeEditorWindow` wraps a macOS `NSWindow` (`setReleasedWhenClosed(false)`) and registers its pointer in thread-local `HOSTED_WINDOWS`. All editor window calls must execute on the main/UI thread.
- **Spacebar & signal hooks**:
  - `SpacebarMonitor` intercepts unmodified Spacebar `KeyDown` events *only* when a hosted plugin `NSWindow` is focused and its `firstResponder` is not a native text field (`NSText` / `NSTextView`), leaving the GPUI window untouched.
  - `install_ctrl_c_handler` installs an async-signal-safe `SIGINT`/`SIGTERM` handler (`_exit`) so terminal runs exit cleanly without hanging in AppKit/CoreAudio; keep it re-asserted after plugin operations that could alter signal handlers.
- **Note on `vst3-host`**: Root `Cargo.toml` currently patches `vst3-host` via `[patch.crates-io]` for iPlug2 bus activation and tempo fixes — keep that in mind when upgrading hosting dependencies.

## UI, Performance & Interaction Rules (`apps/daw` & `crates/daw-ui`)

- **0% idle CPU when stopped**: Do not introduce unconditional background polling timers. During playback, `DawApp` drives UI updates via vsync-locked `window.on_next_frame` callbacks throttled to ~60 FPS (`>= 14 ms` between frames on 120 Hz displays) and interpolates smooth playhead motion with `PlayheadClock`. When stopped, no animation frames are scheduled.
- **Global actions without re-borrowing `Window`**: Menu bar and shortcut actions (`src/main.rs`, `src/actions.rs`) dispatch through `cx.on_action` on a weak `Entity<DawApp>` handle so handlers never re-borrow `Window` during key dispatch. Guard editing and transport shortcuts with the `"!Input"` key context so in-place track rename and text fields work normally.
- **Root-level drag capture & overlays**: Active pointer drags (`DragState`) mount a window-level mouse event canvas at the root so faders, scrubbing, clip dragging, and marquee selection stay smooth outside control bounds. Render floating menus (e.g., mixer routing dropdowns) at the root so they never clip.
- **Shared timeline & widget reuse**: Arrangement, Piano Roll, and Audio Detail views must share `TimelineViewport`, `edge_autoscroll_velocity`, and `daw-ui` primitives for consistent zoom, scroll, and pan behavior. Put new reusable GPUI audio controls in `crates/daw-ui`.
- **Persistence & window defaults**: `.daw` songs (`ProjectFile`, versioned JSON with base64 plugin state blobs) and `DawSettings` (`<config_dir>/daw/settings.json`, with legacy `sonomori-daw` read fallback) live in `crates/daw-core`. Default window size is `1360×840` (min `900×560`) in dark mode (`StudioPalette::DARK`).
