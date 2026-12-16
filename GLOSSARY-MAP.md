# Glossary Map

## Contexts

- [DAW](./apps/daw/GLOSSARY.md): desktop digital audio workstation spanning the domain model, real-time audio engine, plugin hosting, reusable audio UI kit, and desktop application (`apps/daw`, `crates/daw-core`, `crates/daw-engine`, `crates/daw-host`, `crates/daw-ui`).

## Relationships

- **DAW** is self-contained within its five crates and does not share domain types or UI stack with the standalone/CLAP/VST3 plugins (`apps/sonomori`, `crates/ui`).
