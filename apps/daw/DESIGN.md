---
version: alpha
name: DAW
description: Dark, dense and flat. A studio tool in which the music has the colour and the controls stay out of the way.
colors:
  primary: "#E8A85A"
  accent-dim: "#6E512E"
  bg-dark: "#1A1C1F"
  bg-panel: "#222428"
  bg-surface: "#2B2E33"
  bg-elevated: "#33373E"
  bg-selected: "#454C59"
  bg-inset: "#141619"
  seam: "#121316"
  border: "#3E424A"
  border-strong: "#565C67"
  text-primary: "#E2E5EA"
  text-muted: "#8E95A0"
  clip-receded: "#484C54"
  mute-off: "#454A52"
  solo-active: "#4B9CD3"
  arm-active: "#E05A5A"
  record: "#E03E3E"
  automation: "#FF5A5A"
  probability: "#6BB5D8"
  expression: "#D0B0FF"
  selection: "#7CB8FF"
  warning: "#E07A5F"
typography:
  caption:
    fontFamily: system-ui
    fontSize: 9px
    fontWeight: 400
  label:
    fontFamily: system-ui
    fontSize: 10px
    fontWeight: 400
  body:
    fontFamily: system-ui
    fontSize: 11px
    fontWeight: 400
  title:
    fontFamily: system-ui
    fontSize: 12px
    fontWeight: 600
  heading:
    fontFamily: system-ui
    fontSize: 14px
    fontWeight: 600
rounded:
  small: 2px
  medium: 4px
  large: 8px
spacing:
  s2: 2px
  s4: 4px
  s6: 6px
  s8: 8px
  s12: 12px
  s16: 16px
  control-small: 16px
  control-medium: 20px
  control-large: 24px
omitted:
  - section: motion
    reason: Nothing is animated, so there are no durations or curves to share.
components:
  button:
    backgroundColor: "{colors.bg-elevated}"
    textColor: "{colors.text-primary}"
    typography: "{typography.label}"
    rounded: "{rounded.medium}"
    height: "{spacing.control-small}"
    padding: 0 6px
  button-hover:
    backgroundColor: "{colors.bg-selected}"
  frame:
    backgroundColor: "{colors.bg-inset}"
    rounded: "{rounded.medium}"
    height: "{spacing.control-large}"
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.bg-dark}"
  dialog-button:
    height: "{spacing.control-medium}"
    padding: 0 8px
  toggle-pill:
    backgroundColor: "{colors.mute-off}"
    textColor: "{colors.text-primary}"
    typography: "{typography.label}"
    rounded: "{rounded.medium}"
    height: "{spacing.control-small}"
    padding: 0 6px
  toggle-pill-quiet:
    backgroundColor: "{colors.bg-surface}"
  toggle-pill-active:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.bg-dark}"
  chooser:
    backgroundColor: "{colors.bg-elevated}"
    textColor: "{colors.text-primary}"
    typography: "{typography.label}"
    rounded: "{rounded.medium}"
    height: "{spacing.control-small}"
    padding: 0 4px
  panel-header:
    backgroundColor: "{colors.bg-panel}"
    textColor: "{colors.text-primary}"
    typography: "{typography.title}"
    height: "{spacing.control-large}"
    padding: 0 12px
  dialog:
    backgroundColor: "{colors.bg-elevated}"
    rounded: "{rounded.large}"
    padding: "{spacing.s16}"
---

# DAW Design

