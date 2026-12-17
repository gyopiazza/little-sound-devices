# AGENTS.md — DAW

The DAW is a desktop digital audio workstation in the `little-sound-devices` workspace, built with `gpui-kit` (`gpui-fast`), a lock-free CPAL/midir audio engine, and cross-format VST3/CLAP/AudioUnit hosting. Workspace-wide conventions and performance standards live in [../../AGENTS.md](../../AGENTS.md).

## Domain Vocabulary

Canonical DAW terminology lives in [GLOSSARY.md](GLOSSARY.md) (mapped from [../../GLOSSARY-MAP.md](../../GLOSSARY-MAP.md)). Read it to stay consistent with established names in code and UI, and use the `/domain-modeling` skill whenever introducing new domain concepts or modifying existing terminology in the DAW crates.

## Commands

Run from the workspace root:

- Run DAW (dev): `cargo run -p daw`
- Release build: `cargo build --release -p daw`
- Test DAW and its crates: `cargo test -p daw -p daw-core -p daw-engine -p daw-host -p daw-ui`
- Full workspace tests: `cargo test --workspace`
- Out-of-process plugin scanner (invoked automatically by `RackPluginHost`): `daw --scan-plugins` / `daw --scan-single <path>`
- Offline audio engine benchmark: `target/release/daw --bench-audio <song.daw> [--seconds 10]`
- macOS `proc_pidinfo` CPU, memory, and frame profiler (idle/playback/interactions): `python3 scripts/profile-daw.py --bin target/release/daw --song <song.daw> [--mode idle|playing] [--force-display] [--window-size WxH] [--bench-interaction scroll_arr|zoom_arr|drag_clip|scroll_mixer|piano_roll] [--bench-steps N] [--sample SECS]`
- Synthetic 64-track / 512-clip stress-song generator (`/tmp/daw-mega-stress/`): `python3 scripts/gen-stress-song.py`

## Driving the App (Agent Rules)

When launching, automating, or profiling the DAW desktop app, **always** pass both `DAW_NO_ACTIVATE=1` and `DAW_SILENT_OUTPUT=1` (e.g. `DAW_NO_ACTIVATE=1 DAW_SILENT_OUTPUT=1 target/release/daw ...`). `scripts/profile-daw.py` sets both by default:

- **Do not take OS focus (`DAW_NO_ACTIVATE=1`)**: `apps/daw/src/main.rs` skips `cx.activate(true)` whenever `DAW_NO_ACTIVATE` or `DAW_READY` is set. Never foreground the DAW window or send OS-level focus-stealing events (such as `osascript` activate or global clicks), so the user's concurrent keyboard/mouse actions are neither disrupted nor captured by the app.
- **Do not emit audible sound while keeping full processing active (`DAW_SILENT_OUTPUT=1`)**: `crates/daw-engine/src/backend.rs` runs the full `AudioGraph` callback (all tracks, routing, plugins, metering, and DSP) and then zeroes only the final hardware output buffer before returning to CoreAudio/CPAL. Never mute tracks or bypass plugins to silence output (which prunes DSP and invalidates CPU measurements), and never launch playback without `DAW_SILENT_OUTPUT=1` (or offline `--bench-audio`).

## Crate Architecture & Boundaries

The DAW spans five workspace crates with strict unidirectional boundaries:

- **`crates/daw-core`**: Pure domain model (`Project`, `Track`, `Clip`, `SharedNotes`, `UndoHistory`, `WaveformPyramid`, versioned `.daw` JSON `ProjectFile`, persistent `DawSettings`) and backend contracts (`AudioBackend`, `AudioProcessor`, `PluginHost`, `PluginInstance`, `EngineCommand` including incremental `SyncTrackClips`). Zero UI, OS, or audio-backend dependencies.
- **`crates/daw-engine`**: Lock-free real-time `AudioGraph`, lazy CPAL output/input streams (`CpalBackend`, optional `asio`/`jack` features), `midir` (`MidiRuntime`), Symphonia audio/MIDI loaders, and the UI-thread `AudioEngine` facade (falls back cleanly to offline/headless mode if no audio output device is available).
- **`crates/daw-host`**: Cross-format plugin host (`RackPluginHost`) supporting VST3 (`vst3-host`), CLAP (`clack-host`), and macOS AudioUnit (`truce-rack`), plus native plugin editor windows (`NativeEditorWindow`), out-of-process scanning, the macOS Core Animation compositor (`LiveOverlay` in `src/overlay.rs`), `SpacebarMonitor`, and `install_ctrl_c_handler`.
- **`crates/daw-ui`**: Reusable `gpui-kit` audio components and utilities (`TimelineViewport`, `PlayheadClock`, `PeakMeter`, `HorizontalSlider`, `VerticalFader`, `StudioPalette`, `midi_preview`, `waveform`, `theme` LRU text-shape caching, badges, plugin menus). Depends only on `daw-core` and `gpui-kit` — zero coupling to `DawApp`, `daw-engine`, or `daw-host`.
- **`apps/daw`**: Desktop binary (`src/main.rs`), global actions/menus/keybindings (`src/actions.rs`), cached outer shell + state coordinator (`DawShell`, `DawApp<H: PluginHost>` in `src/app.rs`, profiling hooks in `src/app/profile.rs`), and cached panel views (`src/ui/{arrangement,automation,clip_detail,devices,dialogs,mixer,settings,transport,widgets}.rs`).

