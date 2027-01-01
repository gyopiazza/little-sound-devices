# DAW

The desktop digital audio workstation context covering musical arrangement, real-time audio and MIDI processing, third-party plugin hosting, studio UI, and control by AI agents.

## Language

### Workspace & Views

**Project**:
The root saved `.daw` document containing tempo, time signature, **Loop Region**, **Tracks**, **Return Tracks**, and the **Master Track**.
_Avoid_: Song, Set, Session, Arrangement (as a file)

**Project Folder**:
The folder holding a **Project** and, in `Media`, the audio that belongs to it: recorded takes and joined clips. Moving or copying it takes everything along except **External Audio Files**.
_Avoid_: Bundle, Package

**External Audio File**:
An audio file a **Project** uses that is not in its **Project Folder**, such as a sample from a library. The DAW never moves or changes it.
_Avoid_: Linked file, Reference

**Collect Audio Files**:
Copying every **External Audio File** into the **Project Folder** and using the copies from then on.
_Avoid_: Consolidate, Import

**Missing Audio File**:
An audio file that is no longer where the **Project** expects it. Its **Audio Clips** keep their place, length and **Warp Markers**.
_Avoid_: Offline file, Broken link

**Arrangement**:
The horizontal time-based workspace showing **Tracks**, **Clips**, **Automation Lanes**, and the **Loop Region**.
_Avoid_: Timeline (as the panel name)

**Mixer**:
The vertical channel-strip workspace controlling **Track** **Volume**, **Pan**, mute, solo, **Record Arm**, **Sends**, **Routing**, and **Device Chain**.
_Avoid_: Console

**Clip Detail**:
The bottom editor workspace showing the **Piano Roll** for the selected **MIDI Clips** or the waveform editor for a selected **Audio Clip**.

**Active Clip**:
The one **Clip** among those selected that **Clip Detail** is about: the lanes below the **Piano Roll** are its own, and it lies in front of the other **Edited Clips**.
_Avoid_: Focused Clip, Primary Clip, Current Clip

**Edited Clips**:
The selected **MIDI Clips** that the **Piano Roll** shows together, each where it is in the **Arrangement** and on its grid. There are none while the **Active Clip** is an **Audio Clip**.
_Avoid_: Open Clips, Multi-Clip Selection

**Clip Bar**:
The bar above the **Piano Roll** that shows where one of several **Edited Clips** is in the **Arrangement**, in the colour of its **Track**, with the ends of its **Clip Region**. Selected **Clip Bars** are dark: commands in the **Piano Roll** apply to their **Clips**, or to none without any, and their **Clip Regions** change together.
_Avoid_: Loop Bar, Clip Tab, Region Lane

**Title Bar**:
The name and colour, in the **Scrub Area** below the **Clip Bars**, of the **Active Clip** or of the one whose **Clip Bar** is pointed at. A **Clip** without a name of its own is called like its **Track**.
_Avoid_: Clip Header

**Piano Roll**:
The pitch-by-time editor inside **Clip Detail** for creating and editing **MIDI Notes** in the **Edited Clips**.
_Avoid_: MIDI Editor

**Velocity Lane**:
The strip below the **Piano Roll** for editing the velocity of each **MIDI Note** of the **Active Clip**.

**Probability Lane**:
The strip below the **Piano Roll** for editing the **Probability** of each **MIDI Note** of the **Active Clip**.
_Avoid_: Chance Lane

**Release Velocity Lane**:
The strip below the **Piano Roll** for editing the **Release Velocity** of each **MIDI Note** of the **Active Clip**.

**Slide Lane**, **Pressure Lane**:
The strips below the **Piano Roll** that show and edit the **Slide** or **Pressure** of each **MIDI Note** of the **Active Clip** over its duration. **Pitch Bend** has no lane: it is shown over the notes, with a row for each semitone.
_Avoid_: Expression Lane (for one of them), Pitch Bend Lane

**Draw Mode**:
The **Piano Roll** editing mode in which dragging creates **MIDI Notes** directly instead of box-selecting them, and draws values and **Note Expression** over the notes it passes. In a lane with selected notes, it draws over those only. Notes are moved and resized as without it, and **Pitch Bend** is drawn from its line.
_Avoid_: Write, Write Mode

