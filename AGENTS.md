# AGENTS.md — Little Sound Devices

This is a Cargo workspace monorepo for CLAP/VST3/standalone audio plugins sharing a high-performance GUI crate (`crates/ui`).

See crate-specific instructions before editing:
- Shared UI runtime & widget kit: [crates/ui/AGENTS.md](crates/ui/AGENTS.md)
- Sonomori plugin: [apps/sonomori/AGENTS.md](apps/sonomori/AGENTS.md)
- DAW application & crates: [apps/daw/AGENTS.md](apps/daw/AGENTS.md)

## Commands

- All tests: `cargo test --workspace`
- Test UI crate only: `cargo test -p ui`
- Release standalone (example): `cargo build --release --bin sonomori`
- Profiling build (release optimization + line tables for `sample`): `cargo build --profile profiling --bin sonomori`
- Plugin bundles: `cargo nice-plug bundle <plugin> --release`

## Workspace Conventions

- **Centralized dependencies**: Pin shared crates (`nice-plug`, `nice-plug-iced`, `objc2-*`, etc.) in root `Cargo.toml` under `[workspace.dependencies]` so every plugin and `crates/ui` stay on a single version.
- **Reuse logic & pragmatic local crates**: Always reuse shared logic across views, components, and apps rather than duplicating it. When reusable logic naturally belongs across modules or apps, abstract it into an existing local crate (e.g., `crates/ui`, `crates/daw-core`, `crates/daw-ui`, `crates/daw-engine`) or a cohesive local crate — avoid over-fragmenting into tiny single-purpose crates.
- **No OS/AppKit code in apps**: macOS Core Animation compositing, `NSDraggingDestination` file drops, and standalone Spacebar key monitoring belong in `crates/ui/src/core/`, not duplicated into individual apps.
- **Keep `tiny-skia` and `resvg` out**: `nice-plug-iced` is built with `default-features = false` and `wgpu` only. Never re-enable `tiny-skia` or add `resvg` (software rasterization spikes CPU on retina displays).

## Performance Is Paramount

Performance is a hard product requirement across every plugin in this workspace:

- **CPU budget (release standalone)**: **~2% CPU** while playing, **~0% CPU** while stopped (the ~0.3% idle floor is the standalone CoreAudio client + open window kernel wait).
- **No quality compromises**: Custom knobs, panels, vector icons, playheads, and meters must stay inside this budget at native display scale with antialiasing enabled.
- **Zero-present steady playback**: During steady playback, `present_hz` must stay **0** and `overlay_hz` must stay **8** on macOS. Any non-zero `present_hz` during steady playback is a regression.
- **Measure before finishing**: Any change that can affect CPU, rendering, layout/widget rebuilds, event or poll loops, canvas batching, the Core Animation overlay, or an audio thread **must be measured on a release build** using `proc_pidinfo` (not `ps`):
  - Read `pti_total_user` + `pti_total_system` via `proc_pidinfo` (`PROC_PIDTASKINFO = 4`, struct size 96, user at offset 16, system at offset 24) and convert mach absolute-time ticks with `mach_timebase_info`.
  - `ps` reports whole seconds and misses GPU semaphore waits, so it cannot certify the 2% / 0% budget.