**UI stack separation**: The DAW uses `gpui-kit` + `crates/daw-ui`, completely separate from the `nice-plug-iced` plugin UI stack in `crates/ui`. Never pull `iced` or `crates/ui` into the DAW crates, and keep OS/AppKit/Core Animation code inside `crates/daw-host` rather than `apps/daw`.

## Real-Time Audio Engine Invariants (`crates/daw-engine`)

The audio callback (`AudioGraph`) must remain strictly lock-free, allocation-free, and proportional to **active audio work** rather than total song size:

- **Lock-free communication**: UI commands flow through a bounded `rtrb` ring buffer (`EngineCommand`); transport state flows back via `SharedTransport` atomics, and metering via a pre-allocated `triple_buffer` (`MeterSnapshot`, pre-reserved to `MAX_TRACKS`/`MAX_RETURNS`).
- **Pre-allocated capacities & COW edits**: Track/return arrays, inline `DeviceChain` slots, and MIDI buffers use fixed bounds (`MAX_TRACKS = 128`, `MAX_RETURNS = 16`, `MAX_DEVICES_PER_TRACK = 64`, `MAX_MIDI_EVENTS = 512`) so edits and processing never allocate on the audio thread. Clip note lists use `SharedNotes` (`Arc` O(1) clone + COW mutation + `OnceLock` cached stats), and frequent clip/note drags push incremental `EngineCommand::SyncTrackClips` commands instead of cloning and re-syncing the whole project.
- **Deferred deallocation**: Heap-owning objects (`RetiredResource`: track states, vectors, boxed `AudioProcessor`s) must be sent back over `drop_tx` and dropped on the UI thread via `AudioEngine::drain_retired()`. Never drop heap allocations on the audio thread.
- **Lazy hardware I/O & zero-work idle**: Hardware audio input streams open lazily only when tracks actively arm or input-monitor (`reconcile_audio_inputs`). When stopped with no active live audition, decay tails, or input monitoring, the callback must take the fast zero-fill exit.
- **Topology precomputation & active-only processing**: Precompute routing taps and transitive solo sets when routing/solo state changes (never per audio block). Prune muted/silent tracks (while keeping post-FX monitoring or active synths fade-clean), lazily zero and skip idle return buses, advance gain/automation ramps analytically across blocks, and forward transport/BPM metadata to hosted plugins (e.g., VST3) only on change.
- **Branch-free hot loops & `O(log N)` event collection**: Split looped audio clip playback (`mix_audio_clips`) into contiguous source/output spans so inner sample loops avoid `%` modulo and per-sample boundary checks; collect MIDI clip events using binary search on time-sorted notes instead of scanning whole clips.
- **Resilient I/O**: Hardware audio input and external MIDI I/O communicate over dedicated `rtrb` ring buffers. Input device or MIDI port failures must degrade gracefully without blocking playback.

## Zero-Present Steady Playback & Compositor Overlay (`crates/daw-host/src/overlay.rs`)

A full-window Retina Metal present in GPUI dominates main-thread CPU regardless of how fast widget layout is. During steady playback, GPUI must not re-render or present frames (`present_hz = 0`, `overlay_hz ≈ 8` on macOS):