**Focus Mode**:
The **Piano Roll** mode in which only **MIDI Notes** of the **Active Clip** can be selected and edited, while the notes and **Clip Bars** of the other **Edited Clips** are gray. It lasts only as long as its key is held if the mouse is used meanwhile.
_Avoid_: Solo Clip, Isolate, Lock

**Browser**:
The side panel for finding **Plugins**, **Samples**, and MIDI files and adding them to the **Project**.
_Avoid_: Library (for the whole panel), File Browser

**Place**:
A folder the user added to the **Browser** to find the **Samples** and MIDI files in it.
_Avoid_: Location, Favorite

**Sample**:
An audio file listed in the **Browser**, which becomes an **Audio Clip** once added to the **Project**.
_Avoid_: Sound

**Preview**:
Listening to a **Sample** from the **Browser** alongside the **Project**, without adding it.
_Avoid_: Audition

**Command Palette**:
The searchable list of commands and **Plugins**, ordered by what is currently selected.

---

### Tracks & Routing

**Track**:
A single signal lane in a **Project**, classified as an **Audio Track**, **MIDI Track**, **Return Track**, or **Master Track**. The user sets the order, which the **Arrangement** and the **Mixer** share: **Return Tracks** come after the other **Tracks**, and the **Master Track** is last.
_Avoid_: Channel (for the whole track), Bus Track

**Selected Tracks**:
The **Tracks** that commands and **Mixer** controls apply to together. Shift-click selects all up to a **Track**, and Cmd- or Ctrl-click adds or removes one. A control of one of them changes all: switches and choosers give each the same setting, while **Volume**, **Pan** and **Sends** keep the differences between them. A control of any other **Track** changes only that one. The **Devices Panel** shows one of them.
_Avoid_: Track Group, Linked Tracks

**Audio Track**:
A user **Track** that holds **Audio Clips** and processes stereo audio from clips or an input source.

**MIDI Track**:
A user **Track** that holds **MIDI Clips** and sends **MIDI Notes** to an **Instrument** **Device** or MIDI output.

**Return Track**:
A shared auxiliary **Track** labeled by a letter for its place (`A`, `B`, …) that sums **Sends** from user **Tracks** for shared effects.
_Avoid_: Return Bus, Aux, Bus

**Master Track**:
The singleton final summing **Track** of a **Project** that feeds the main **Audio Interface** output and cannot be deleted.
_Avoid_: Main, Main Out, Master Bus

**Send**:
A post-fader gain tap from a user **Track** into a specific **Return Track**.
_Avoid_: Aux Send

**Routing**:
A **Track**'s audio and MIDI input/output configuration, including source, destination, **Audio Channel**, **MIDI Channel**, **MPE**, **Tap Point**, and **Monitor Mode**.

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
A **Track**'s stereo output level after **Volume**, **Pan** and **Mute**, in dB. A bright bar shows the average power (RMS), close to how loud it sounds; the dimmed bar above it shows the peak, which rises at once and falls steadily. Red means clipping: 0 dB or more.
_Avoid_: VU Meter, Level Meter

**Held Peak**:
The line in a **Peak Meter** at the highest peak of the last moments.
_Avoid_: Peak Line, Peak Hold

---

### Clips & Musical Content

**Clip**:
A bounded **Audio Clip** or **MIDI Clip** placed on a user **Track** in the **Arrangement**, with a **Clip Span** and a **Clip Region**. Clips on a **Track** never overlap: a clip placed over others cuts off what is under it, which dragging an edge of the cut clip brings back.
_Avoid_: Region (for the clip itself)

**Audio Clip**:
A **Clip** referencing a stereo audio buffer whose playback is bounded by its **Clip Region** and optional **Clip Loop**, with its own **Clip Gain**, **Clip Pitch**, and **Warping**.

**Clip Gain**:
The level of a single **Audio Clip**, applied before its **Track**'s **Device Chain** and **Volume**.
_Avoid_: Clip Volume

**Clip Pitch**:
The transposition of an **Audio Clip** in semitones.
_Avoid_: Pitch (unqualified, for clips)

