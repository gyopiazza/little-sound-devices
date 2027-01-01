# Agent Control over MCP

AI agents can read and edit the project open in the DAW through the [Model Context Protocol](https://modelcontextprotocol.io). This document describes the intended behaviour and the rules a change must keep. Exact arguments and numbers live in the code and are linked, not repeated.

## Goals

- An agent can do what a producer does in the project: tracks, mixer, clips, notes, automation, plugins, and checking the sound.
- **Little context used**: answers are small by default and grow only when asked. A plugin may have thousands of parameters; they are never all returned.
- **The user stays in charge**: off by default, every project edit can be undone, and nothing changes under the user's hand.
- **White label**: names, paths and limits each come from one place.

Out of scope: saving, opening or closing projects, recording and arming, audio settings, warp markers, UI selection and zoom.

## Connecting

1. Turn on **Settings > General > Allow agent control** (`settings.control.enabled`).
2. **Copy Configuration** puts an MCP client entry on the clipboard: the path of the DAW executable with the argument `--mcp`.

If the DAW is closed or the setting is off, every tool returns an error saying what the user has to do. The agent does not need to reconnect afterwards.

## Architecture

```text
agent <- stdio (MCP) -> daw --mcp <- Unix socket -> running DAW
                        bridge       JSON lines     UI thread
```

| Part | Where | Responsibility |
| --- | --- | --- |
| Tool table | `crates/daw-control/src/tools.rs` | Names, descriptions, arguments, `Command` |
| Limits | `crates/daw-control/src/limits.rs` | Every cap on requests and answers |
| Parameter search | `crates/daw-control/src/params.rs` | Ranking, resolving names; groups are in `daw-core/src/param_groups.rs` |
| Bridge | `crates/daw-control/src/bridge.rs` | MCP on stdio; forwards calls, holds no state |
| Wire, endpoint, server | `crates/daw-control/src/{wire,endpoint,server}.rs` | Messages, socket location, accepting calls |
| Execution | `apps/daw/src/app/control.rs`, `control/*.rs` | Carries out commands on the project |
| Rendering | `crates/daw-engine/src/{engine,analysis}.rs` | `render_offline`, `analyze` |
| Identity | `crates/daw-core/src/identity.rs` | App name, id, configuration folder |

`daw-control` depends on no other DAW crate than `daw-core` and has no UI dependency (enforced by `workspace_invariants.rs`).

### Connection

- One socket per DAW process: `control/<pid>.sock` in the app configuration folder. The folder is `0700`, so only the user's own account can connect. There is no further authentication.
- The bridge uses the most recently started DAW. Sockets left by crashed processes are removed when a DAW starts listening.
- One connection per call, one JSON line each way. Requests carry `PROTOCOL_VERSION`; on a mismatch the agent is told to restart both sides. Raise it for incompatible changes to messages or arguments.
- Background threads accept calls and queue them for the UI thread, the only place the project is touched. Nothing polls while no call is pending.
- Systems without Unix sockets get stand-ins from `src/unsupported`, which report that agent control is unavailable.

## Tools

| Tool | Purpose | Access |
| --- | --- | --- |
| `project_get` | Overview, or the details of one track | read |
| `track_edit` | Add, duplicate, delete, rename, move tracks | edit |
| `mixer_set` | Volume, pan, mute, solo, sends, MPE | edit |
| `transport` | Play, stop, seek, tempo, loop | edit |
| `history` | List, undo, redo project steps | edit |
| `clip_get` | Clip properties and notes | read |
| `clip_edit` | Add, delete, duplicate, split, change clips | edit |
| `audio_import` | Place an audio file on a track | edit |
| `notes_write` | Add notes or replace a range | edit |
| `notes_transform` | Quantize, transpose, shift, scale notes | edit |
| `automation_write` | Draw, replace, or clear automation | edit |
| `plugin_find` | Search installed plugins | read |
| `device_edit` | Add, remove, bypass, enable plugins | edit |
| `params_inspect` | All parameters of a small plugin, groups of a large one | read |
| `params_find` | Ranked parameter search | read |
| `params_set` | Set parameters | edit |
| `render_analyze` | Render a section and measure it | read |

### Conventions

- **Ids** are unique within the project, so a clip or device id is enough without its track.
- **Time** is in beats: from the start of the project, or from the start of the clip for notes. A clip with a `cut` leaves out that many beats at its start: a note at beat `n` is heard at `start + n - cut`.
- **Missing audio**: a clip with `missing: true` is silent because its audio file could not be found. It keeps its place and settings, and only the user can locate the file.
- **Levels** are in dB, where -60 means silent. Pan is -1 to 1. Plugin parameters are 0 to 1, with the plugin's own display text next to them.
- **Notes** are `[pitch, start, length, velocity, probability]`, **automation points** `[beat, value, curve]`. Trailing values are optional.
- **Note Expression** is an object at the end of a note, left out if there is none: `{pitch_bend, slide, pressure, release_velocity}`, each envelope as `[beat, value]` points with beats from the start of the note. It is only heard on tracks with `mpe`; tracks without that get only the notes of those that play into them. Notes of clips, held keys and other tracks that meet on one of the 15 channels of a track with `mpe` also share their expression there.

### Answers

- Compact JSON, sent once as text rather than repeated as structured content.
- Settings at their default are left out of overviews.
- Edits return only new ids and resulting values.
- Long lists are cut and say where to continue (`next_offset`, `next_from`). `clip_get` returns fewer notes where expression is dense, but always all that start together, however many.
- Errors say what is wrong and what to do instead, for example listing the ids behind an ambiguous parameter name.
- The tool listing is paid for by every agent session. A test in `tools.rs` caps its size.

## Editing

`edit_project` runs an edit on a copy of the project (`Draft`):

- **All or nothing**: everything that can fail, including loading new plugins, happens before the project changes. So agent edits wait for their plugins, while those the user adds load afterwards (`device_loads.rs`). Until then, tools that need the plugin say it is still being loaded; if it failed, they give the reason.
- **One call, one undo step**, labelled `Agent: …`.
- The user's selection is kept, unless what was selected is gone. An edit of notes says which it removed (`Draft::edited_notes`), so the selected ones are found again; after a split they are found by pitch and position.
- `move` puts a track among those of its kind: returns stay after the other tracks, and the master is last. A move to where the track is already makes no undo step.
- Clips an edit places may not overlap others. This is checked after all edits of a call, so clips can trade places. Automation follows moved and duplicated clips, as far as they still reach if the same call shortens them; on another track, plugin automation stays behind.

Playing, stopping and seeking are not undo steps. If the user has a metronome count-in, `transport` reports `playing` at once, but the playhead moves only after the count-in. Seeking clears the user's time selection, as playback would start there instead.

While the user drags something, edits wait up to 10 seconds, then fail with a request to try again. While the user records, edits are refused. Reading always works.

## Plugins and Undo

Two kinds of history are kept apart:

| History | Contains | Undone by |
| --- | --- | --- |
| Project | Edits in the DAW, including the controls on device cards, and all agent edits including `params_set` | Cmd+Z in the main window, `history` |
| One per plugin instance | What the user changed in that plugin's window | Cmd+Z in that window |

- A plugin's history survives closing its window. When it is empty, Cmd+Z there does nothing; it never falls through to the project.
- `params_set` does not go through `edit_project`. It records the values the plugin reports back, and undo skips any parameter changed since.
- Anything the DAW changes in a live plugin must call `plugin_changed_by_daw`, so it is not recorded as a user gesture. A plugin's saved state may follow only with the next audio block; until then (`DeviceHistory::settle`), a different state alone is not a gesture.
- Before the DAW changes a live plugin, `record_plugin_step` keeps what the user did there and was not recorded yet.
- Automation is not a gesture, and neither is the value it leaves behind when it is removed. Every change to automation must reach `sync_automated_params`, as it does through `sync_engine` and `sync_track_automation`.
- Reading or setting a VST3 or AU plugin locks out its audio thread, which then skips a block. `BlockLock` (`crates/daw-host/src/block_lock.rs`) times this to fall between two blocks, and the MIDI of a block that is skipped anyway is delivered with the next.
- Agent changes to plugins mark the project as unsaved, and saving stores the plugins' full state.

## Listening

`render_analyze` renders offline with a second instance of each plugin, so playback and open plugin windows are not disturbed. Plugins are created and dropped on the UI thread; rendering and measuring run in the background.

It reports loudness (LUFS), peak, RMS, stereo correlation, and the share of energy per frequency band, or `silent`. Plugins that could not be rendered are listed. A single audio or MIDI track can be heard alone, through the tracks it plays into but without what else they carry; a return track cannot.

## Adding a Tool

1. Define its arguments in `tools.rs` and add one entry to the `tools!` table. Doc comments on arguments are sent to the agent: keep them short and written for it.
2. Put caps in `limits.rs`; use `Batch` for lists the agent sends.
3. Handle the new `Command` in `run_command`. Edit the project through `edit_project`.
4. Test it in `apps/daw/src/app/control/tests.rs`, including the error an agent is most likely to cause.

## Known Limits

- Instruments and MIDI effects can only be added to MIDI tracks; other tracks carry no notes. A VST3 plugin without `moduleinfo.json` passes for an audio effect until it was loaded once: an agent's edit is then refused, while the user is told that it needs a MIDI track.
- New plugins go last in the chain; an agent cannot reorder devices, only the user can.
- A preset chosen from a plugin's native menu is noticed at the next click in its window, or when the project would be closed.
- With several DAWs open, an agent reaches only the most recently started one.