In the format of [DESIGN.md](https://github.com/google-labs-code/design.md). The values above are those of the theme in [`dark.rs`](../../crates/daw-ui/src/theme/dark.rs), which has the rest of them too. Change both together: `design_md_has_the_values_of_the_theme` compares them.

## Overview

People look at this app for hours, often in a dark room, and at many tracks at once. So it is **dark, dense and flat**: small text, tight and even spacing, and surfaces told apart by their shade. Colour means something: a track, a state, or a selection. When in doubt, look at how the same thing is done elsewhere in the app and do it the same way.

## Colors

- **Primary** (`accent` in the code) is for what is on, what is dragged and the main button of a dialog. It is not a decoration. A line of `stroke.thick` in it shows the gap where something dragged will land; without the line, dropping it changes nothing. What follows the pointer has the name of what is dragged, or says how many there are.
- **Backgrounds** go from `bg-inset` for wells over `bg-dark`, `bg-panel` and `bg-surface` to `bg-elevated` for what can be pressed. `bg-selected` is what is selected.
- **Text** is `text-primary`, or `text-muted` for what explains or is off.
- **States have colours of their own**: `solo-active`, `arm-active`, `record`, `automation`, `probability`, `expression`, `warning`. Do not use one of them for something else.
- **`warning`** is for what is broken until the user does something: the title bar of a clip whose audio is missing, and the count of such files in the browser, and Note Expression that is shown but not heard. Say it where the user is, with the button that solves it beside it.
- **Track colours** are the user's. They are saved in projects and stay in `daw-core`. A clip has no colour of its own, but always that of its track. What shows them turns `clip-receded`, a gray not far from the background, while it cannot be edited, such as the notes and bars of other clips in Focus Mode, or while it has to make way for a clip of the same colour that is pointed at. A selected note always shows, dimmed if its clip does not play it, so that no command changes a note that cannot be seen.

Name a colour by what it is for, not by how it looks.

## Typography

The system font in five sizes: `caption` for rulers, keys and badges, `label` for values, buttons and fields, `body` for names, rows and messages, `title` for panel titles and the time, `heading` for dialogs. Weight sets apart what has the same size: medium for names and values, strong for titles.

Value text comes from `format_db` and `format_pan`.

## Layout

The scales are short on purpose: six gaps, three control heights, two line widths. Two steps that are hard to tell apart look like a mistake, so take the nearest step and never add one in between.

### Even insets

**A control at the end of a bar or frame is as far from the side as it is from the top and bottom.** A pill 16 high in a bar 24 high has 4 above, 4 below, and 4 beside it.

- Work the inset out with `end_inset(bar, control)`, or `header_end_inset()` in a `panel_header`, so that it follows when a height changes. It need not be a step of the scale.
- Measure from the outer edge. In a frame with a border, take off the width of the border, as the Follow button in the transport bar does.
- **Leave `s2` clear between the border of a frame and a control in it.** With less, the two lines run together. The height of the control follows from that, and need not be one of the control heights: 24 − 2 × (1 + 2) = 18 for the Follow button.
- It holds for upright bars too, such as the rail of the mixer: there the gap above the first button is the one beside it.
- Where controls fill the width of a section, such as a mixer strip or a track header, pad the section by the same step on all sides.
- What sits inside a small control, such as the icons in a device slot of the mixer, fills its height and touches its ends.

A control is what has a box and can be pressed or dragged. **Text, swatches and badges are not controls**: at the end of a bar they keep its text padding, which is 12 in a panel header and 8 in a track header cap or a card. A bar with a title on the left and a button on the right therefore has different padding at its two ends. In a card whose text sets its height, such as a `SettingRow`, a control keeps the padding of the card.

### Clip bars

With several clips in the Piano Roll, each has a solid bar above the notes, a row for each track, set apart by dark gaps of `stroke.thin`. All are equally prominent, whichever is active: what is selected is `bg-inset` with an edge in its colour, and what is only a repeat is darker. The markers at the ends of a region are `bright` with a dark edge, as they have to be seen on every track colour. In the notes, but not in the lanes below, the ends of a region show while its bar is pointed at, and only what is outside of all clips is dimmed. The bars take less than half of the room they share with the notes and lanes: with many rows or in a low panel they get lower than they can be made by hand.

### Lanes of the Piano Roll

The lanes below the notes take half of the panel at most, and always leave a few rows of notes. If there is no room for all of them, they scroll. What is needed now and then does not get a pill in the header, but an entry in a menu, such as Expression.

An envelope is a line of `stroke.thick` with a dot for every point that can be dragged, like automation. Over notes, its line and dots are bigger and have a dark edge, as they have to be seen on every track colour, and it takes the place of the name of the note. In a lane where notes overlap, those that a selected one hides from editing are dimmed. Over notes, a stem joins a line that starts away from its note to that note. The bend that is pointed at, dragged or drawn is tied to its note by a faint fill and an outline in its colour, and all others are dimmed, as they are beside those of selected notes. Points closer together than a dot are not drawn, and at the left and right of the view a dot is moved in, so that all of it shows beside the line of the region.

### Device cards

The Devices Panel is one, two or three rows of controls high and never in between, so its cards have no gaps and its controls always have the same size. Controls go down one column after the other, each with the name and value of its parameter below it. A fader has a column of its own, and looks like a knob where there is only one row. A control that automation moves is in the colour `automation` and cannot be dragged. At the right of every card that makes or changes sound is a meter as high as its controls, without marks, as only the levels before and after a device matter here. A scope, if it is on, is left of the meter and as high.

## Elevation & Depth

Panels are flat and are told apart by shade, a thin border, or the dark seam at which they are resized. Only what floats above the app has a shadow: dialogs and menus. Dialogs also dim what is behind them.

## Shapes

`small` for what is too small for more, such as notes, swatches and badges, `medium` for buttons, fields, clips and cards of text, `large` for dialogs, and for cards with controls in their corners. Dots that show a state are round; buttons are not.

**What stands in the same bar has the same radius.** A frame around several controls is as round as the buttons beside it, `medium`, whatever it has in it.

### Nested corners

**What sits in a rounded corner has the radius `max(0, outer radius − gap)`.** The two curves then share a centre, and the gap is as wide in the corner as along the sides. With the same radius on both, the gap bulges in the corner and looks like a mistake.

- Work it out with `nested_radius(outer, gap)`, and hand it to a pill with `.radius(…)` or to a button with `.rounded(…)`. Like an even inset, it need not be a step of the scale.
- Measure the gap from the outer edge, border included. A header or a fill that touches the inside of a border has the width of the border as its gap; what covers the border has none, and the same radius.
- **Keep the gap smaller than the outer radius, so that what is inside stays round.** In a bar the radius of the frame is given, so make the control higher: the Follow button is 18 high in a frame of 24, which leaves a gap of 3 and a radius of 4 − 3 = 1. At `control-small` the gap would be 4, and the button square. A card stands on its own and can be `large` instead, as those of devices are.
- Where the two gaps to the corner differ by a pixel, because of a border, take the wider one.
- It holds within reach of the corner, which is as far as the outer radius goes. What is further in, such as the buttons of a dialog 16 from its edges, is not nested and keeps its own radius.
- The menus of `gpui-kit` round their rows themselves and cannot be told otherwise.

## Motion & Micro-interaction

Nothing is animated: hovering, switching and opening happen at once. Only what shows the sound or the time moves, which is the playhead, the time, the meters and the scopes, and the overlay draws those. This also keeps the app from drawing frames while it plays, see [AGENTS.md](AGENTS.md).

## Voice & Content Strategy

- **Terms** are those of [GLOSSARY.md](GLOSSARY.md), also on buttons: "Open Plugin Editor", not "Open UI".
- **Commands**, on buttons and in menus, are verbs in title case: "Rescan Plugins", "Add Folder…".
- **Descriptions and messages** are sentences.
- **"…"** is one character, not three dots. It ends a command that asks for more before it does something, and a message about what is still going on: "Scanning plugins…".
- **Errors** say what failed and, if known, why.

## Components

Components are in [`crates/daw-ui`](../../crates/daw-ui/src), and those that know the app in [`widgets.rs`](src/ui/widgets.rs).

- **Reuse before building**: check `crates/daw-ui` (`TogglePill`, `HorizontalSlider`, `EditableReadout`, `SettingRow`, `TimeRuler`, `OverlayScrollbar`, `RegionHandles`, `ModalBackdrop` with `dialog_card`, the smaller pieces in `parts.rs` such as `panel_header` and `control_field`, the painters in `paint.rs`, …), `widgets.rs`, then `gpui-kit` before writing a new control, so the same control looks and behaves the same everywhere.
- **Extend, don't fork**: if a component almost fits, add a builder option to it instead of a local copy. Move a control to `crates/daw-ui` once a second view needs it, keeping it free of app state.

There is one of each:

| For | Take |
|---|---|
| What does something at once | `button`, or `dialog_button` in a dialog, with `.primary()`, `.danger()` or `.ghost()` if need be |
| What is on or off | `TogglePill` in a panel, `Switch` in the settings |
| One of a few choices, all shown | `segment` |
| Picking a value from a menu | `Chooser`, wired up with `value_menu`, which also hides the overlay while the menu is open |
| A value to drag | `control_field`, `HorizontalSlider`, `VerticalFader` or `Knob` |
| The kind of a track or the format of a plugin | `KindLabel`, always in the same quiet colour |
| Every menu | `PopupMenu` of `gpui-kit` |

### Theme

- **No literals in views**: every colour, size, weight, opacity and icon is a value of the `Theme` in `crates/daw-ui/src/theme`. Read it with `let t = theme();` and `t.colors.accent`, `t.space.s8`, `t.mixer.strip_w`. `daw_views_have_no_literal_styles` checks this.
- **Changing the look**: edit `theme/dark.rs`. To try another look next to it, add a `Theme` to `THEMES` (`Theme { colors: StudioPalette { accent: …, ..DARK.colors }, ..DARK }`) and start the app with `DAW_THEME=<name>`.
- **Adding a value**: a size that only one area has goes into the struct of that area in `theme/metrics.rs`; what several share goes into `theme/scale.rs`. Name it by what it is for.
- **Outside of GPUI**: the native overlay in `daw-host` gets its looks as an `OverlayStyle`, and `gpui-kit` widgets get theirs from `apply_theme`: their sizes follow `text.body`, and their buttons and switches take the colours of ours.

## Do's and Don'ts

- Do give a control at the end of a bar the same gap beside it as above and below it.
- Do give what sits in a rounded corner the outer radius less the gap, never the same radius.
- Do keep text at the text padding of its bar, also when the other end has a control.
- Do take the nearest step of a scale.
- Don't build a button, toggle or menu by hand.
- Don't write a colour, size or icon into a view.
- Don't use a state's colour for decoration.
- Don't animate.
