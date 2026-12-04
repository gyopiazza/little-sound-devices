# AGENTS.md

Sonomori is a tempo-synced slice instrument. The product behavior is in [README.md](README.md).

The budget for the application is about 2% CPU while a sample plays, and about 0% while it is stopped. Custom knobs, panels, the playhead, and the meter stay.

## Measured floor

Release standalone, organ drone `/Users/giordanopiazza/Downloads/mixkit-creepy-organ-drone-2746.wav`, 15 s, 2026-12-02:

- Playing: mean 1.33% (1 s buckets 1.03–1.86). `present_hz` 0. Overlay 8 Hz.
- Stopped, sample loaded: mean 0.27% (0.23–0.32). Overlay 0. `present_hz` 0.

The stopped 0.27% is the CoreAudio client plus an open window. Threads sit in kernel waits. Another DSP pass will not erase it. A plugin in a host does not pay the host's IO thread on top of this.

Count CPU with `proc_pidinfo` (`pti_total_user` + `pti_total_system`). On the measurement machine those fields are mach absolute-time ticks, not nanoseconds: `proc_pidinfo` struct size 96, user at offset 16, system at offset 24, and `mach_timebase_info` was 125/3. Read the timebase on the machine you measure. `ps` reports whole seconds and misses the GPU semaphore wait, so it cannot certify this budget.

`SONOMORI_STATS` rewrites, at most once a second, `present_hz` and `overlay_hz` (see `src/ui/iced/face/mod.rs`). During playback `present_hz` stays 0 and `overlay_hz` stays 8. Load with `SONOMORI_LOAD` and start audition with `SONOMORI_PLAY`. `SONOMORI_READY` receives `ok` when the sample is in. Do not click Import.

A release binary is `strip = "symbols"`. `sample` prints `???` for this crate. `target/release` is the binary the numbers refer to.

## Playback does not present

A full retina wgpu present is about 1 ms of CPU and held the process around 8–10% at 60 Hz. Widget rebuilds are rare and cheap. The waveform, lanes, and chrome are one quad batch. A cached triangle mesh and an image path both lost to that batch and stalled `nextDrawable`. Leave the quad batch.

Steady motion is Core Animation, in `src/ui/iced/face/overlay.rs`. The layers are siblings of the Metal layer, above it (`zPosition` 8). A child window cost more. Leave the overlay on the editor view.

`TICK` is `1.0 / 8.0`. That rate follows a step and stayed inside the budget. Eight commits a second, with a preinstalled linear action, is what the display composites between updates. There is no `SONOMORI_OVERLAY_HZ`. One `CATransaction` per tick. An empty commit still walks the layer tree, so the transaction opens on the first real change.

- Slice playheads glide on `position`. A loop wrap snaps, so a line does not travel backwards across the wave. A pattern lane has no traveling line. The current step is the lit cell, and that cell steps.
- The output bar glides `position` and `bounds` together. The bar grows from the left; animating only one of those steps the left edge. The actions are installed once. Building a new implicit animation from the presentation layer on every tick is the cost this avoids, and it also restarts the glide from the wrong value.
- Lane cells and the decibel bitmap step. The bitmap is a cached `CGImage` on a plain layer, refreshed at most every 200 ms. A live text layer redraws its typesetter on commits even when the string is unchanged.
- `layer.frame()` does not return the frame last sent. Compare against the slot.
- Frames are in points. `rect()` snaps in points. Multiplying by the backing scale doubles every layer.
- The host `NSWindow` is cached at attach. `view.window()` on the tick is a KVO.

The editor view is flipped, and AppKit already sets that layer's `geometryFlipped`. The overlay root uses `!parent.isGeometryFlipped()`. Setting the root from `view.isFlipped()` mirrors every child: the meter draws at the top, the lane marks sit high, and the wave cursors land on the knobs. Do not also convert y by hand.

On macOS the meter canvas records its bounds and returns no geometry while the overlay is up, so a baked bar does not sit under the layer. Off macOS `overlay::ready()` is false and the meter asks for a redraw every 50 ms. That path will not hit 2%.

## The frame clock is the poll timer

`src/ui/iced/mod.rs` polls at `1/64` s, the published `iced_baseview` 0.6.0 default. That shell paints only when the timer fires, so a longer interval delays clicks and the first playback frame. `always_redraw` stays false: a tick with nothing queued skips the GPU present. Antialiasing stays on. The window stays 960×960 logical, minimum 760×960, at the display's backing scale. Forcing that scale to 1, or shrinking the window, is a retina dodge the budget does not need.

The 2026-12-02 numbers above were taken while a local shell painted only on demand. The editor now uses crates.io `iced_baseview` 0.6.0. Do not vendor that crate back.

`src/ui/seam.rs` rejects the word `iced` in Rust under `src/` outside `src/ui`, and it still scans `src/ui/face.rs`. Backend files under `src/ui` may name the library.

nice-plug-iced is built with default features off and `advanced`, `canvas`, `fira-sans`, `lazy`, `thread-pool`, `wgpu`. tiny-skia is not linked. If a host refuses the GPU surface, the window does not open.

## Audio thread

`process` in `src/lib.rs` takes the idle path when audition is stopped, nothing is previewing, and no voice is active: silence the outputs, step the output smoother once, decay the DC blocker, and return. The standalone host transport stays "playing"; `clock.running(audition)` is the flag that matters. `ProcessStatus::Normal` does not stop the device callback. Audition is an `AtomicBool`, not a parameter, so sleeping the audio thread misses Play.

While a pattern is running, `samples_on_step` groups samples that share a step and triggers once per group. A release tail or a preview still renders one sample at a time. While the output gain is steady, one `next_step(frames)` covers the block. `Smoother::next_step` asserts a non-zero step count.

`soft_clip` in `src/engine.rs` is the Padé [7/6] stand-in for `tanh(sample * 1.15)`. Absolute error against `tanh` on `[-6, 6]` stays under `2e-4`. The [3/2] rational does not. Past the knee (`|x| >= 5`) it returns the sign.
