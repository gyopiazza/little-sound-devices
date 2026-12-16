# DAW

The desktop digital audio workstation context covering musical arrangement, real-time audio and MIDI processing, third-party plugin hosting, and studio UI.

## Language

### Workspace & Views

**Project**:
The root saved `.daw` document containing tempo, time signature, **Loop Region**, **Tracks**, **Return Tracks**, and the **Master Track**.
_Avoid_: Song, Set, Session, Arrangement (as a file)

**Arrangement**:
The horizontal time-based workspace showing **Tracks**, **Clips**, **Automation Lanes**, and the **Loop Region**.
_Avoid_: Timeline (as the panel name)

**Mixer**:
The vertical channel-strip workspace controlling **Track** **Volume**, **Pan**, mute, solo, **Record Arm**, **Sends**, and **Routing**.
_Avoid_: Console

**Clip Detail**:
The bottom editor workspace showing the **Piano Roll** for a selected **MIDI Clip** or the waveform editor for a selected **Audio Clip**.

**Piano Roll**:
The pitch-by-time editor inside **Clip Detail** for creating and editing **MIDI Notes** in a **MIDI Clip**.
_Avoid_: MIDI Editor

**Draw Mode**:
The **Piano Roll** editing mode in which dragging creates **MIDI Notes** directly instead of box-selecting them.
_Avoid_: Write, Write Mode

---

### Tracks & Routing

**Track**:
A single signal lane in a **Project**, classified as an **Audio Track**, **MIDI Track**, **Return Track**, or **Master Track**.
_Avoid_: Channel (for the whole track), Bus Track

**Audio Track**:
A user **Track** that holds **Audio Clips** and processes stereo audio from clips or an input source.

**MIDI Track**:
A user **Track** that holds **MIDI Clips** and sends **MIDI Notes** to an **Instrument** **Device** or MIDI output.

**Return Track**:
A shared auxiliary **Track** labeled by letter (`A`, `B`, …) that sums **Sends** from user **Tracks** for shared effects.
_Avoid_: Return Bus, Aux, Bus

**Master Track**:
The singleton final summing **Track** of a **Project** that feeds the main **Audio Interface** output and cannot be deleted.
_Avoid_: Main, Main Out, Master Bus

**Send**:
A post-fader gain tap from a user **Track** into a specific **Return Track**.
_Avoid_: Aux Send

**Routing**:
A **Track**'s audio and MIDI input/output configuration, including source, destination, **Audio Channel**, **MIDI Channel**, **Tap Point**, and **Monitor Mode**.

**Tap Point**:
The stage in a source **Track**'s signal chain (`Pre FX`, `Post FX`, or `Post Mixer`) where another **Track** taps its audio.
_Avoid_: Post-fader (when referring to `Post Mixer`)

**Monitor Mode**:
A **Track**'s input-monitoring setting (`In`, `Auto`, or `Off`) determining when live input is heard relative to **Clip** playback.

**Record Arm**:
A user **Track**'s state enabling live audio or MIDI capture onto that **Track** while **Transport** recording is active.

**Volume**:
A **Track**'s linear mixer gain level.
_Avoid_: Gain, Fader (for the parameter itself)

**Pan**:
A **Track**'s stereo balance from left to right.
_Avoid_: Panning

**Peak Meter**:
A **Track**'s stereo output level readout with smoothed decay.

---

### Clips & Musical Content

**Clip**:
A bounded **Audio Clip** or **MIDI Clip** placed on a user **Track** in the **Arrangement**, with a start **Beat**, total length, and **Clip Region**.
_Avoid_: Region (for the clip itself)

**Audio Clip**:
A **Clip** referencing a stereo audio buffer whose playback is bounded by its **Clip Region** and optional **Clip Loop**.

**Clip Region**:
The active slice of a **Clip**'s underlying audio or MIDI content played on each pass, keeping trimmed content outside it intact.
_Avoid_: Sample Region, Audio Clip Region

**MIDI Clip**:
A **Clip** containing **MIDI Notes** positioned relative to the clip start, bounded by its **Clip Region** and optional **Clip Loop**.