**Clip Region**:
The active slice of a **Clip**'s underlying audio or MIDI content played on each pass, keeping trimmed content outside it intact. It is edited in **Clip Detail** and does not change the **Clip Span**.
_Avoid_: Sample Region, Audio Clip Region

**Clip Span**:
The stretch of the **Arrangement** a **Clip** takes up, from its start to its end **Beat**. It is independent of the **Clip Region**: a shorter span hides part of the region, a longer one repeats it.
_Avoid_: Clip Length, Total Length, Size

**MIDI Clip**:
A **Clip** containing **MIDI Notes** positioned relative to the clip start, bounded by its **Clip Region** and optional **Clip Loop**.

**MIDI Note**:
A single musical event in a **MIDI Clip** defined by **Pitch**, velocity, start **Beat**, duration, **Probability**, **Release Velocity**, and optional **Note Expression**.

**Pitch**:
A MIDI note number (`0`–`127`) representing musical pitch.
_Avoid_: Note (when referring to the numeric pitch field), Pitch (for **Pitch Bend**)

**Probability**:
The chance that a **MIDI Note** sounds each time playback reaches it.
_Avoid_: Chance

**Note Expression**:
How a single **MIDI Note** changes while it sounds: an envelope each for **Pitch Bend**, **Slide**, and **Pressure**, relative to the start of the note. Only heard on a **MIDI Track** with **MPE** on.
_Avoid_: Per-note Automation, Articulation, Modulation

**Expression Point**:
A single timed value of the **Note Expression** of a **MIDI Note**. Those before the start or after the end of the note are kept, but not shown.
_Avoid_: Automation Point, Breakpoint

**Pitch Bend**:
The **Note Expression** that moves the sound of a note away from its **Pitch**, by up to 48 semitones either way. It **Snaps** to whole semitones whenever notes snap to the grid; Shift while dragging goes between them.
_Avoid_: Pitch, Tuning, Glide

**Slide**:
The **Note Expression** for moving a finger along a key, from `0` to `1` with `0.5` as neutral. MIDI controller 74 carries it.
_Avoid_: Timbre, Brightness, CC 74, Y

**Pressure**:
The **Note Expression** for pressing a held key harder, from `0` to `1`.
_Avoid_: Aftertouch, Z

**Release Velocity**:
How fast the key of a **MIDI Note** is let go (`0`–`127`). Like **Note Expression**, only heard with **MPE** on.
_Avoid_: Note-off Velocity, Lift

**Clip Loop**:
The repeating cycle of a **Clip** when its **Clip Span** reaches past the end of its **Clip Region**.

---

### Warping

**Warping**:
Stretching an **Audio Clip** in time so that it keeps to the **Project** tempo.
_Avoid_: Time-stretching (for the feature), Elastic Audio

**Warp Marker**:
A pin holding one moment of an **Audio Clip**'s source audio at a **Beat** within the clip.
_Avoid_: Stretch Marker, Anchor

**Warp Mode**:
The method used for **Warping** an **Audio Clip**: Beats, Tones, Texture, Re-Pitch, Complex, or Complex Pro.
_Avoid_: Stretch Algorithm

**Segment BPM**:
The tempo of an **Audio Clip**'s source audio from one **Warp Marker** to the next, or of the whole clip when none is selected.
_Avoid_: Clip BPM, Original Tempo

---

### Devices, Plugins & Hardware I/O

**Device**:
A single processor slot in a **Track**'s **Device Chain**, backed by a hosted **Plugin** or native processor.
_Avoid_: FX, Insert, Plugin (for the track slot itself)

**Device Chain**:
The ordered sequence of **Devices** on a **Track** through which its audio and MIDI signal flows. Dragging the cards of **Devices** changes the order; to get to another **Track**, they are cut or copied and pasted, with their settings but without their **Automation Lanes**.
_Avoid_: Rack, FX Chain

**Devices Panel**:
The panel at the bottom that shows the **Device Chain** of the selected **Track**, a card for each **Device**. Several can be selected, like **Selected Tracks**, and pasted ones go in front of them, or else to the end. It is one, two or three rows of **Controls** high.
_Avoid_: Device View, Rack

