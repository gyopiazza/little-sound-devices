# Little Sound Devices

A Cargo workspace monorepo for audio plugins (CLAP, VST3, and standalone) built on Rust, [nice-plug](https://codeberg.org/RustAudio/nice-plug), and a shared high-performance `iced` + Core Animation UI framework.

## Workspace Layout

```text
.
├── Cargo.toml                  # Workspace manifest, shared dependencies & build profiles
├── bundler.toml                # nice-plug bundle metadata
├── crates/
│   └── ui/                     # Shared GUI runtime (`ui::core`) + 3-tier themeable widget kit (`ui::kit`)
├── plugins/
│   └── sonomori/               # Tempo-synced slice instrument plugin
└── scripts/                    # Profiling helpers
```

### Shared Crates

- **[`ui`](crates/ui/README.md)** — Zero-present `iced` (`wgpu`) editor shell, single instanced quad batch + cached text/icon scene, generic macOS Core Animation live-motion overlay, drag-and-drop import, zero-rasterizer SVG path icons, and a 3-tier customizable widget kit (`Theme` tokens, per-widget `Style` overrides, and swappable painters).

### Plugins

- **[Sonomori](plugins/sonomori/README.md)** — Instrument plugin that slices an imported sound into a tempo-synced four-lane loop.

## Build & Test

Requires Rust 1.88 or newer. To create CLAP / VST3 / standalone bundles, install `cargo-nice-plug`:

```sh
cargo install cargo-nice-plug
```

Common commands:

```sh
# Run all tests across the workspace
cargo test --workspace

# Run a plugin standalone (release)
cargo run --release -p sonomori

# Build plugin bundles (CLAP, VST3, standalone .app on macOS) into target/bundled/
cargo nice-plug bundle sonomori --release
```

## Licenses

Code in this repository is MIT. Third-party attribution, including the VST 3 interface, MPL libraries, and embedded fonts, is in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Ship that file with plugin bundles and standalone apps.

VST is a registered trademark of Steinberg Media Technologies GmbH.
