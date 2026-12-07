# AGENTS.md — `crates/ui`

`crates/ui` is the shared GUI runtime (`ui::core`) and 3-tier themeable widget kit (`ui::kit`) used by every plugin in the workspace. See [README.md](README.md) for the public API and [../../AGENTS.md](../../AGENTS.md) for workspace-wide performance rules.

## Commands

- Test `ui` crate: `cargo test -p ui`
- Full workspace test + release verification: `cargo test --workspace && cargo build --release --bin sonomori`

## Boundaries

- **Zero plugin coupling**: `crates/ui` must never import or assume any specific plugin's parameters, audio state, icon catalog, or layout.
- **Re-exports**: `crates/ui` re-exports `nice_plug` and `nice_plug_iced` so plugins stay on one matching version.
- **No software rasterizers**: Never add `resvg` or enable `tiny-skia`. SVG icons (`core/icon.rs`) parse `<path d="...">` once via `OnceLock` and paint as `canvas::Path`.
- **Keep `iced::Theme` as the widget theme parameter**: `kit::Tokens` is a `Copy` token struct stored on kit widgets (not replacing `iced::Theme`), so kit widgets compose seamlessly with `iced::widget::{column, row, container, lazy}` and `nice_plug_iced::application`.

## Rendering & Core Animation Invariants (macOS)

A full retina `wgpu` present costs ~1 ms of CPU (8–10% at 60 Hz), so steady playback must **never** trigger a `wgpu` present (`present_hz = 0`, `overlay_hz = 8`).

- **Poll timer (`src/core/shell.rs`)**: Polls at `1/64` s (`iced_baseview` default — slower intervals delay clicks and the first playback frame). `always_redraw` stays `false` so idle ticks skip the GPU present.
- **Single quad batch (`src/core/scene.rs`)**: Custom displays share one instanced quad batch, with separate hash-cached layers for static text, live text, and vector icons. Do not replace the quad batch with cached meshes or retained textures (both regressed performance).
- **Core Animation overlay (`src/core/overlay.rs`)**:
  - Live motion runs on sibling `CALayer`s above the Metal layer (`zPosition = 8.0`) on the editor view. Do not move it to a child window (measured higher CPU).
  - `TICK = 1.0 / 8.0` (8 Hz) with preinstalled linear `CABasicAnimation` actions so the compositor glides smoothly between updates. Open a `CATransaction` only on the first real change in a tick — empty commits still walk the layer tree.
  - `OverlaySource::tick(&mut self, ctx: &mut OverlayTick<'_>)` must stay allocation-free during steady playback.
  - Gliding lines animate `position` and snap on wrap (`snap = true`). Stepped cells swap bounds immediately. Animated bars glide `position` and `bounds` together (animating only one steps the left edge).
  - Readout labels render into a cached `CGImage` on a plain layer, refreshed at most every 200 ms. Do not switch to a live `CATextLayer` (it re-typesets on every commit even when unchanged).
- **macOS layer gotchas**:
  - `layer.frame()` does not return the last frame sent; always compare against stored `Option<CGRect>` slots.
  - Frames are in points (`rect()` snaps in points); never multiply by backing scale.
  - Cache the host `NSWindow` at attach; calling `view.window()` on ticks triggers KVO.
  - The overlay root sets `geometryFlipped` to `!parent.isGeometryFlipped()` (AppKit already flips the editor view's layer). Do not derive it from `view.isFlipped()` or manually flip Y.
- **Opt-in AppKit helpers (`src/core/drop.rs`, `src/core/keys.rs`)**:
  - Must remain opt-in and event-driven so plugins that do not attach them pay zero cost, and plugins that do attach them pay 0% steady-state CPU.

## Widget Kit Performance Rules (`src/kit/`)

- `Tokens` and all widget `Style` structs must remain small and `Copy` (zero heap allocation per `view()`/`draw()`).
- `Button`, `Knob`, and `Fader` cache geometry in `canvas::Cache` keyed on visual state + resolved `Style` + painter pointer so idle/hover frames without visual changes do not re-tessellate.
- Tier 3 painters (`ButtonPainterFn`, `KnobPainterFn`, `FaderPainterFn`) are `fn` pointers (`Copy`, `PartialEq`) so they participate cleanly in cache keys without trait-object allocations.

## Adding New Components

- **Generic and reusable by default**: New reusable UI components belong in `crates/ui/src/kit/` and must be generic and cleanly abstracted so any plugin or app in the workspace can adopt them without plugin-specific assumptions (no hardcoded plugin parameters, domain labels, or fixed app layouts).
- **Complete 3-tier abstraction**: Every new `ui::kit` control should integrate across all applicable customization tiers:
  - **Tier 1 (`Tokens`)**: Add sizing/geometry metrics to `Tokens` (e.g. `FaderMetrics`) and expose a factory method on `Tokens`.
  - **Tier 2 (`.style(...)`)**: Provide a `Copy` `Style` struct, `Status` enum, `default_style(&Tokens, Status) -> Style`, and a `.style(...)` builder method.
  - **Tier 3 (`.painter(...)` & `Skin`)**: For canvas-drawn controls, provide a `*PaintState` (`Copy`) and `fn`-pointer `*PainterFn` with at least one default painter, include the painter pointer in the `canvas::Cache` `PaintKey`, and wire `<widget>_style`, `<widget>_painter`, and `Skin::<widget>(...)` into `Skin` (plus re-exports in `crates/ui/src/kit/mod.rs`).
- **Add to Storybook (`apps/storybook`)**: Every new `ui::kit` component — and any new built-in `Skin` or Tier 3 painter — must be added to `apps/storybook` with interactive demos covering its variants, states (including disabled), and 3-tier customization, along with unit test coverage.
- **App-specific exceptions**: Components that are tightly coupled to a single app's domain, audio model, or bespoke visualization (for example, Sonomori's slice waveform editor or groove sequencer) should remain in that app crate (`apps/<plugin>/`) rather than being forced into `crates/ui` or `apps/storybook`.
