# Audio Clip Rendering & Warping Specification

Status: consolidated design (ready for Phase 1 implementation).

## Goal

Audio Clips need two background-rendered processing capabilities:

1. **Sample-rate conversion (SRC).** Files whose sample rate differs from the engine's (e.g. 44.1 kHz in a 48 kHz Project) play at the right pitch and speed with high quality.
2. **Warping (Ableton Live model).** An Audio Clip can be toggled between **unwarped** (native speed, zero stretching overhead) and **warped** (beat-locked to Project tempo via **Warp Markers** and selectable **Warp Modes**).

Neither runs on the real-time audio thread during normal playback. Clips render on a background worker into a `playback: Arc<AudioBuffer>` that `AudioGraph::mix_audio_clips` reads via its existing branch-free 1:1 copy path.

The design delivers a pragmatic **v1** (Warp toggle, manual Warp Markers, all 6 Ableton Warp Modes including Complex Pro, Clip Pitch/Transpose, Clip Gain, and whole-clip in-memory rendering) while keeping clean seams for **near-term extensions** (Auto-Warp / transient detection, Audio Quantization, Grooves, segment-level rendering, and disk caching).

---

## Why We Keep Our Own Engine

Measured in a release build, the audio mix is not where playback CPU goes: a 37-track, 256-clip, ~12,000-MIDI-note stress project without plugins mixes at ~1.1% of one core.

`crates/daw-engine/src/graph.rs` is lock-free, allocation-free, and tailored to DAW features (sends/returns, automation, MIDI routing, monitoring, recording, plugin device chains). We keep the engine untouched on the hot path and add focused offline/background DSP:

