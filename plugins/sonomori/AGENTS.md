# AGENTS.md — Sonomori

Sonomori is a tempo-synced slice instrument plugin (CLAP, VST3, and standalone) in the `little-sound-devices` workspace. Product behavior and build instructions are in [README.md](README.md). Shared workspace and UI runtime rules live in [../../AGENTS.md](../../AGENTS.md) and [../../crates/ui/AGENTS.md](../../crates/ui/AGENTS.md).

## Commands

Run from the workspace root:

- Tests: `cargo test -p sonomori` (or `cargo test --workspace`)
- Release standalone: `cargo build --release --bin sonomori`
- Profiling build (release optimization + line tables for `sample`): `cargo build --profile profiling --bin sonomori`
- Plugin bundles: `cargo nice-plug bundle sonomori --release`

## Performance Baseline & Measurement

- **CPU budget (release standalone)**: **~2% CPU** while playing a sample, **~0% CPU** while stopped.
- **Reference baseline** (`target/release/sonomori`, steady-state window, organ drone sample):
  - **Playing**: ~1.33–1.67% mean CPU, `present_hz = 0`, `overlay_hz = 8`.
  - **Stopped (sample loaded)**: ~0.27–0.33% mean CPU, `present_hz = 0`, `overlay_hz = 0`.
- **Drive the app via environment variables** (`src/profile.rs`) — do not click Import manually:
  - `SONOMORI_LOAD=<path>` loads a sample at startup.
  - `SONOMORI_PLAY=1` starts audition once loaded (unset for stopped measurements).
  - `SONOMORI_READY=<path>` writes `ok` (or `fail`) when loading finishes.
  - `SONOMORI_STATS=<path>` rewrites `present_hz` and `overlay_hz` at most once per second.
- **Certify CPU with `proc_pidinfo`, not `ps`** (see [../../AGENTS.md](../../AGENTS.md)). `scripts/profile-iced.sh [wav] [seconds]` is handy for smoke checks, `phys_footprint`, `SONOMORI_STATS`, and `sample` stacks.

## Architecture & Boundaries

- **UI backend seam (`src/ui/seam.rs`)**: Code outside `src/ui/` — plus `src/ui/face.rs` — must not reference `iced` (enforced by unit test). Product UI code (`src/editor.rs`) talks only through the `Surface` trait in `src/ui/face.rs`. Backend selection lives in `src/ui/ui.rs` and `build.rs`.
- **Shared `ui` crate vs. Sonomori face**:
  - Reusable chrome widgets, tokens/themes, `SceneRoot`, `OverlayHost`, macOS file drop, standalone Spacebar monitor, SVG path parser, and parameter gesture helpers live in `crates/ui` (`ui::core` and `ui::kit`). Do not duplicate them back into `plugins/sonomori`.
  - `src/ui/iced/face/` maps Sonomori's `Surface` onto `ui::kit` and `ui::core`, defines Sonomori's SVG icon table (`icons.rs`), and wires `SonomoriOverlay` (`OverlaySource` in `motion.rs`) to `Shared` atomics.
- **Window**: `960×660` logical (minimum `760×660`, see `src/lib.rs`) at native display scale with antialiasing enabled.

## Audio Thread

The audio callback (`process` in `src/lib.rs`) must stay allocation-free, lock-free, and quiet when idle:

- **Non-blocking state polling**: Persistent edits, excluded slices, and locked slices are polled via `try_lock()` and only rebuilt when their serial/key changes.
- **Idle fast path**: When `!playing && pending_preview.is_none() && !self.engine.any_active()`, zero the outputs, advance the output smoother once (`frames > 0`), decay the DC blocker, and return. Standalone host transport always reports playing, so `clock.running(audition)` is the authoritative flag (`audition` is an `AtomicBool`, not a parameter).
- **UI wake gating**: `ui_wake()` wakes the editor only when structural state (`UiView`) or the active/idle edge (`ui_hot`) changes — never on every audio block during a steady loop.
- **Block rendering (`src/engine.rs`)**: `samples_on_step` groups samples sharing a step and triggers once per group (release tails and previews still render per-sample). Steady output gain uses one `Smoother::next_step(frames)` call (asserts `frames > 0`).
- **Soft clip (`src/engine.rs`)**: `soft_clip` uses a Padé [7/6] approximant for `tanh(sample * 1.15)` (error `< 2e-4` on `[-6, 6]`, saturating to sign for `|x| >= 5`). Do not downgrade to a lower-order rational.
