# AGENTS.md — Little Sound Devices

Cargo workspace for CLAP/VST3/standalone audio plugins (`crates/ui`, `apps/sonomori`, `apps/arpeggiator`, and `apps/mpe-synth`, a bare CLAP synth for hearing MPE) and a GPUI desktop DAW (`crates/daw-*`, `apps/daw`, controllable by AI agents over MCP). Crate-specific notes: [crates/ui/AGENTS.md](crates/ui/AGENTS.md), [apps/sonomori/AGENTS.md](apps/sonomori/AGENTS.md), [apps/daw/AGENTS.md](apps/daw/AGENTS.md).

## Commands
- `cargo test --workspace` (includes architecture, dependency, `Copy`, and RT size invariant tests)
- `cargo build --release --bin sonomori` / `cargo build --release -p daw`
- `cargo nice-plug bundle <plugin> --release`

## Judgment & Performance Budget
- **Reuse before duplicating**: put shared plugin UI in `crates/ui` and shared DAW logic/UI in `crates/daw-*` without over-fragmenting into tiny crates.
- **CPU budget (release)**: ~2% playing, ~0% stopped; `present_hz = 0`, `overlay_hz = 8` on macOS during steady playback. Moving mixer meters add up to ~1% (60 Hz).
- **Measurement**: verify rendering/audio/poll changes on `--release` via `proc_pidinfo` (`scripts/profile-daw.py`, `scripts/profile-cpu.py`), never `ps`.