**MIDI Note**:
A single musical event in a **MIDI Clip** defined by **Pitch**, velocity, start **Beat**, and duration.

**Pitch**:
A MIDI note number (`0`–`127`) representing musical pitch.
_Avoid_: Note (when referring to the numeric pitch field)

**Clip Loop**:
The repeating cycle of a **Clip** when its **Arrangement** length exceeds the length of its **Clip Region**.

---

### Devices, Plugins & Hardware I/O

**Device**:
A single processor slot in a **Track**'s **Device Chain**, backed by a hosted **Plugin** or native processor.
_Avoid_: FX, Insert, Plugin (for the track slot itself)

**Device Chain**:
The ordered sequence of **Devices** on a **Track** through which its audio and MIDI signal flows.
_Avoid_: Rack, FX Chain

**Plugin**:
An installable third-party audio component (VST3, CLAP, or AudioUnit) discovered in the catalog and instantiated into a **Device**.
_Avoid_: Device (for uninstalled catalog entries), Audio Units (prefer AudioUnit)

**Instrument**:
A **Plugin** or native **Device** that generates audio from incoming MIDI.

**Effect**:
A **Plugin** or native **Device** that processes audio in-place.
_Avoid_: FX

**Plugin Editor**:
A hosted **Plugin**'s native graphical window opened from a **Device**.
_Avoid_: Plugin GUI

**Audio Interface**:
A hardware or virtual system audio input or output endpoint selected in Settings or **Routing**.
_Avoid_: Audio Device, Playback Device, Capture Device

**Audio Channel**:
A mono channel or stereo channel pair on an **Audio Interface**.

**MIDI Port**:
A hardware or virtual system MIDI input or output endpoint enabled in Settings or **Routing**.
_Avoid_: MIDI Device

**MIDI Channel**:
A 1-based MIDI protocol channel (`1`–`16`) or `All` filter in a **MIDI Track**'s **Routing**.

---

### Automation

**Automation Lane**:
A parameter timeline beneath a **Track** in the **Arrangement** bound to one **Automation Target**.
_Avoid_: Envelope (for the lane itself)

**Automation Point**:
A single timed, normalized value and curve node on an **Automation Lane**.
_Avoid_: Breakpoint

**Automation Target**:
The specific **Mixer** parameter (**Volume**, **Pan**, mute, or **Send**) or **Device** parameter controlled by an **Automation Lane**.

---

### Transport, Time & Grid

**Transport**:
The global playback, recording, tempo, time signature, and **Loop Region** state of a **Project**.

**Playhead**:
The live current playback position along the **Arrangement** timeline.
_Avoid_: Cursor, Playback Position

**Insert Marker**:
The **Beat** position in the **Arrangement** where **Transport** playback starts when launched normally (set by clicking a **Track** or starting a selection; defaults to the start of the **Arrangement**).
_Avoid_: Start Marker, Edit Cursor

**Time Ruler**:
The top horizontal bar-and-time strip in the **Arrangement** and **Clip Detail** showing bar numbers and timestamps, where clicking or dragging moves the **Playhead** and **Insert Marker**.
_Avoid_: Timeline Ruler, Beat-Time Ruler

**Scrub Area**:
The horizontal strip below the **Loop Region** and above the **Tracks** in the **Arrangement** where clicking immediately starts or jumps playback to that **Beat**, and where the **Insert Marker** triangle is displayed.

**Loop Region**:
The start-and-length **Beat** range in the **Arrangement** that the **Playhead** wraps around when **Transport** looping is enabled.
_Avoid_: Cycle, Loop Bounds

**Beat**:
The primary musical time unit for **Clip** placement, **MIDI Notes**, **Automation Points**, and the **Loop Region**.
_Avoid_: Quarter Note

**Frame**:
A single time step across all channels of an audio stream (one left/right sample pair in stereo).
_Avoid_: Sample (when counting time positions or buffer lengths)

**Grid**:
The musical **Beat** subdivision shown in the **Arrangement** and **Clip Detail** (Adaptive or Fixed).

**Snap**:
Aligning edits such as dragging, resizing, and nudging to active **Grid** lines.
_Avoid_: Quantize
