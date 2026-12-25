# AGENTS.md — Sonomori

Tempo-synced slice instrument plugin.

## Profiling & Audio Judgment Rules
- **Baseline (`target/release/sonomori`)**: ~2.3–3% CPU playing, of which ~1% is the live meter (`present_hz = 0`, `overlay_hz = 8`); ~0.3% stopped (`overlay_hz = 0`). The meter runs on the overlay's live clock (60 Hz), which `overlay_hz` leaves out.
- **Automate via env vars** (`src/profile.rs`), not manual clicks: `SONOMORI_LOAD`, `SONOMORI_PLAY=1`, `SONOMORI_READY`, `SONOMORI_STATS`.
- **Audio callback (`process`)**: allocation-free, lock-free (`try_lock()` only), wake UI only on structural or active/idle edge changes, keep `soft_clip` at Padé [7/6].
