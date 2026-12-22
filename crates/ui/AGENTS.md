# AGENTS.md — `crates/ui`

Shared `iced` (`wgpu`) runtime (`ui::core`) and 3-tier widget kit (`ui::kit`).

## macOS Core Animation Gotchas (`src/core/overlay.rs`)
- `layer.frame()` does not return the last frame sent — compare against stored `Option<CGRect>`.
- Frames are in points; never multiply by backing scale.
- Cache host `NSWindow` at attach (`view.window()` on ticks triggers KVO).
- Set overlay `geometryFlipped = !parent.isGeometryFlipped()` (do not derive from `view.isFlipped()`).
- Keep `OverlaySource::tick` allocation-free and open `CATransaction` only on real mutations.

## Adding New `ui::kit` Controls
- Keep kit controls generic (app-specific visualizations stay in `apps/<plugin>/`).
- Integrate across all 3 tiers (`Tokens` metrics/factory, `Copy` `.style(...)`, `fn`-pointer `.painter(...)` + `Skin`) and add interactive demos + tests to `apps/storybook`.
