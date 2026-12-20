# Arpeggiator

A tempo-synced MIDI arpeggiator plugin (VST3, CLAP, and standalone) built on the same architecture and Verdigris UI kit as Sonomori.

## Features

- **5 Arpeggio Modes**: Up, Down, Up/Down, As Played, and Random.
- **Tempo-Synced Rates**: `1/4`, `1/8.`, `1/8`, `1/8T`, `1/16`, `1/16T`, and `1/32` with host DAW tempo lock (or internal BPM when unsynced / standalone).
- **1–4 Octaves**, **Gate** (`10%–100%`), **Swing** (`0%–75%`), and **Retrigger** (`Note` / `Free`).
- **Latch (Hold)** with hardware-style chord replacement and one-click Clear.
- **Note Shaping**: Bipolar **Transpose** (`-12` to `+12 st`), **Velocity** (`In` scale or `Fix` fixed velocity), and **Accent** boost.
- **Step Pattern Sequencer** (`1–16` steps): Click any step to cycle `Normal -> Accent -> Rest`, or `Shift+Click` to toggle `Tie` (legato hold across steps).
- **Interactive Keyboard Display**: Shows incoming MIDI notes and the live arpeggiated output note, and lets you click keys to toggle virtual notes for instant auditioning without external MIDI gear.

## Build

From the workspace root:

```sh
# Run tests
cargo test -p arpeggiator

# Run standalone (release)
cargo run --release -p arpeggiator

# Build plugin bundles (CLAP, VST3, standalone .app on macOS) into target/bundled/
cargo nice-plug bundle arpeggiator --release
```

## Licenses

Arpeggiator is MIT. Third-party attribution is in [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md).