- **Hardware-composited live elements**: Dynamic playback visuals (arrangement and clip-detail playheads, digital time/bars-beats readouts, and stereo mixer meters) live on sibling macOS `CALayer`s inside `LiveOverlay`, updated on an 8 Hz `NSTimer` (`NSRunLoopCommonModes`) reading `SharedTransport` and `MeterSnapshot` directly. GPUI `on_next_frame` polling is fallback-only when the overlay is unavailable.
- **Layer caching & glyph atlases**: Cache every `CALayer`'s last-committed frame, visibility, color tag, and glyph index in Rust, opening a `CATransaction` only on real mutations. Render fixed-width time/bars digits via a pre-rasterized `CGImage` atlas rather than `CATextLayer` (which re-typesets every commit). Keep GPUI transport readout strings empty while their overlay digit slots are active so GPUI never paints behind the overlay.
- **Async play/stop handoff**: CoreAudio pops `EngineCommand::Play` asynchronously after the UI sends it, so `LiveOverlay::wake()` arms a short wake grace window (`wake_grace_until`) keeping the 8 Hz timer alive until `SharedTransport.is_playing` flips true (otherwise the immediate wake tick sees `is_playing == false` and cancels the timer).
- **Occlusion & scoped UI ticks**: Mark the overlay `occluded` when modal dialogs or floating dropdowns cover the workspace so `CALayer`s hide cleanly. Gate overlay-to-GPUI notifications (`needs_ui_tick`) strictly to states requiring GPUI scene updates (live recording previews, active external MIDI output, or Clip Detail playhead page turns).
- **Page-turn auto-follow**: `TimelineViewport::follow_x` keeps horizontal scroll stationary across the active page (`[scroll_x, scroll_x + 0.92 * view_w]`) while the overlay playhead glides across it, jumping once only on right-edge overflow or loop wrap. Continuous pixel-by-pixel centering forces GPUI to re-render and present at the overlay rate.

## Plugin Hosting & Platform Invariants (`crates/daw-host`)

- **Out-of-process scanning**: Plugin discovery spawns the `daw` executable in scanner mode (`--scan-plugins` / `--scan-single`) so unused third-party plugin binaries never `dlopen` into the main DAW process. VST3 bundle scanning reads `moduleinfo.json` without `dlopen` when present.
- **Main-thread native editors**: `NativeEditorWindow` wraps a macOS `NSWindow` (`setReleasedWhenClosed(false)`) and registers its pointer in thread-local `HOSTED_WINDOWS`. All editor window calls must execute on the main/UI thread.
- **Spacebar & signal hooks**:
  - `SpacebarMonitor` intercepts unmodified Spacebar `KeyDown` events *only* when a hosted plugin `NSWindow` is focused and its `firstResponder` is not a native text field (`NSText` / `NSTextView`), leaving the GPUI window untouched.
  - `install_ctrl_c_handler` installs an async-signal-safe `SIGINT`/`SIGTERM` handler (`_exit`) so terminal runs exit cleanly without hanging in AppKit/CoreAudio; keep it re-asserted after plugin operations that could alter signal handlers.
- **Note on `vst3-host`**: Root `Cargo.toml` currently patches `vst3-host` via `[patch.crates-io]` for iPlug2 bus activation and tempo fixes — keep that in mind when upgrading hosting dependencies.

## UI, GPUI (`gpui-fast`) Splicing & Interaction Rules (`apps/daw` & `crates/daw-ui`)

- **Cached panel isolation (`DawShell` rule)**: Split independent panels into `.cached(...)` sub-views (`TransportPanelView`, `ArrangementPanelView`, `ClipDetailPanelView`, `MixerPanelView`, `DevicesPanelView`) and emit targeted `notify_*` invalidations instead of root refreshes. Because cached panel views call `app.update(cx, ...)` during render, an *uncached* parent `DawApp` fails `gpui-fast`'s `splice_layout` write-generation check and falls back to full root renders on every other frame. Always keep `DawApp` mounted inside the stateless cached `DawShell` wrapper (`apps/daw/src/main.rs`) so GPUI stays on `splice_cached` (`full_renders` flat during continuous scroll/zoom/drag). Scope background completions (such as `rescan_plugins`) to `notify_devices` unless unloaded project devices actually instantiated.
- **0% UI CPU when stopped**: Never introduce unconditional background polling timers; when stopped and meters have decayed, `overlay_hz` and `present_hz` must both drop to `0`.
- **Viewport virtualization (`O(visible)`)**: Virtualize scrollable timelines and racks rather than building offscreen elements:
  - **Arrangement & Automation (`ui/arrangement.rs`, `ui/automation.rs`)**: Precompute `ArrRowSpec` cumulative Y offsets, binary-search the visible vertical range with top/bottom spacers, and horizontally cull clips (`paint_track_clips_in_canvas`) plus managed scrollbars instead of unconstrained flex lists.
  - **Mixer (`ui/mixer.rs`)**: Horizontally virtualize track strips using `mixer_strip_step_w()` and left/right spacer elements while keeping Return and Master strips pinned.
  - **Clip Detail & Piano Roll (`ui/clip_detail.rs`)**: Virtualize vertical pitch rows, avoid cloning `Clip` during render/paint, use binary search on sorted MIDI notes inside the visible time span, and paint selected borders in a pass proportional to selected count.
