# Storybook (`apps/storybook`)

Internal visual testing plugin for `crates/ui` (`ui::kit` and `ui::core::shell`).

## Usage

Run standalone from the workspace root:

```sh
cargo run --release -p storybook
```

Or bundle as CLAP / VST3 to test inside a DAW host:

```sh
cargo nice-plug bundle storybook --release
```

## What It Covers

- **Skins & Themes** (`ui::kit::skins` & `ui::kit::themes`): Live switching across the 5 built-in `ui::kit` skin presets exercising Tier 1 (`Theme`), Tier 2 (`.style(...)`), and Tier 3 (`.painter(...)`).
- **Buttons**: `ButtonShape::{Round, Rect}` × `ButtonSize::{Regular, Small}` × `ButtonContent::{Text, Icon, IconText}`, interactive Active/Idle toggling.
- **Knobs**: `KnobSize::{Small, Medium, Large}`, `KnobVariant::{Default, Disabled}`, `Track::Ticks`, interactive drag / Shift-fine / double-click reset / Escape cancel, plus side-by-side Tier 3 custom painters.
- **Panels**: Default `panel`, `panel_sized` bento rows, and Tier 2 style overrides (borderless, accent stroke, sharp/rounded radii, full-height stroke).
- **Captions & Tokens**: `caption::{label, label_disabled, value, value_disabled}` and live swatches + metrics for all `Theme` tokens.
