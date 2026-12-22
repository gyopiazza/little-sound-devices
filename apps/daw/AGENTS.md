# AGENTS.md — DAW

Desktop DAW (`crates/daw-{core,engine,host,ui}`, `apps/daw`).

## Launching & Profiling (Mandatory)
- Always pass `DAW_NO_ACTIVATE=1 DAW_SILENT_OUTPUT=1` when launching or profiling `daw` (`scripts/profile-daw.py` sets both). Never steal OS focus or mute/bypass tracks to silence audio (invalidates CPU measurements).
- Verify rendering/caching/audio changes on `--release` via `scripts/profile-daw.py` at both default (`1360x840`) and 4K (`--window-size 3360x1890`) windows: `present_hz = 0`, `overlay_hz ≈ 8`, flat `full_renders`.

## Real-Time Audio Thread (`crates/daw-engine`)
- Strictly lock-free, allocation-free, and proportional to active audio work.
- Never drop heap allocations on the audio thread — send replaced heap objects back over `drop_tx` (`RetiredResource`) for UI-thread cleanup.
- Call `processor.prepare(...)` on the UI thread before `EngineCommand::InsertDevice`.
- Keep hot loops branch-free, use bulk `rtrb` chunk ops, and precompute routing/solo topology on state change only.

## GPUI (`gpui-fast`) & Overlay (`crates/daw-host/src/overlay.rs`)
- **Zero-present steady playback**: no unconditional polling timers; page-turn auto-follow only.
- **Cached panel isolation**: emit targeted `notify_*` invalidations (e.g. `notify_mixer`, `notify_arrangement`) rather than root refreshes so `DawShell` stays on `splice_cached`.
- **Zero-alloc paint/drag & 4K scaling**: reuse scratch buffers, never emit 1 GPUI `Quad` per pixel column across large viewports (use atlas-backed `RenderImage` tiles and call `window.drop_image` on eviction), anchor timeline previews to clip-local coordinates.
- **Out-of-process plugin scan**: keep `--scan-plugins` / `--scan-single` out-of-process; re-assert `install_ctrl_c_handler` after plugin ops.

## Agent Control (`crates/daw-control`, `apps/daw/src/app/control`)
- Path of a call: agent ⇄ stdio ⇄ `daw --mcp` ⇄ local socket ⇄ running app. Off by default (Settings > General); connect a client with command `daw`, argument `--mcp`.
- **Adding a tool**: arguments plus one entry in the `tools!` table (`daw-control/src/tools.rs`), then a match arm in `run_command`. Doc comments on arguments are sent to the agent: every session pays for them.
- **Editing the project**: always through `edit_project`, which makes the call atomic and one undo step. Return new ids and final values only.
- **Bounded answers**: caps live in `limits.rs`; lists report a total and where to continue. Never return all parameters of a plugin.
- **Plugin changes**: the plugin window's own undo (`DeviceHistory`) is separate from project undo. Parameters set by the DAW must go through `plugin_changed_by_daw` so they are not mistaken for user gestures.
- Unix sockets only: `src/unsupported` stands in elsewhere.