- **Single-canvas batching & direct hit-testing**: Batch dense repeating geometry (time rulers, track lanes, piano-roll grid/keys, `HorizontalSlider`, `VerticalFader`, `PeakMeter`, automation envelopes) into single `canvas(...)` elements with mathematical hit-testing (`ArrHoverZone`, `hit_test_piano_roll_note`, deterministic right-click resolution) rather than per-clip/per-note/per-tick interactive `div` hierarchies.
- **Bounded caches, GPU sprite-atlas tiles & scroll-stable previews**:
  - Use `shape_line_cached` / `paint_text_cached` (`crates/daw-ui/src/theme.rs`, bounded LRU) for canvas labels instead of shaping text or building styled `div` labels per frame.
  - **Never emit 1 GPUI `Quad` per pixel column across large/4K viewports**: 16+ visible audio tracks × 3000+ px emits 40k–55k SDF quads/frame, saturating `Scene` sorting and Metal shading. Rasterize dense repeating visuals (such as coarse/medium waveforms in `crates/daw-ui/src/waveform.rs`) into bounded GPU-atlas-backed `RenderImage` tiles (`WaveformImageCache`, `MAX_IMAGE_TILES` + `MAX_CACHED_TILES`) painted via `window.paint_image` (~256× fewer primitives, shared across looped repeats). Fill transparent BGRA straight-alpha pixels with foreground RGB (`[b, g, r, 0]`) so bilinear Metal filtering never creates dark halos, and always call `window.drop_image(...)` on eviction so `MetalAtlas` reclaims VRAM slots.
  - **Anchor timeline previews to clip-local coordinates, never viewport edges**: `paint_midi_clip_preview` (`crates/daw-ui/src/midi_preview.rs`) always renders real per-pitch horizontal note bars in absolute clip coordinates—never viewport-relative bins or vertical min/max pitch curtains (which shimmer on horizontal scroll)—bounding quad counts by merging sub-pixel gaps (`< 0.75 px`) per pitch row within a loop and across visible loop iterations.
- **Global actions & root drag capture**: Menu bar and shortcut actions (`src/actions.rs`, `src/main.rs`) dispatch through weak `Entity<DawApp>` handles without re-borrowing `Window`, guarded by `"!Input"` key context. Keep the window-level drag mouse-capture canvas mounted unconditionally at root (`DawApp::render`) so drags starting inside spliced cached panels keep receiving move/up events outside control bounds; render floating dropdowns/modals at root so they never clip.
- **Shared timeline & persistence conventions**: Arrangement, Piano Roll, and Audio Detail share `TimelineViewport`, `edge_autoscroll_velocity`, and `daw-ui` primitives; put new reusable GPUI audio controls in `crates/daw-ui`. Song files (`.daw` `ProjectFile`) and settings (`<config_dir>/daw/settings.json`, with legacy `sonomori-daw` read fallback) live in `crates/daw-core`. Default window size is `1360×840` (min `900×560`) in `StudioPalette::DARK`.

## Performance Profiling & Regression Checks

Any change touching rendering, caching, virtualization, overlay commits, poll loops, or the audio callback must be verified on `--release` via `proc_pidinfo` (`scripts/profile-daw.py`, never `ps`), waiting for startup plugin scan completion before sampling. Always test both default (`1360×840`) and large/4K (`--window-size 3360x1890`) windows, because per-pixel primitive counts that look fast at small sizes can bottleneck Metal scene sorting and shading on 4K displays. Watch for four primary regression signals:

- **`present_hz > 0` during steady playback**: Indicates GPUI is waking or dirtying panels every tick (e.g., broken overlay gate, continuous follow-scroll, un-occluded animations, or background task notifying root).
- **`overlay_hz > ~8.5` during steady playback**: Indicates GPUI panels are re-rendering and calling `overlay.sync_layout()` repeatedly alongside the 8 Hz timer.
- **`full_renders` climbing during `--bench-interaction`**: Indicates broken `splice_cached` isolation (parent `DawShell` / `DawApp` state reads/notifications leaking outside a single panel).
- **`phys_footprint` scaling with offscreen song length or uncached panel count**: Indicates lost viewport virtualization, unbounded caches, or eager offscreen GPUI element retention.
