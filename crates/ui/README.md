# `ui`

High-performance `iced` + macOS Core Animation GUI runtime and 3-tier customizable widget kit for audio plugins in the `little-sound-devices` workspace.

Designed to hold a **~2% CPU playing / ~0% CPU idle** budget on release standalone builds at native display scale with antialiasing enabled (`present_hz = 0`, `overlay_hz = 8` during steady playback).

## Architecture

- **`ui::core`** — Always-reused performance runtime:
  - `shell`: `wgpu`-only `nice-plug-iced` editor bootstrap (`always_redraw = false`, `1/64` s poll, `Repaint`).
  - `scene`: Single instanced quad batch (`SceneRoot`) + hash-cached static text, live text, and vector icon layers.
  - `overlay`: Generic macOS Core Animation overlay host (`OverlaySource` with an 8 Hz `tick` for playheads and a 60 Hz `tick_live` for meters + `OverlayTick` with `glide_line`, `glide_line_from`, `step_cell`, `bar`, `label`, `hide`) and automatic non-macOS fallback.
  - `drop`: macOS Finder + DAW clip (`NSFilePromiseReceiver`) drag-and-drop.
  - `keys`: Opt-in macOS standalone Spacebar monitor (silences `NSBeep()`).
  - `icon`: Zero-rasterizer `OnceLock`-cached SVG `<path d="...">` parser (`SvgAsset`, `SvgIcon`).
  - `param`: Host parameter gesture helpers (`Gesture`, `DragMem`, `apply_slider`).
  - `perf`: `PerfCounters` (`present_hz` / `overlay_hz`) and `UiWakeGate`.
- **`ui::kit`** — Optional, 3-tier customizable widget kit (`Panel`, `Knob`, `Fader`, `Button`, `Caption`, `Tokens`, `Skin`), plus built-in presets in `ui::kit::tokens` (`ALL`, `HARDWARE_DARK`, `STUDIO_LIGHT`, `TEAL_SYNTH`, `AMBER_CONSOLE`, `HIGH_CONTRAST`, `VERDIGRIS`) and `ui::kit::skins` (`ALL`, `HARDWARE_DARK`, `STUDIO_LIGHT`, `TEAL_SYNTH`, `AMBER_CONSOLE`, `HIGH_CONTRAST`, `VERDIGRIS`).

## 3-Tier Customization

### Tier 1 — App-Wide Design Tokens (`Tokens`)

`Tokens` is a `Copy` struct (`Palette`, `Space`, `Radii`, `Typography`, `KnobMetrics`, `ButtonMetrics`, `FaderMetrics`). Override only what you want via struct update syntax:

```rust
use ui::kit::{Palette, Radii, Tokens};
use ui::nice_plug_iced::iced::Color;

const SYNTH_TOKENS: Tokens = Tokens {
    palette: Palette {
        accent: Color::from_rgb(0.18, 0.85, 0.72),
        ..Tokens::DEFAULT.palette
    },
    radii: Radii {
        panel: 2.0,
        ..Tokens::DEFAULT.radii
    },
    ..Tokens::DEFAULT
};

// Build widgets with the tokens:
// SYNTH_TOKENS.panel(content)
// SYNTH_TOKENS.knob(val, readout, name, KnobSize::Small, Track::Ticks, on_gesture)
// SYNTH_TOKENS.button(content, ButtonShape::Round, ButtonSize::Regular, active, Msg::Play)
```

### Tier 2 — Per-Widget Style Overrides (`.style(...)`)

Override individual widgets without creating new types:

```rust
use ui::kit::{button, panel};

let flat_card = SYNTH_TOKENS.panel(content).style(|t| panel::Style {
    stroke_width: 0.0,
    ..panel::default_style(t)
});

let accent_btn = SYNTH_TOKENS
    .button(content, shape, size, active, Msg::Toggle)
    .style(|t, status| button::Style {
        active_content: t.palette.accent,
        ..button::default_style(t, status)
    });
```

### Tier 3 — Completely Different Visuals (`.painter(...)`)

Reuse all knob interaction behavior (drag, Shift-fine, double-click/Cmd-click reset, Escape cancel, focus-loss modifier reset) while replacing the rendering completely:

```rust
use ui::kit::{KnobPaintState, KnobSize, Tokens, Track, knob};
use ui::nice_plug_iced::iced::{Size, widget::canvas};

fn flat_arc_painter(
    frame: &mut canvas::Frame,
    bounds: Size,
    state: KnobPaintState,
    tokens: &Tokens,
    style: knob::Style,
) {
    // Draw any custom dial geometry here
}

let dial = SYNTH_TOKENS
    .knob(val, readout, "CUTOFF", KnobSize::Medium, Track::Ticks, on_gesture)
    .painter(flat_arc_painter);
```

### Bundling All Three Tiers (`Skin`)

To switch an entire plugin's look (tokens + default widget styles + custom painters) without repeating `.style(...)` and `.painter(...)` on every widget, bundle them into a `const` `Skin`:

```rust
use ui::kit::{Skin, Tokens, panel};

const FLAT_SKIN: Skin = Skin {
    tokens: SYNTH_TOKENS,
    panel_style: |t| panel::Style { stroke_width: 0.0, ..panel::default_style(t) },
    knob_painter: flat_arc_painter,
    ..Skin::DEFAULT
};

// Every widget built from FLAT_SKIN inherits its tokens, styles, and painters:
// FLAT_SKIN.panel(content)
// FLAT_SKIN.knob(val, readout, "CUTOFF", KnobSize::Medium, Track::Ticks, on_gesture)
// FLAT_SKIN.button(content, shape, size, active, Msg::Toggle)
// FLAT_SKIN.window_style()
```