**Control**:
A knob, fader, toggle or menu on the card of a **Device** that sets one parameter of its **Plugin**. The user picks which there are; until then, a **Plugin** with few parameters shows all of them, and a larger one those it suggests, if it does. One that automation moves follows the **Playhead** and cannot be dragged.
_Avoid_: Macro, Mapping

**Device Meter**:
The **Peak Meter** at the right of a device card, with the level of what that **Device** puts out. A bypassed **Device** has none.
_Avoid_: Output Meter

**Scope**:
The waveform of what a **Device** puts out right now, on its card. Off until **Show Scope** in the card's menu, and saved with the project. Quiet sound is enlarged, as the **Device Meter** shows the level.
_Avoid_: Oscilloscope, Waveform View

**Default Controls**:
The **Controls** that new **Devices** of a **Plugin** start with, in all **Projects**. Changing them leaves existing **Devices** alone.
_Avoid_: Preset, Template

**Plugin**:
An installable third-party audio component (VST3, CLAP, or AudioUnit) discovered in the catalog and instantiated into a **Device**.
_Avoid_: Device (for uninstalled catalog entries), Audio Units (prefer AudioUnit)

**Instrument**:
A **Plugin** or native **Device** that generates audio from incoming MIDI.

**Effect**:
A **Plugin** or native **Device** that processes audio in-place.
_Avoid_: FX

**MIDI Effect**:
A **Plugin** or native **Device** on a **MIDI Track** that turns incoming **MIDI Notes** into other notes, such as an arpeggiator.
_Avoid_: Note Effect

**Plugin Editor**:
A hosted **Plugin**'s native graphical window opened from a **Device**.
_Avoid_: Plugin GUI

**Plugin History**:
The undo steps of one **Device** for changes made in its **Plugin Editor**, kept apart from the **Project**'s own undo steps.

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

**MPE**:
MIDI Polyphonic Expression: a switch in a **MIDI Track**'s **Routing** that gives each sounding **MIDI Note** a **MIDI Channel** of its own (`2`–`16`), which carries its **Note Expression**; input is read the same way. **Notes** of clips, held keys and other **Tracks** that meet on one channel share their expression.
_Avoid_: Multi-channel Mode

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
The **Beat** position in the **Arrangement** where **Transport** playback starts when launched normally (set by clicking a **Track**, making a **Time Selection** or dragging a marquee, but not by selecting **Clips** by their title bar; undo leaves it where it is; defaults to the start of the **Arrangement**).
_Avoid_: Start Marker, Edit Cursor

**Time Selection**:
A range of **Beats** across one or more **Tracks** or **Automation Lanes** in the **Arrangement** that edits and playback can be limited to. It is drawn beside **Clips** or in their body with a marquee, which also selects the **Clips** it touches; with Shift, the marquee extends what is selected, including everything in between. The outline of **Clips** shows the part that edits apply to; selecting **Clips** by their title bar selects no time.
_Avoid_: Range, Time Range

**Follow**:
Turning the page of the **Arrangement** and **Clip Detail** to keep the **Playhead** in view during playback. It pauses when the user edits the timeline or scrolls it sideways, until playback restarts, the user places the **Playhead**, or they press the Follow switch.
_Avoid_: Auto-scroll, Follow Playhead

**Metronome**:
The click that marks each beat of the bar while **Transport** is playing.
_Avoid_: Click Track

**Count-In**:
The bars of **Metronome** clicks heard before the **Playhead** starts moving.
_Avoid_: Pre-roll

**Time Ruler**:
The top horizontal bar-and-time strip in the **Arrangement** and **Clip Detail** showing bar numbers and timestamps, where clicking or dragging moves the **Playhead** and **Insert Marker**.
_Avoid_: Timeline Ruler, Beat-Time Ruler

**Scrub Area**:
The horizontal strip in the **Arrangement** and **Clip Detail** where clicking immediately starts or jumps playback to that **Beat**. In the **Arrangement**, it also shows the **Insert Marker** triangle.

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

---

### Agent Control

**Agent**:
An AI program outside the DAW that reads and edits the open **Project**.
_Avoid_: Assistant, Bot

**Agent Control**:
The setting that allows **Agents** to work on the open **Project**, off by default.
_Avoid_: Remote Control