| Job | Implementation | Notes |
| --- | --- | --- |
| Sample-rate conversion & **Re-Pitch** mode | [`rubato`](https://crates.io/crates/rubato) | Pure Rust, high-quality sinc resampling. |
| **Complex**, **Complex Pro**, **Tones** | Signalsmith Stretch (`signalsmith-stretch`) | MIT C++ phase-vocoder stretcher via Rust bindings. Supports presets (`preset_default`), custom `(block_samples, interval_samples)`, and transpose/tonality/formant mapping. |
| **Beats** mode | In-house pure Rust (~120 LOC) | Transient/grid slice-and-envelope engine; crisp, zero-smear drums. |
| **Texture** mode | In-house pure Rust (~100 LOC) | Granular overlap-add (Hann window + randomized flux jitter). |

Other libraries considered and deferred:
- **Bungee** (MPL-2.0): strong real-time/seeking support, but Rust bindings (`bungee-rs`) are immature. Revisit if real-time tempo-automation stretching is needed.
- **Rubber Band**: GPL or commercial license; no official Rust bindings.
- **`timestretch`** (pure Rust): very early-stage; worth monitoring.

---

## Warping Semantics (Ableton Live Model)

### Warp Toggle (`warp.enabled`)

Warping is **per-clip** and must be enabled for Warp Markers and Warp Modes to take effect:

- **Warp Off (`enabled: false`, zero-cost path):**
  - The clip plays at its original speed regardless of Project BPM.
  - If `source.sample_rate == engine_sr`, `playback` is literally `Arc::clone(&source)` — **zero DSP, zero extra memory, zero render jobs**.
  - If `source.sample_rate != engine_sr`, only `rubato` SRC runs.
  - Warp controls (Warp Mode, mode parameters, Seg. BPM, Warp Marker lane) are disabled/dimmed in Clip Detail.
  - Existing `warp.markers` and `warp.mode` are **preserved** in the clip model when toggling off, so toggling Warp off/on is non-destructive.
- **Warp On (`enabled: true`):**
  - Audio is beat-locked to Project BPM via the clip's `WarpMap`.
  - Changing Project BPM keeps the clip's Beat length fixed and triggers a background re-render of `playback`.
  - **Clip Region offset stability:** Unwarped clips store their trim offset in source seconds (`offset_secs`). Warped clips store their trim offset in clip-local beats (`offset_beats`) so changing Project BPM never shifts the Clip Region start point. Toggling Warp converts between `offset_secs` and `offset_beats` via `WarpMap`.

### Warp Markers & `WarpMap`

A **Warp Marker** pins an exact timestamp in the immutable `source` audio (`source_sec: f64`) to a musical position in clip-local Beat space (`beat: f64`):

```text
marker A: source 0.00s → beat 0.0
marker B: source 1.95s → beat 4.0
marker C: source 4.00s → beat 8.0
```

**Invariants:**
- Markers are strictly increasing in both `source_sec` and `beat` (no crossings; minimum spacing `1e-4` s / `1e-4` beats prevents degenerate ratios).
- `seg_bpm: f64` defines the clip's base tempo (defaulting to the Project BPM when Warp is first enabled, or detected BPM once Auto-Warp lands).
- **Extrapolation rules** (matching Ableton Live):
  - **0 markers:** single segment across `[0, source_dur]` at `seg_bpm`.
  - **1 marker `(s0, b0)`:** single tempo `seg_bpm` anchored through `(s0, b0)`.
  - **≥ 2 markers:** piecewise-linear between consecutive markers; spans before the first marker and after the last marker extrapolate using the adjacent segment's BPM (or `seg_bpm`).

**Segments (`WarpSegment`):**
`WarpMap::to_segments(source_dur_secs, project_bpm)` turns markers into an ordered `Vec<WarpSegment>`. Each segment contains:
- `source_start_sec`, `source_end_sec`
- `beat_start`, `beat_end`
- `output_start_frame`, `output_end_frame` (at `engine_sr`, `project_bpm`)
- `seg_bpm = (beat_end - beat_start) / (source_end_sec - source_start_sec) * 60.0`
- `stretch_ratio = output_dur_secs / source_dur_secs = seg_bpm / project_bpm` (`> 1.0` = slower/stretched, `< 1.0` = faster/compressed; clamped to `[0.125, 8.0]` for DSP stability and memory safety).

Moving one marker only changes the **two adjacent segments**. Every other segment is unchanged (used by Phase 2 segment caching).

### Warp Modes

All 6 Ableton Live Warp Modes are modeled in `WarpMode` and shipped in v1:

| Mode | Best For | Parameters (v1) | DSP Implementation |
| --- | --- | --- | --- |
| **Beats** | Drums, percussion, rhythmic loops | `preserve` (`Transients`*, `1/4`, `1/8`, `1/16`, `1/32`), `loop_mode` (`Off`, `Forward`, `PingPong`), `envelope` (`0..=100`) | Pure-Rust slice engine: plays each slice at native 1:1 speed (or pitch-resampled when transposed), fills stretch gaps via `loop_mode` with `envelope` decay & short de-click crossfade. (*`Transients` uses `1/16` fallback in v1 until onset detection lands.) |
| **Tones** | Monophonic pitched audio (vocals, bass, leads) | `grain_size_ms` (`12..=100` ms, default `30`) | `signalsmith-stretch` configured via custom `(block_samples, interval_samples)` scaled from `grain_size_ms` for tonal clarity. |
| **Texture** | Pads, ambient, soundscapes, creative stretching | `grain_size` (`2..=263`, default `65`), `flux` (`0..=100`, default `0`) | Pure-Rust Hann-windowed granular overlap-add with read-position jitter proportional to `flux` and grain-rate pitch shift when transposed. |
| **Re-Pitch** | Vintage sampler / vinyl speed-linked feel | None (Pitch/Transpose disabled) | `rubato` variable-ratio resampling per segment. Links pitch and tempo; fast, zero phase-vocoder artifacts. |
| **Complex** | Full mixes, polyphonic stems | None | `signalsmith-stretch` with `preset_default(2, engine_sr)` (~120 ms block, ~30 ms interval). |
| **Complex Pro** | Vocals & full mixes with pitch shifting | `formants` (`0..=100`), `envelope` (`8..=256`) | `signalsmith-stretch` with higher overlap + formant/tonality-limit compensation controlled by `formants` and `envelope`. |

### Clip Pitch (Transpose) & Clip Gain

- **Clip Pitch (`transpose_semitones: f32`, `-48.0..=+48.0`, default `0.0`):**
  - When **Warp = On**: `Complex`, `Complex Pro`, and `Tones` apply pitch shifting in `signalsmith-stretch`; `Beats` and `Texture` resample slices/grains by `2^(st/12)`; `Re-Pitch` locks/disables manual transpose (speed determines pitch).
  - When **Warp = Off** and `transpose_semitones != 0.0`: `rubato` resamples at `2^(st/12)` (classic tape/sampler pitch+speed change). When `transpose_semitones == 0.0` and `source.sample_rate == engine_sr`, zero-cost `Arc::clone(&source)` applies.
- **Clip Gain (`gain: f32`, linear `0.0..=15.85` / `-inf..=+24 dB`, default `1.0` = `0.0 dB`):**
  - Applied directly as a branch-free scalar multiplier in `AudioGraph::mix_audio_clips` on the audio thread — **zero background re-renders**, instant feedback, and zero memory cost.

---

## Data Model & Persistence (`crates/daw-core`)

### `AudioClip` Changes (`crates/daw-core/src/model.rs`)

Split `AudioClip.buffer` into:
- `source: Arc<AudioBuffer>`: immutable decoded file. Never mutated.
- `playback: Arc<AudioBuffer>`: engine-rate, warped (if enabled) buffer played by the audio thread. Equal (`Arc::ptr_eq`) to `source` when unwarped and sample rates match.
- `offset_secs: f64`: Clip Region start offset in source seconds (authoritative when `warp.enabled == false`).
- `offset_beats: f64`: Clip Region start offset in clip-local beats (authoritative when `warp.enabled == true`).
- `warp: WarpSettings`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WarpMarker {
    pub source_sec: f64,
    pub beat: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeatsPreserve {
    Transients,
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeatsLoopMode {
    Off,
    Forward,
    PingPong,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WarpMode {
    Beats {
        preserve: BeatsPreserve,
        loop_mode: BeatsLoopMode,
        envelope: f32,
    },
    Tones {
        grain_size_ms: f32,
    },
    Texture {
        grain_size: f32,
        flux: f32,
    },
    RePitch,
    Complex,
    ComplexPro {
        formants: f32,
        envelope: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WarpSettings {
    #[serde(default)]
    pub enabled: bool,
    pub seg_bpm: f64,
    pub mode: WarpMode,
    #[serde(default)]
    pub markers: Vec<WarpMarker>,
}
```

### Real-Time Engine (`crates/daw-engine/src/graph.rs`)

`mix_audio_clips` reads only `audio.playback` and computes:
```rust
let offset_secs = audio.playback_offset_secs(bpm);
```
Because `playback` is already at `engine_sr` and stretched to `bpm`, `mix_audio_clips` always takes the branch-free 1:1 copy path (linear interpolation remains only for sub-sample offsets). How `playback` was produced (whole clip, segment-assembled, or disk-loaded) is completely invisible to the audio thread.

### Project File (`.daw`, `crates/daw-core/src/project_file.rs`)

`SavedClipKind::Audio` gains:
- `#[serde(default)] offset_beats: f64`
- `#[serde(default, skip_serializing_if = "WarpSettings::is_default")] warp: WarpSettings`

Rendered `playback` audio is never saved in `.daw` files. Existing `.daw` v1 projects deserialize cleanly with `warp.enabled = false`.

---

## Clip Detail UI & Interaction (`apps/daw` & `crates/daw-ui`)

### Header Controls (Audio Clip Detail)

- **`Warp` toggle button:** enables/disables warping on the selected Audio Clip.
- **Mode dropdown:** `Beats`, `Tones`, `Texture`, `Re-Pitch`, `Complex` (dimmed/disabled when Warp is off).
- **Mode parameters:** compact inline controls matching the selected mode (`Preserve` + `Loop` + `Env` for Beats; `Grain` for Tones; `Grain` + `Flux` for Texture).
- **`Seg. BPM` control + `÷2` / `×2` buttons:** edits the selected segment's BPM (or clip base `seg_bpm`), halving/doubling tempo in one click.
- **Render status pill:** subtle `"Rendering…"` badge while a background render job is in flight (event-driven notification on completion; zero polling timers).

### Warp Marker Lane & Zero-Latency Visual Stretching

- A dedicated ~16 px **Warp Marker lane** sits above the waveform in `render_audio_waveform_detail`, painted in the same batched GPUI canvas (no per-marker `div`s).
- **Interactions:**
  - **Double-click** in the Warp Marker lane: inserts a `WarpMarker` at `(map.beat_to_source_sec(beat), beat)`.
  - **Drag** a marker horizontally: updates its `beat` (respecting active `Grid` `Snap`; `Cmd`/`Alt` bypasses snap), clamped between neighbor markers.
  - **Shift-drag** a marker: slides `source_sec` under a fixed `beat` (Ableton-style anchor adjustment).
  - **Double-click existing marker** or **Backspace/Delete**: removes the marker.
  - All marker/mode/BPM edits record cleanly onto `UndoHistory`.
- **Instant rubber-band waveform preview during drag:**
  - When `warp.enabled == true`, Clip Detail paints the waveform piecewise-linearly from `source` using the live `WarpMap` (each `WarpSegment` passes its own `px_per_sec` to `WaveformPyramid`).
  - Dragging a marker updates the waveform smoothly at display refresh rate without waiting for the 150 ms debounce or background DSP render.
- **Performance invariants:**
  - Steady playback keeps `present_hz = 0`, `overlay_hz ≈ 8`.
  - Background render completion emits scoped `notify_clip_detail` / `notify_arrangement` (preserving `DawShell` `splice_cached` isolation).

---

## Background Rendering Pipeline

### Phase 1: Whole-Clip Rendering in Memory

- When a clip is loaded (with SRC mismatch or `warp.enabled`), or when its `WarpSettings` or `Project.bpm` change, a background job renders the clip:
  1. `rubato` converts `source` to `engine_sr` (unless `Re-Pitch` combines SRC + stretch in one pass).
  2. The active `WarpMode` engine processes the `Vec<WarpSegment>` in one continuous pass (no segment joins to handle yet).
  3. Builds `AudioBuffer` (including its `WaveformPyramid`) and returns it to the UI thread.
- **Single render worker thread** with a priority/latest-wins job queue:
  - **Debounce (~150 ms)** while dragging a Warp Marker or `Seg. BPM` to avoid thrashing CPU.
  - **Chunked cancellation:** processes in ~1–2 s chunks, checking an `AtomicBool` cancel token between chunks so newer edits preempt stale work immediately.
  - **Per-clip generation counter:** discards stale completions before swapping.
  - **Seamless swap:** the old `playback` buffer stays audible until the new render arrives, then swaps via `EngineCommand::SyncTrackClips` and drops the old `Arc` on the UI thread via `RetiredResource`.
- **In-memory cache:** weak-referenced `HashMap<RenderCacheKey, Weak<AudioBuffer>>` so split/duplicated clips with identical warp settings share one rendered buffer, and unused renders free automatically.

### Cache Keys

Every render is identified by a content hash (`RenderCacheKey`) of everything affecting its output:
- Source content identity (content hash, or canonical path + size + mtime — never `AudioBuffer.id`, which is per-run).
- `engine_sr`.
- Quantized `WarpSettings` (`enabled`, `mode` + quantized params, `seg_bpm`, quantized `markers` — plus future `groove_id`/`amount` and `transpose_semitones`).
- `project_bpm` (when `warp.enabled`).
- `RENDER_VERSION: u32` (bumped whenever DSP code changes).

No manual invalidation is needed: changing any input produces a new key. Undo/redo hits the cache if still live; trimming, moving, and looping never change the key and never re-render.

### Phase 2: Segment-Level Rendering (On Demand After Measuring Phase 1)

If Phase 1 benchmarks show re-rendering long clips (e.g. 5–10 min stems) while editing markers is too slow:
- Each `WarpSegment` gets its own `RenderCacheKey` (covering its two bounding markers + context padding from the stretcher's `input_latency()` / `output_latency()`).
- Moving one marker re-renders only the **2 adjacent segments**, trimming context padding and assembling `playback` from cached segments.
- Segments near the Playhead or visible viewport render first.

### Phase 3: Disk Cache (On Demand After Measuring Phase 1)

If reopening projects with many warped clips is slow:
- Store finished renders under `dirs::cache_dir()/daw/renders/<hh>/<key>.render` (raw planar f32 + header + peak pyramid + checksum, atomic `.tmp` rename, LRU size limit in `DawSettings` defaulting to ~10 GB, "Clear render cache" action).
- Lookup order: in-memory → disk → background render (written to disk on save/close or after ~5 s idle).

---

## Extensibility for Upcoming Features

The v1 architecture is explicitly structured so upcoming warping features plug in as pure additions without rewriting the engine, renderer, or cache:

1. **Auto-Warp & Transient Detection:**
   - A background analyzer computes `AudioAnalysis { transients_secs: Arc<[f64]>, estimated_bpm: f64 }` per source file (cached by source identity).
   - **Beats (`Preserve::Transients`)** reads `transients_secs` directly as slice boundaries.
   - **Pseudo Warp Markers** render subtle transient ticks in the Clip Detail Warp lane; dragging or double-clicking one promotes it into a real `WarpMarker`.
   - **Auto-Warp** populates `WarpSettings { enabled: true, seg_bpm: estimated_bpm, markers }` on import or button click.
2. **Audio Quantization:**
   - Pure transformation `quantize_warp_markers(&mut warp, transients, grid_beats, amount)` that snaps existing markers (or promotes nearby transients) toward `Grid` lines by `amount` (`0..=100%`). Integrates directly with `UndoHistory`.
3. **Grooves:**
   - A `Groove` is a non-destructive beat-offset curve (`beat -> grooved_beat`) stored as `groove_id` + `groove_amount` on `WarpSettings`.
   - Before rendering, `WarpMap::apply_groove(groove, amount)` subdivides `Vec<WarpSegment>` along the groove grid and offsets segment beat boundaries. Because the renderer consumes `Vec<WarpSegment>`, **neither the DSP modes nor the audio engine need any changes**.
4. **Clip Pitch / Transpose & Complex Pro:**
   - Adds `transpose_semitones: f32` to `WarpSettings` and `RenderCacheKey`, passed to `signalsmith-stretch` (`set_transpose_semitones` + formant mapping for `WarpMode::ComplexPro`).
5. **Real-Time Tempo Automation (Future):**
   - Pre-rendering assumes constant `project_bpm` per render. If tempo automation is added later, only automated clips switch to a real-time per-clip stretcher on the audio thread; all static-tempo clips continue using zero-cost `playback` buffers.

---

## Build Order

1. **Step 1 — Core model & SRC foundation:** Split `AudioClip` into `source` + `playback`, add `WarpSettings` / `WarpMap` / `RenderCacheKey`, add the background render worker (debounce, chunked cancellation, generation counter, weak cache), and wire `rubato` SRC at load time.
2. **Step 2 — Warp Modes DSP:** Implement the 5 v1 Warp Modes (`Re-Pitch`, `Beats`, `Tones`, `Texture`, `Complex`) behind `render(source, segments, mode, engine_sr, cancel) -> Option<AudioBuffer>`, with unit tests verifying output length, pitch/ratio behavior, cancellation, and zero-cost bypass when `warp.enabled == false`.
3. **Step 3 — Clip Detail UI & Persistence:** Add `Warp` toggle, mode selector + inline params, `Seg. BPM` + `÷2`/`×2`, Warp Marker lane interactions, live piecewise-linear waveform stretching during drag, and `.daw` serialization + `UndoHistory`.
4. **Step 4 — Measure & Profile:** Benchmark render times (1-min & 10-min stereo clips, dragging a marker, multi-clip project open) and run `scripts/profile-daw.py` (`--release`, default & 4K window) to verify `present_hz = 0`, `overlay_hz ≈ 8`, and flat `full_renders`.
5. **Step 5 — Iterate:** Add Auto-Warp / transient detection, Quantization, Grooves, Complex Pro + Transpose, and (if measurements warrant) Phase 2 segment rendering and Phase 3 disk cache.
