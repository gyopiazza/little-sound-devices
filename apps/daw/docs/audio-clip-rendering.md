# Audio clip rendering: sample-rate conversion, warping and caching

Status: plan. Nothing here is built yet.

## Goal

Audio clips need two new kinds of processing:

- **Sample-rate conversion.** A file whose sample rate differs from the engine's (44.1k in a 48k project) must play at the right pitch and speed, with good quality.
- **Warping.** A clip's audio can be stretched or squeezed to follow the project tempo and its warp markers, without changing pitch.

Neither should run on the audio thread during normal playback. Clips are rendered in the background into a buffer the engine plays with its existing 1:1 copy path.

The work is split into phases. The first phase keeps everything in memory and renders whole clips. Later phases add rendering by segment and a disk cache. The first version is designed so those can be added without reworking it (see [Designing for later phases](#designing-for-later-phases)).

## Why we keep our own engine

Measured in a release build, the audio mix is not where playback CPU goes. A stress song with 37 tracks, 256 clips and about 12,000 MIDI notes, without plugins, mixes at about 1.1% of one core. The cost is in UI drawing.

The engine (`crates/daw-engine/src/graph.rs`) is lock-free and does not allocate on the audio thread. Most of it is DAW-specific: sends and returns, automation, MIDI routing, monitoring, recording and plugin device chains. General Rust audio engines do not cover that, and none of them provide warping. The closest one, Firewheel, only does linear resampling and has no time-stretching.

So we keep the engine and add two focused libraries.

## Libraries

| Job | Library | Notes |
| --- | --- | --- |
| Sample-rate conversion | [`rubato`](https://crates.io/crates/rubato) | Pure Rust, high-quality resampler. |
| Time-stretching (warping) | [`signalsmith-stretch`](https://crates.io/crates/signalsmith-stretch) | MIT. Rust wrapper around the Signalsmith Stretch C++ library. Needs a C++ compiler at build time. |

Other options considered:

- **Bungee** (MPL-2.0): good real-time and seeking support, and converts sample rates itself. Its Rust bindings (`bungee-rs`) are immature: only one sample rate is exposed, 0.2.0 was withdrawn, and docs.rs failed to build 0.1.1. Revisit if we need real-time warping or scrubbing.
- **Rubber Band**: industry standard, but GPL or a paid license, and there are no Rust bindings.
- **`timestretch`** (pure Rust): started in 2026, one maintainer, very frequent releases. Worth watching.
- **`mkaudiolibrary`**: its resampler converts whole buffers with an FFT, allocates on every call, and has no quality settings. It has no time-stretching.

## How warping works

`rubato` changes the sample rate, which changes pitch and length together, like a tape. Warping needs a time-stretcher, which changes length and keeps pitch.

**Warp markers** pin a point in the source file (seconds) to a point on the timeline (beats):

```
marker A: source 0.00s → beat 0
marker B: source 1.95s → beat 4
marker C: source 4.00s → beat 8
```

The span between two neighbouring markers is a **segment**. Within a segment the stretch ratio is fixed. A clip with no manual markers has one marker at each end, so it is a single segment whose ratio maps the file's original tempo to the project tempo. Detecting markers automatically (onset detection) can come later.

Moving a marker only changes the two segments on either side of it. Every other segment renders to exactly the same audio as before. Phase 2 relies on this.

The markers, segments and tempo mapping are our code. Only the stretching itself comes from the library.

## Data model

Today `AudioClip.buffer` (`crates/daw-core/src/model.rs`) is the only audio a clip has. It splits into two:

- `source: Arc<AudioBuffer>`: the decoded file. Never changed.
- `playback: Arc<AudioBuffer>`: the converted and warped render that the engine plays. When no processing is needed it is the same `Arc` as `source`.

`mix_audio_clips` (`crates/daw-engine/src/graph.rs`) reads only `playback`, so it always takes the 1:1 copy path. The existing linear interpolation stays only for sub-sample offsets, not for sample-rate mismatches.

Warp markers are added to the clip model and saved in the `.daw` project file. Rendered audio is never saved in the project file.

The engine only ever sees one finished `playback` buffer per clip. How that buffer was produced (whole clip, or assembled from segments) is invisible to it, so later phases need no engine changes.

## Phase 1: whole-clip rendering in memory

### What it does

- When a clip is loaded, or its warp markers or the project tempo change, the whole clip is rendered: `rubato` converts it to the engine sample rate, then `signalsmith-stretch` stretches each segment with its ratio, in one continuous pass.
- The result becomes the clip's `playback` buffer.
- Nothing is written to disk. Renders exist only in memory, and reopening a project renders its clips again.

Rendering the whole clip in one continuous pass means there are no joins between segments to handle yet.

### Render thread

- A single render thread with a job queue. A job takes a clip's source and render settings and produces an `AudioBuffer`, including its waveform pyramid.
- **Short wait before starting.** While warp markers are being dragged, a render starts after a short pause in edits (around 150 ms, to be tuned). This only limits CPU use; it does not try to guess when the user is done.
- **Cancellable.** The render processes audio in chunks of a second or two and checks between chunks whether a newer edit has arrived. If so, it stops and the new render starts.
- **Discard stale results.** Each clip has a generation counter. A finished render whose generation is out of date is thrown away.
- **Keep playing the old render** until the new one is ready, then swap it in through the normal project-to-engine sync. The old buffer is dropped through the `RetiredResource` path, never on the audio thread.
- The clip shows a small "rendering" state in the UI until its new render arrives.

### Memory

- Every clip keeps its `playback` buffer in RAM. Buffers in use are never freed.
- A small in-memory cache keyed by render settings (see [Cache keys](#cache-keys)) holds weak references, so split or duplicated clips with the same warp share one buffer, and a buffer is freed once no clip uses it.
- Warped clips hold both their source and their render, so memory roughly doubles for those clips.

### Measure

Before phase 2, time phase 1 in a release build:

- rendering a 1-minute and a 10-minute stereo clip,
- re-rendering a long clip while dragging one marker,
- opening a project with many warped clips.

These numbers decide whether, and how soon, phases 2 and 3 are needed.

## Phase 2: rendering by segment

Phase 1 re-renders the whole clip on every edit. On long clips that can be slow, and a pause timer can't fix it: users drag markers a lot, and they also stop to think or to listen in the mix, so no wait time is right.

Phase 2 renders and caches each segment separately.

- Each segment has its own cache key. Moving one marker re-renders only the two segments next to it, a few seconds of audio instead of the whole clip.
- Each segment is rendered with some extra source audio on both sides, so the stretcher has context. The extra is trimmed off afterwards, so there are no clicks or smearing where segments join. The amount of extra comes from the stretcher's reported latency.
- The clip's `playback` buffer is assembled by copying the cached segments in order.
- Segments near the playhead or in the visible area render first, so what the user is listening to updates first.

## Phase 3: disk cache

### What it is for

The disk cache makes projects open faster. Without it, every warped clip is re-rendered each time a project is opened. It also helps when undoing to a render that is no longer in memory.

It is not overflow space for memory. Clips always play from memory. The disk only stores finished renders so they can be loaded instead of recomputed.

Sample-rate conversion alone is fast with `rubato` and probably doesn't need it. Warping is heavier. Phase 1 measurements decide whether this phase is needed.

### Lookup order

When a clip needs a render:

1. In memory? Use it.
2. On disk? Load it into memory and use it.
3. Neither? Render it in the background and keep it in memory. Write it to disk later (see [When renders are written](#when-renders-are-written)).

### Location

Renders go in the OS cache folder, not the project folder:

```
<cache_dir>/daw/renders/<first two hex digits of key>/<key>.render
```

`<cache_dir>` comes from `dirs::cache_dir()` (`~/Library/Caches` on macOS), and `dirs` is already a dependency of `daw-core`.

Why not next to the project:

- Unsaved projects have no folder yet, but still benefit from the cache.
- Renders are keyed by content, so the same file warped the same way in two projects is stored once.
- Users never copy, sync or commit gigabytes of cache files by accident when they share a project folder.
- The OS and cleanup tools already know this folder can be deleted.

The two-digit subfolder keeps any one folder from holding too many files.

### When renders are written

Writing every render as soon as it finishes would fill the disk with versions the user tried and abandoned. Since the disk cache only exists for reopening, only the version the project ends up using matters. A render is written when either:

- the project is saved or closed, or
- it hasn't been replaced for about 5 seconds.

With phase 2, the unit written is a segment, so each write is small.

### File format

One file per render (or per segment): a small fixed header followed by raw data.

```
magic          "DAWR"
format version u32
render version u32
sample rate    u32
frame count    u64
channels       u32   (always 2 for now)
left samples   f32 × frame count
right samples  f32 × frame count
peak pyramid   the precomputed waveform levels
checksum       of everything above
```

- **Raw planar f32** loads with a single read and no decoding. WAV or FLAC would add decode time and gain nothing, since the files are never opened outside the DAW.
- **Storing the peak pyramid** saves rebuilding it on load. `AudioBuffer::from_stereo` currently rebuilds it every time. With phase 2, the pyramid is rebuilt when segments are assembled, so segment files may skip it.
- **The checksum** catches files that were cut short or damaged. A bad file is deleted and the render redone.
- **The format version** in the header is checked on load. Files with an unknown or older version are ignored and replaced.

### Writing safely

- Write to `<key>.render.tmp`, then rename to `<key>.render`. A rename is atomic, so a crash mid-write never leaves a half-written file under a real key.
- Writes happen on a background thread, never on the UI or audio thread.
- If a write fails (disk full, no permission), log it and continue. The render is still in memory and the project keeps working.

### Size limit and cleanup

Stereo f32 at 48k is about 23 MB per minute of audio, so the cache needs a limit.

- A setting in `DawSettings`, defaulting to something like 10 GB.
- On startup, and after a batch of writes, a background task checks the total size. Over the limit, it deletes files by oldest last access until under the limit.
- When a file is loaded from the cache, update its access time, so renders in active use are kept.
- A "Clear render cache" button in settings deletes the whole folder. Everything re-renders on demand.

Deleting the cache is always safe. It only costs render time the next time a project is opened.

## Cache keys

Every render is identified by a hash of everything that affects its output:

- the source's identity: a hash of the file's content, or path + size + modification time (`AudioBuffer.id` changes on every run, so it can't be used),
- engine sample rate,
- the warp markers that affect it, quantized so tiny float differences don't create new keys,
- project tempo, when warping maps markers to beats,
- stretcher settings,
- a render version number, bumped when the rendering code changes so old renders are ignored.

In phase 1 the key covers the whole clip, so it includes all of its markers. In phase 2 each segment has its own key, built from only its two markers and the extra context around it.

There is no invalidation code. When an input changes, the key changes and the old render is no longer used.

What this gives us:

- **Undo and redo** return to an earlier key, so the render can be reused if it is still cached.
- **Split or duplicated clips** with the same warp share one buffer, matching the existing rule that split clips share one `Arc<AudioBuffer>`.
- **Trimming, moving and looping** don't change the key, so they never re-render. This holds because the whole warped source is rendered, not only the visible part.

## Designing for later phases

Phase 1 is deliberately simple, but these choices keep phases 2 and 3 additions rather than rewrites:

1. **Segments exist in the model from the start.** A `WarpMap` type turns a clip's markers into a list of segments (source range, timeline range, ratio). Phase 1 renders that list in one continuous pass. Phase 2 renders each item separately. Nothing that produces or edits markers changes.
2. **Rendering is behind one function.** Something like `render(source, segments, settings, cancel) -> AudioBuffer`. Phase 2 changes only what happens inside it (look up or render each segment, then assemble). Callers, the render thread and the engine stay the same.
3. **Cache keys are their own type**, separate from the render code. Phase 1 builds one key per clip. Phase 2 adds per-segment keys. The disk cache in phase 3 uses the same keys as file names.
4. **Storage is behind a small interface**: `get(key)`, `put(key, buffer)`. Phase 1 implements it in memory. Phase 3 adds a disk layer behind the same calls, following the lookup order above.
5. **Cancellation and generation counters are built in phase 1.** They are cheap now, and phase 2's playhead-first ordering depends on being able to stop and restart work.
6. **Renders work in chunks.** Phase 1 already processes audio in chunks for cancellation. Phase 2 renders segments the same way.
7. **The engine only sees `playback`.** No phase changes how the audio thread plays clips.

## Limits

- **Tempo changes** change the key of every warped clip, so all of them re-render in the background. Fine for occasional changes.
- **Tempo automation** can't be pre-rendered this way, because the stretch ratio changes over time during playback. That is when real-time stretching on the audio thread becomes worth adding, with renders still used for everything else. Real-time stretching means a pre-allocated stretcher per clip, handling latency, and pre-roll on seek.
- **Real-time preview while editing** is the fallback if phase 2 is still too slow on long clips: the engine stretches the clip being edited live, and the render replaces it when ready. It uses the same real-time path as tempo automation.

## Build order

1. **Phase 1, sample-rate conversion.** Split `source` and `playback`, add the in-memory store, render thread and cancellation, and use them for `rubato` conversion at load. This removes the low-quality linear interpolation from the audio thread.
2. **Phase 1, warping.** Add warp markers, the `WarpMap` segment list, the project file changes and the marker editing UI. Render whole clips through `signalsmith-stretch`.
3. **Measure** render times and project load times.
4. **Phase 2, rendering by segment**, when long clips are slow to re-render.
5. **Phase 3, disk cache**, when projects with many warped clips are slow to open.
6. **Real-time stretching**, only if tempo automation is added or phase 2 isn't fast enough.
