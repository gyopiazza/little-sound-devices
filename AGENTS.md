# AGENTS.md

Sonomori is a tempo-synced slice instrument plugin (CLAP, VST3, and standalone). Product behavior and build instructions are in [README.md](README.md).

## Commands

- Tests: `cargo test`
- Release standalone: `cargo build --release --bin sonomori`
- Profiling build (release optimization + line tables for `sample`): `cargo build --profile profiling --bin sonomori`
- Plugin bundles: `cargo nice-plug bundle sonomori --release`

## Performance Is Paramount

Performance is a hard product requirement, not an afterthought.

- **CPU budget (release standalone)**: **~2% CPU** while playing a sample, **~0% CPU** while stopped.
- **No quality compromises**: Custom knobs, bento panels, vector icons, playheads, and the level meter must stay inside this budget. Do not disable antialiasing, force backing scale to 1, or shrink the window to hit the numbers.
- **Measure before finishing**: Any change that can affect CPU, rendering, layout/widget rebuilds, event or poll loops, canvas batching, the Core Animation overlay, or the audio thread **must be measured on a release build** to verify there is no regression.

### Reference Baseline

Measured on release standalone (`target/release/sonomori`, 15 s steady-state window, organ drone sample):

- **Playing**: ~1.33% mean CPU (1 s buckets 1.03–1.86%), `present_hz = 0`, `overlay_hz = 8`.
- **Stopped (sample loaded)**: ~0.27% mean CPU (0.23–0.32%), `present_hz = 0`, `overlay_hz = 0`.

The ~0.27% idle floor is the standalone CoreAudio client plus an open window idling in kernel waits; a plugin inside a DAW host does not pay the standalone IO thread.

### How to Measure

1. **Always benchmark the release binary** (`target/release/sonomori`). Release uses `strip = "symbols"`, so switch to `--profile profiling` (or `SONOMORI_PROFILE_BUILD=profiling`) only when you need symbolicated `sample` stacks.
2. **Drive the app via environment variables** (`src/profile.rs`) — do not click Import manually:
   - `SONOMORI_LOAD=<path>` loads a sample at startup.
   - `SONOMORI_PLAY=1` starts audition once loaded.
   - `SONOMORI_READY=<path>` writes `ok` (or `fail`) when loading finishes.
   - `SONOMORI_STATS=<path>` rewrites `present_hz` and `overlay_hz` at most once per second.
3. **Certify CPU with `proc_pidinfo`, not `ps`**:
   - Read `pti_total_user` + `pti_total_system` via `proc_pidinfo` (struct size 96, user at offset 16, system at offset 24) and convert mach absolute-time ticks using `mach_timebase_info` on the machine you measure.
   - `ps` reports whole seconds and misses GPU semaphore waits, so it cannot certify the 2% / 0% budget.
   - `scripts/profile-iced.sh [wav] [seconds]` is handy for smoke checks, `phys_footprint`, `SONOMORI_STATS`, and `sample` stacks, but its CPU loop uses `ps` — use `proc_pidinfo` for authoritative CPU checks.
4. **Check frame rates**: During steady playback, `present_hz` must stay **0** and `overlay_hz` must stay **8**. Any non-zero `present_hz` during steady playback is a regression.

## Architecture & Boundaries

- **UI backend seam (`src/ui/seam.rs`)**: Code outside `src/ui/` — plus `src/ui/face.rs` — must not reference `iced` (enforced by unit test). Product UI code (`src/editor.rs`) talks only through the `Surface` trait in `src/ui/face.rs`. Backend selection lives in `src/ui/ui.rs` and `build.rs`.
- **Kit vs. Face**:
  - `src/ui/iced/kit/` holds reusable chrome widgets (knobs, buttons, panels, tokens, and Phosphor vector icons parsed once from embedded SVGs via `OnceLock` with no `resvg`/`tiny-skia`). Keep it decoupled from Sonomori parameters, `Surface`, and the scene batch.
  - `src/ui/iced/face/` maps `Surface` and parameter gestures onto `kit`, the batched canvas, and the Core Animation overlay.
- **Renderer & window**:
  - `nice-plug-iced` is built with `default-features = false` and `advanced`, `canvas`, `fira-sans`, `lazy`, `thread-pool`, `wgpu`. `tiny-skia` is intentionally omitted (the software renderer spikes CPU).
  - Use crates.io `iced_baseview` via `nice-plug-iced`; do not vendor or fork it back into the repo.
  - Window size is `960×660` logical (minimum `760×660`, see `src/lib.rs`) at native display scale with antialiasing enabled.

## Rendering & Core Animation Overlay (macOS)

A full retina `wgpu` present costs ~1 ms of CPU (8–10% at 60 Hz), so steady playback must **never** trigger a `wgpu` present.

- **Poll timer (`src/ui/iced/mod.rs`)**: Polls at `1/64` s (the `iced_baseview` default — slower intervals delay clicks and the first playback frame). `always_redraw` stays `false` so idle ticks skip the GPU present.
- **Single quad batch (`src/ui/iced/face/scene.rs`)**: Chrome, waveform, lanes, and meter share one instanced quad batch, with separate cached layers for static text, live text, and vector icons. Do not replace the quad batch with cached meshes or retained textures (both regressed performance).
- **Core Animation overlay (`src/ui/iced/face/overlay.rs`)**:
  - Live motion runs on sibling `CALayer`s above the Metal layer (`zPosition` 8) on the editor view. Do not move it to a child window (measured higher CPU).
  - `TICK = 1.0 / 8.0` (8 Hz) with preinstalled linear `CABasicAnimation` actions so the compositor glides smoothly between updates. Open a `CATransaction` only on the first real change in a tick — empty commits still walk the layer tree.
  - Slice playheads glide on `position` and snap on loop wrap. Pattern lanes step the lit cell (no traveling line).
  - The output meter bar glides `position` and `bounds` together (animating only one steps the left edge).
  - The dB readout is a cached `CGImage` on a plain layer, refreshed at most every 200 ms. Do not switch to a live `CATextLayer` (it re-typesets on every commit even when unchanged).
- **macOS layer gotchas**:
  - `layer.frame()` does not return the last frame sent; compare against stored slots.
  - Frames are in points (`rect()` snaps in points); never multiply by backing scale.
  - Cache the host `NSWindow` at attach; calling `view.window()` on ticks triggers KVO.
  - The overlay root sets `geometryFlipped` to `!parent.isGeometryFlipped()` (AppKit already flips the editor view's layer). Do not derive it from `view.isFlipped()` or manually flip Y.
  - In `src/ui/iced/face/motion.rs`, `Meter::draw` records bounds and skips drawing the live bar/readout while `overlay::ready()` is true. Non-macOS falls back to a 50 ms redraw (not expected to hit the 2% budget).

## Audio Thread

The audio callback (`process` in `src/lib.rs`) must stay allocation-free, lock-free, and quiet when idle:

- **Non-blocking state polling**: Persistent edits, excluded slices, and locked slices are polled via `try_lock()` and only rebuilt when their serial/key changes.
- **Idle fast path**: When `!playing && pending_preview.is_none() && !self.engine.any_active()`, zero the outputs, advance the output smoother once (`frames > 0`), decay the DC blocker, and return. Standalone host transport always reports playing, so `clock.running(audition)` is the authoritative flag (`audition` is an `AtomicBool`, not a parameter).
- **UI wake gating**: `ui_wake()` wakes the editor only when structural state (`UiView`) or the active/idle edge (`ui_hot`) changes — never on every audio block during a steady loop.
- **Block rendering (`src/engine.rs`)**: `samples_on_step` groups samples sharing a step and triggers once per group (release tails and previews still render per-sample). Steady output gain uses one `Smoother::next_step(frames)` call (asserts `frames > 0`).
- **Soft clip (`src/engine.rs`)**: `soft_clip` uses a Padé [7/6] approximant for `tanh(sample * 1.15)` (error `< 2e-4` on `[-6, 6]`, saturating to sign for `|x| >= 5`). Do not downgrade to a lower-order rational.
