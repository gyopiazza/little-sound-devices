//! Smart, context-aware Command Palette built on `gpui-kit`'s `Command` component.
//!
//! Prioritizes commands dynamically based on the active selection and panel
//! (Piano Roll / MIDI Notes, Selected Clip(s), Time/Loop Selection, Selected Track
//! & Devices, inline searchable Plugins ordered for the selected track type,
//! Tracks, Transport, View/Grid, and Project/Settings).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use daw_core::{
    ClipId, ClipKind, DawHost, DeviceId, ExpressionKind, MonitorMode, ParamGroups, PluginDescriptor,
    PluginKind, TrackColor, TrackId, TrackKind,
};
use daw_ui::{ModalBackdrop, dialog_card, nested_radius, panel_title, swatch, theme, track_rgb};
use gpui_kit::{
    component::{
        Disableable as _,
        command::{Command, CommandGroup, CommandItem},
        dialog::Cancel as CommandCancel,
    },
    *,
};

use crate::actions::{
    ClearExpression, CollectAudioFiles, ContinuePlay, CopySelection, CutSelection, DeleteSelection, DuplicateSelection, JoinClips,
    MoveTrackDown, MoveTrackToBottom, MoveTrackToTop, MoveTrackUp, NarrowGrid, NewProject, OpenProject, OpenSettings, OptimizeTrackHeights, PasteSelection,
    PasteWithoutAutomation, PlayFromInsertMarker, PlaySelection, Redo, RenameTrack, SaveProject,
    SaveProjectAs, SearchBrowser, SelectAllNotes, ShowProjectFolder, SplitClip, StopAndRewind, ToggleBrowser, ToggleCollapseAllTracks,
    ToggleFocusMode, ToggleFollow, ToggleLoop, TogglePlay, ToggleRecord, ToggleSnapToGrid, Undo, WidenGrid,
};
use crate::app::{
    ActivePanel, DawApp, MidiLane, MidiLaneKind, SettingsTab, TrackMove, TrackPanel, TransportEditField,
    devices_noun,
};
use crate::ui::widgets::track_noun;

/// Executable payload for a Command Palette row.
///
/// Items backed by a global GPUI `Action` (`CommandItem::action(...)`) use
/// [`PaletteCommand::ActionDispatched`] because `gpui-kit`'s `Command` already
/// dispatches their action on confirm before invoking `on_confirm`.
#[derive(Debug, Clone)]
pub enum PaletteCommand {
    /// Already dispatched by `CommandState::confirm` via `CommandItem::action`.
    ActionDispatched,
    // Piano Roll / MIDI Clip
    ToggleDrawMode,
    ToggleMidiLane(MidiLane),
    RandomizeMidiLane(TrackId, ClipId, MidiLaneKind),
    TransposeNotes(i32),
    // Audio Clip
    ToggleAudioWarp(TrackId, ClipId),
    ScaleAudioSegBpm(TrackId, ClipId, f64),
    // Selection / Loop
    ClearTimeSelection,
    ScaleLoopLength(bool),
    // Selected Track
    ToggleMute(TrackId),
    ToggleSolo(TrackId),
    ToggleArmed(TrackId),
    DuplicateTrack(TrackId),
    DeleteTrack(TrackId),
    ResetTrackVolume(TrackId),
    ResetTrackPan(TrackId),
    ToggleTrackAutomation(TrackId),
    SetMonitorMode(TrackId, MonitorMode),
    ToggleMpe(TrackId),
    AddMidiClip(TrackId),
    ImportFiles(TrackId),
    // Devices on Selected Track
    OpenDeviceEditor(TrackId, DeviceId),
    ToggleDeviceBypass(TrackId, DeviceId),
    RemoveDevice(TrackId, DeviceId),
    PickControls(DeviceId),
    /// Add or remove the control of a parameter. The palette stays open for more.
    ToggleControl(DeviceId, u32),
    // Plugins
    InsertPlugin(TrackId, PluginDescriptor),
    RescanPlugins,
    AddIndividualPlugin,
    // Tracks & Navigation
    AddTrack(TrackKind),
    SelectTrack(TrackId),
    // Transport
    EditTransport(TransportEditField),
    // View & Mixer
    AddBrowserFolder,
    ToggleMixerIo,
    ToggleMixerDevices,
    ZoomActivePanel(f32),
    // Settings tabs
    OpenSettingsTab(SettingsTab),
}

/// Built command groups and their parallel `IndexPath`-indexed command table.
pub struct PaletteModel {
    pub groups: Vec<CommandGroup>,
    pub commands: Vec<Vec<PaletteCommand>>,
    pub context_summary: String,
    /// The track, or the device whose controls are picked.
    pub title: String,
    pub badge: &'static str,
    pub track_color: TrackColor,
    /// How much there is to choose from.
    pub status: String,
    pub placeholder: String,
    pub hints: [&'static str; 2],
}

struct GroupBuilder {
    group: CommandGroup,
    commands: Vec<PaletteCommand>,
}

fn item(label: impl Into<SharedString>, keywords: &[&str]) -> CommandItem {
    CommandItem::new()
        .label(label)
        .keywords(keywords.iter().copied())
}

impl GroupBuilder {
    fn new(label: impl Into<SharedString>) -> Self {
        Self {
            group: CommandGroup::new().label(label),
            commands: Vec::new(),
        }
    }

    fn push(&mut self, item: CommandItem, cmd: PaletteCommand) {
        self.group = std::mem::replace(&mut self.group, CommandGroup::new()).item(item);
        self.commands.push(cmd);
    }

    /// A command of the menu bar, shown with its shortcut.
    fn action(&mut self, label: impl Into<SharedString>, keywords: &[&str], action: impl Action) {
        let item = item(label, keywords).action(Box::new(action));
        self.push(item, PaletteCommand::ActionDispatched);
    }

    fn command(&mut self, label: impl Into<SharedString>, keywords: &[&str], cmd: PaletteCommand) {
        self.push(item(label, keywords), cmd);
    }

    /// A command that is checked while what it turns on is `on`.
    fn toggle(
        &mut self,
        label: impl Into<SharedString>,
        keywords: &[&str],
        on: bool,
        cmd: PaletteCommand,
    ) {
        self.push(item(label, keywords).checked(on), cmd);
    }

    fn finish(self, groups: &mut Vec<CommandGroup>, commands: &mut Vec<Vec<PaletteCommand>>) {
        if !self.commands.is_empty() {
            groups.push(self.group);
            commands.push(self.commands);
        }
    }
}

fn track_kind_badge(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Audio => "AUDIO",
        TrackKind::Midi => "MIDI",
        TrackKind::Return => "RETURN",
        TrackKind::Master => "MASTER",
    }
}

/// The parameters of a device, to pick its controls from.
fn build_controls_model<H: DawHost>(app: &DawApp<H>, device_id: DeviceId) -> Option<PaletteModel> {
    let slot = app.device_slot(device_id)?;
    let track = app.project.track_of_device(device_id)?;
    let params = app.plugin_param_cache.get(&device_id)?;
    let shown: HashSet<u32> = app.controls_of(slot).iter().map(|c| c.param_id).collect();

    // In the order of the plugin, which may come back to a group.
    let param_groups = ParamGroups::of(params);
    let mut places: HashMap<&str, usize> = HashMap::new();
    let mut builders: Vec<GroupBuilder> = Vec::new();
    for param in params.iter() {
        let group = param_groups.name(param);
        let place = *places.entry(group).or_insert_with(|| {
            let label = if group.is_empty() { "Parameters" } else { group };
            builders.push(GroupBuilder::new(label.to_string()));
            builders.len() - 1
        });
        let command = PaletteCommand::ToggleControl(device_id, param.id);
        builders[place].toggle(param.name.clone(), &[group], shown.contains(&param.id), command);
    }
    let (mut groups, mut commands) = (Vec::new(), Vec::new());
    for builder in builders {
        builder.finish(&mut groups, &mut commands);
    }
    Some(PaletteModel {
        groups,
        commands,
        context_summary: "Add Controls".to_string(),
        title: slot.name.clone(),
        badge: slot.format.badge(),
        track_color: track.color,
        status: format!("{} parameters", params.len()),
        placeholder: format!("Search the parameters of {}…", slot.name),
        hints: ["↑↓ Navigate   ↵ Add / Remove   Esc Clear / Close", "Shown on the card of the device"],
    })
}

/// Build the smart, context-prioritized command list for the current `DawApp` state.
pub fn build_palette_model<H: DawHost>(app: &DawApp<H>) -> PaletteModel {
    if let Some(model) = app.palette.device.and_then(|device_id| build_controls_model(app, device_id)) {
        return model;
    }
    let mut groups: Vec<CommandGroup> = Vec::new();
    let mut commands: Vec<Vec<PaletteCommand>> = Vec::new();

    let selected_track_id = app.project.selected_track;
    let selected_track = app.project.track(selected_track_id);
    let track_name = selected_track
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "Master".to_string());
    let track_kind = selected_track
        .map(|t| t.kind)
        .unwrap_or(TrackKind::Master);
    let track_color = selected_track
        .map(|t| t.color)
        .unwrap_or(TrackColor::MASTER);

    // Resolve active clip selection
    let primary_clip_ref = app.project.selected_clip;
    let primary_clip = primary_clip_ref.and_then(|(tid, cid)| app.project.clip(tid, cid));
    let selected_clip_count = if !app.project.selected_clips.is_empty() {
        app.project.selected_clips.len()
    } else if primary_clip.is_some() {
        1
    } else {
        0
    };
    let in_midi_piano_roll = app.active_panel() == ActivePanel::ClipDetail
        && matches!(primary_clip.map(|c| &c.kind), Some(ClipKind::Midi(_)));
    let selected_note_count = if in_midi_piano_roll {
        app.selection.notes.len()
    } else {
        0
    };

    // Build a concise context summary badge for the palette header
    let context_summary = if in_midi_piano_roll && selected_note_count > 0 {
        format!(
            "Piano Roll · {selected_note_count} {}",
            if selected_note_count == 1 {
                "note"
            } else {
                "notes"
            }
        )
    } else if in_midi_piano_roll {
        "Piano Roll".to_string()
    } else if selected_clip_count > 1 {
        format!("{selected_clip_count} Clips Selected")
    } else if let Some(clip) = primary_clip {
        match &clip.kind {
            ClipKind::Audio(_) => format!("Audio Clip · {}", clip.name),
            ClipKind::Midi(_) => format!("MIDI Clip · {}", clip.name),
        }
    } else if app.selection.time.is_some() {
        "Time Selection".to_string()
    } else if app.selection.loop_region {
        "Loop Region".to_string()
    } else {
        format!("{} Track", track_kind_badge(track_kind))
    };

    let mut play_selection_shown = false;

    // 1. Piano Roll / MIDI Notes (top priority when editing MIDI in Clip Detail)
    if let (true, Some((clip_tid, clip_cid))) = (in_midi_piano_roll, primary_clip_ref) {
        let mut g = GroupBuilder::new(if selected_note_count > 0 {
            format!(
                "Piano Roll ({selected_note_count} {} Selected)",
                if selected_note_count == 1 {
                    "Note"
                } else {
                    "Notes"
                }
            )
        } else {
            "Piano Roll".to_string()
        });

        if selected_note_count > 0 {
            g.command(
                "Transpose +1 Semitone",
                &["midi", "note", "pitch", "up", "semitone"],
                PaletteCommand::TransposeNotes(1),
            );
            g.command(
                "Transpose −1 Semitone",
                &["midi", "note", "pitch", "down", "semitone"],
                PaletteCommand::TransposeNotes(-1),
            );
            g.command(
                "Transpose +1 Octave",
                &["midi", "note", "pitch", "up", "octave", "12"],
                PaletteCommand::TransposeNotes(12),
            );
            g.command(
                "Transpose −1 Octave",
                &["midi", "note", "pitch", "down", "octave", "12"],
                PaletteCommand::TransposeNotes(-12),
            );
            g.action("Duplicate Notes", &["midi", "note", "copy"], DuplicateSelection);
            g.action("Cut Notes", &["midi", "note", "clipboard"], CutSelection);
            g.action("Copy Notes", &["midi", "note", "clipboard"], CopySelection);
            if app.has_selected_expression() {
                g.action("Clear Expression", &["midi", "note", "mpe", "bend"], ClearExpression);
            }
            g.action("Delete Notes", &["midi", "note", "remove"], DeleteSelection);
        }
        g.action("Select All Notes", &["midi", "note", "piano roll"], SelectAllNotes);
        if app.project.edited_clips().nth(1).is_some() {
            g.action(
                if app.focus_mode {
                    "Disable Focus Mode"
                } else {
                    "Enable Focus Mode"
                },
                &["piano roll", "midi", "clips", "active", "notes"],
                ToggleFocusMode,
            );
        }

        g.toggle(
            if app.piano_roll_draw_mode {
                "Disable Draw Mode"
            } else {
                "Enable Draw Mode"
            },
            &["piano roll", "midi", "draw", "pencil", "notes"],
            app.piano_roll_draw_mode,
            PaletteCommand::ToggleDrawMode,
        );
        let bend = MidiLane::Envelopes(ExpressionKind::PitchBend);
        for lane in [bend].into_iter().chain(MidiLane::BELOW) {
            let is_shown = app.midi_lanes.get(lane).shown;
            let verb = if is_shown { "Hide" } else { "Show" };
            let place = if lane == bend { "" } else { " Lane" };
            let topic = match lane {
                MidiLane::Values(MidiLaneKind::Velocity) => "loudness",
                MidiLane::Values(MidiLaneKind::Probability) => "chance",
                _ => "expression mpe",
            };
            g.toggle(
                format!("{verb} {}{place}", lane.label()),
                &["piano roll", "midi", topic],
                is_shown,
                PaletteCommand::ToggleMidiLane(lane),
            );
        }
        for lane in [MidiLaneKind::Velocity, MidiLaneKind::Probability, MidiLaneKind::ReleaseVelocity] {
            g.command(
                format!("Randomize {}", lane.label()),
                &["piano roll", "midi", "humanize", "random"],
                PaletteCommand::RandomizeMidiLane(clip_tid, clip_cid, lane),
            );
        }

        g.finish(&mut groups, &mut commands);
    }

    // 2. Selected Clip(s)
    if selected_clip_count > 0 {
        let clips = app.clips_to_edit();
        let clip = match clips[..] {
            [(track_id, clip_id)] => app.project.clip(track_id, clip_id),
            _ => None,
        };
        let group_title = if clips.len() > 1 {
            format!("Selected Clips ({})", clips.len())
        } else if let Some(clip) = clip {
            format!("Clip — {}", clip.name)
        } else {
            "Clips".to_string()
        };
        let mut g = GroupBuilder::new(group_title);

        if selected_clip_count == 1 {
            if let (Some((tid, cid)), Some(clip)) = (primary_clip_ref, primary_clip) {
                if let ClipKind::Audio(audio) = &clip.kind {
                    let warped = audio.warp.enabled;
                    g.toggle(
                        if warped {
                            "Disable Audio Warp"
                        } else {
                            "Enable Audio Warp"
                        },
                        &["warp", "stretch", "tempo", "audio", "clip"],
                        warped,
                        PaletteCommand::ToggleAudioWarp(tid, cid),
                    );
                    if warped {
                        g.command(
                            "Double Segment BPM (×2)",
                            &["warp", "tempo", "bpm", "double", "audio", "clip"],
                            PaletteCommand::ScaleAudioSegBpm(tid, cid, 2.0),
                        );
                        g.command(
                            "Halve Segment BPM (÷2)",
                            &["warp", "tempo", "bpm", "half", "halve", "audio"],
                            PaletteCommand::ScaleAudioSegBpm(tid, cid, 0.5),
                        );
                    }
                }
            }
        }

        g.action("Split Clip", &["cut", "slice", "divide", "clip"], SplitClip);
        if clips.len() > 1 {
            g.action("Join Clips", &["merge", "consolidate", "combine", "clips"], JoinClips);
        }
        if !clips.is_empty() {
            g.action("Duplicate", &["clone", "repeat", "clip"], DuplicateSelection);
            g.action("Copy", &["clipboard", "clip"], CopySelection);
        }
        g.action("Paste", &["clipboard", "clip"], PasteSelection);
        if app.clipboard_has_clip_automation() {
            g.action(
                "Paste Without Automation",
                &["clipboard", "clip", "automation"],
                PasteWithoutAutomation,
            );
        }
        if !clips.is_empty() {
            g.action("Delete", &["remove", "clip"], DeleteSelection);
        }
        g.action("Play Selection", &["audition", "transport", "clip"], PlaySelection);
        play_selection_shown = true;

        g.finish(&mut groups, &mut commands);
    }

    // 3. Time Selection / Loop Region
    if app.selection.time.is_some() || app.selection.loop_region {
        let mut g = GroupBuilder::new(if app.selection.loop_region {
            "Loop Region"
        } else {
            "Time Selection"
        });
        if app.selection.time.is_some() {
            if !play_selection_shown {
                g.action("Play Selection", &["transport", "audition", "range"], PlaySelection);
                play_selection_shown = true;
            }
            if selected_clip_count == 0 {
                g.action("Split at Selection", &["cut", "slice", "split"], SplitClip);
                g.action("Duplicate Selection", &["clone", "repeat"], DuplicateSelection);
            }
            g.command(
                "Clear Time Selection",
                &["deselect", "selection", "escape"],
                PaletteCommand::ClearTimeSelection,
            );
        }
        if app.selection.loop_region || app.project.loop_enabled {
            g.command(
                "Double Loop Length (×2)",
                &["loop", "region", "double", "extend"],
                PaletteCommand::ScaleLoopLength(true),
            );
            g.command(
                "Halve Loop Length (÷2)",
                &["loop", "region", "halve", "shorten"],
                PaletteCommand::ScaleLoopLength(false),
            );
        }
        g.finish(&mut groups, &mut commands);
    }

    // 4. Selected Track Controls
    if let Some(track) = selected_track {
        let count = app.project.selected_tracks().len();
        let mut g = GroupBuilder::new(match count {
            1 => format!("Track — {}", track.name),
            _ => format!("{count} Selected Tracks — {}", track.name),
        });
        let noun = track_noun(&app.project, track.id);
        let is_master = track.kind == TrackKind::Master;
        let is_user_track = matches!(track.kind, TrackKind::Audio | TrackKind::Midi);

        let copied = app.devices_to_paste(track.id);
        if copied > 0 {
            let label = format!("Paste {}", devices_noun(copied));
            g.action(label, &["clipboard", "plugin", "chain", "track"], PasteSelection);
        }

        // Content insertion tailored to track kind
        match track.kind {
            TrackKind::Midi => {
                g.command(
                    "Add MIDI Clip",
                    &["new", "create", "clip", "midi", "track"],
                    PaletteCommand::AddMidiClip(track.id),
                );
                g.command(
                    "Import MIDI File…",
                    &["load", "open", "mid", "clip", "midi", "track"],
                    PaletteCommand::ImportFiles(track.id),
                );
            }
            TrackKind::Audio => {
                g.command(
                    "Import Audio Clip…",
                    &["add", "load", "wav", "mp3", "flac", "aiff", "audio", "clip"],
                    PaletteCommand::ImportFiles(track.id),
                );
            }
            TrackKind::Return | TrackKind::Master => {}
        }

        g.command(
            if track.muted {
                "Unmute Track"
            } else {
                "Mute Track"
            },
            &["mute", "silence", "track", &track.name],
            PaletteCommand::ToggleMute(track.id),
        );

        if !is_master {
            g.command(
                if track.soloed {
                    "Unsolo Track"
                } else {
                    "Solo Track"
                },
                &["solo", "isolate", "track", &track.name],
                PaletteCommand::ToggleSolo(track.id),
            );
        }

        if is_user_track {
            g.command(
                if track.armed {
                    "Disarm Track for Recording"
                } else {
                    "Arm Track for Recording"
                },
                &["record", "arm", "rec", "track", &track.name],
                PaletteCommand::ToggleArmed(track.id),
            );
        }

        if !is_master {
            g.action("Rename Track", &["name", "title", "track", &track.name], RenameTrack);
            for (to, action) in [
                (TrackMove::Up, MoveTrackUp.boxed_clone()),
                (TrackMove::Down, MoveTrackDown.boxed_clone()),
                (TrackMove::Top, MoveTrackToTop.boxed_clone()),
                (TrackMove::Bottom, MoveTrackToBottom.boxed_clone()),
            ] {
                if to.is_possible(&app.project, track.id) {
                    let label = format!("Move {noun} {}", to.direction(TrackPanel::Arrangement));
                    let keywords = &["order", "reorder", to.direction(TrackPanel::Mixer), &track.name];
                    let item = item(label, keywords).action(action);
                    g.push(item, PaletteCommand::ActionDispatched);
                }
            }
            g.command(
                format!("Duplicate {noun}"),
                &["clone", "copy", "track", &track.name],
                PaletteCommand::DuplicateTrack(track.id),
            );
            g.command(
                format!("Delete {noun}"),
                &["remove", "track", &track.name],
                PaletteCommand::DeleteTrack(track.id),
            );
        }

        g.command(
            if track.automation_expanded {
                "Hide Automation Lanes"
            } else {
                "Show Automation Lanes"
            },
            &["automation", "lane", "envelope", "track", &track.name],
            PaletteCommand::ToggleTrackAutomation(track.id),
        );
        g.command(
            "Reset Track Volume (0 dB)",
            &["volume", "gain", "fader", "reset", "track"],
            PaletteCommand::ResetTrackVolume(track.id),
        );
        g.command(
            "Reset Track Pan (Center)",
            &["pan", "balance", "center", "reset", "track"],
            PaletteCommand::ResetTrackPan(track.id),
        );

        if is_user_track {
            let current_mode = track.routing.monitor;
            for (mode, label, kw) in [
                (MonitorMode::In, "Monitor Mode: In", "in input live"),
                (MonitorMode::Auto, "Monitor Mode: Auto", "auto input"),
                (MonitorMode::Off, "Monitor Mode: Off", "off mute input"),
            ] {
                g.toggle(
                    label,
                    &["monitor", "routing", "track", kw],
                    current_mode == mode,
                    PaletteCommand::SetMonitorMode(track.id, mode),
                );
            }
        }
        if track.kind == TrackKind::Midi {
            g.toggle(
                "MPE",
                &["polyphonic", "expression", "channel", "midi", "routing", "track"],
                track.routing.mpe,
                PaletteCommand::ToggleMpe(track.id),
            );
        }

        g.finish(&mut groups, &mut commands);

        // 5. Device Chain on Selected Track
        if !track.devices.is_empty() {
            let mut dg = GroupBuilder::new(format!("Devices — {}", track.name));
            for slot in &track.devices {
                let vendor = slot.descriptor.vendor.as_str();
                let fmt = slot.descriptor.format.badge();
                dg.command(
                    format!("Open Plugin Editor: {}", slot.name),
                    &["open", "editor", "window", "gui", "device", "plugin", vendor, fmt],
                    PaletteCommand::OpenDeviceEditor(track.id, slot.id),
                );
                dg.command(
                    if slot.bypassed {
                        format!("Enable Device: {}", slot.name)
                    } else {
                        format!("Bypass Device: {}", slot.name)
                    },
                    &["bypass", "enable", "disable", "toggle", "device", vendor, fmt],
                    PaletteCommand::ToggleDeviceBypass(track.id, slot.id),
                );
                dg.command(
                    format!("Add Controls: {}…", slot.name),
                    &["parameter", "knob", "fader", "card", "device", "plugin", vendor, fmt],
                    PaletteCommand::PickControls(slot.id),
                );
                dg.command(
                    format!("Remove Device: {}", slot.name),
                    &["remove", "delete", "device", "plugin", vendor, fmt],
                    PaletteCommand::RemoveDevice(track.id, slot.id),
                );
            }
            let selected = app.selected_devices().len();
            if selected > 0 {
                let noun = devices_noun(selected);
                let keywords = &["selected", "clipboard", "chain", "plugin"];
                dg.action(format!("Cut {noun}"), keywords, CutSelection);
                dg.action(format!("Copy {noun}"), keywords, CopySelection);
                dg.action(format!("Duplicate {noun}"), keywords, DuplicateSelection);
            }
            dg.finish(&mut groups, &mut commands);
        }
    }

    // 6. Plugins (Insert onto Selected Track — smartly ordered by track type & existing devices)
    {
        let has_instrument = selected_track.is_some_and(|t| {
            t.devices
                .iter()
                .any(|d| d.descriptor.kind == PluginKind::Instrument)
        });
        let prefer_instruments_first = track_kind == TrackKind::Midi && !has_instrument;

        let mut sorted_plugins: Vec<&PluginDescriptor> = app
            .scanned_plugins
            .iter()
            .filter(|p| p.kind.fits(track_kind))
            .collect();
        sorted_plugins.sort_by(|a, b| {
            let rank = |k: PluginKind| (k == PluginKind::Instrument) != prefer_instruments_first;
            rank(a.kind)
                .cmp(&rank(b.kind))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.format.badge().cmp(b.format.badge()))
        });

        let mut pg = GroupBuilder::new(format!("Add Plugin to {track_name}"));
        for desc in sorted_plugins {
            let fmt = desc.format.badge();
            let kind_str = match desc.kind {
                PluginKind::Instrument => "Instrument",
                PluginKind::Effect => "Effect",
                PluginKind::NoteEffect => "MIDI Effect",
            };
            let label = if desc.vendor.is_empty() {
                format!("{} ({fmt})", desc.name)
            } else {
                format!("{} · {} ({fmt})", desc.name, desc.vendor)
            };
            let extra_kind_kw = match desc.kind {
                PluginKind::Instrument => "synth",
                PluginKind::Effect | PluginKind::NoteEffect => "fx",
            };
            pg.command(
                label,
                &[
                    "plugin",
                    "add",
                    "insert",
                    "device",
                    fmt,
                    kind_str,
                    extra_kind_kw,
                    desc.vendor.as_str(),
                ],
                PaletteCommand::InsertPlugin(selected_track_id, desc.clone()),
            );
        }
        pg.push(
            item(
                if app.scanning_plugins {
                    "Rescan Plugins (Scanning…)"
                } else {
                    "Rescan Plugins"
                },
                &["plugin", "scan", "refresh", "vst3", "clap", "au"],
            )
                .disabled(app.scanning_plugins),
            PaletteCommand::RescanPlugins,
        );
        pg.command(
            "Add Individual Plugin…",
            &["plugin", "browse", "load", "vst3", "clap", "au"],
            PaletteCommand::AddIndividualPlugin,
        );
        pg.finish(&mut groups, &mut commands);
    }

    // 7. Tracks & Quick Navigation
    {
        let mut tg = GroupBuilder::new("Tracks");
        tg.command(
            "Add Audio Track",
            &["new", "create", "track", "audio"],
            PaletteCommand::AddTrack(TrackKind::Audio),
        );
        tg.command(
            "Add MIDI Track",
            &["new", "create", "track", "midi", "instrument"],
            PaletteCommand::AddTrack(TrackKind::Midi),
        );
        tg.command(
            "Add Return Track",
            &["new", "create", "track", "return", "send", "aux"],
            PaletteCommand::AddTrack(TrackKind::Return),
        );

        let all_tracks = app
            .project
            .tracks
            .iter()
            .chain(app.project.returns.iter())
            .chain(std::iter::once(&app.project.master));

        for track in all_tracks {
            if track.id == selected_track_id {
                continue;
            }
            let badge = track_kind_badge(track.kind);
            tg.command(
                format!("Select Track: {}", track.name),
                &["go", "jump", "focus", "track", badge, &track.name],
                PaletteCommand::SelectTrack(track.id),
            );
        }
        tg.finish(&mut groups, &mut commands);
    }

    // 8. Transport
    {
        let mut tr = GroupBuilder::new("Transport");
        tr.action(
            if app.transport.is_playing {
                "Stop Playback"
            } else {
                "Play"
            },
            &["transport", "play", "stop", "space"],
            TogglePlay,
        );
        tr.action("Continue Play", &["transport", "resume", "play"], ContinuePlay);
        tr.action(
            "Play from Insert Marker",
            &["transport", "play", "marker"],
            PlayFromInsertMarker,
        );
        if !play_selection_shown {
            tr.action("Play Selection", &["transport", "play", "selection"], PlaySelection);
        }
        tr.action(
            "Stop & Rewind",
            &["transport", "stop", "rewind", "start", "home"],
            StopAndRewind,
        );
        tr.action(
            if app.is_recording() {
                "Stop Recording"
            } else {
                "Start Recording"
            },
            &["transport", "record", "rec"],
            ToggleRecord,
        );
        tr.action(
            if app.project.loop_enabled {
                "Disable Loop"
            } else {
                "Enable Loop"
            },
            &["transport", "loop", "cycle"],
            ToggleLoop,
        );
        tr.push(
            item("Follow Playback", &["transport", "follow", "scroll", "playhead"])
                .checked(app.settings.follow_playback)
                .action(Box::new(ToggleFollow)),
            PaletteCommand::ActionDispatched,
        );
        tr.command(
            format!("Edit BPM ({:.1})", app.project.bpm),
            &["tempo", "bpm", "speed", "transport"],
            PaletteCommand::EditTransport(TransportEditField::Bpm),
        );
        tr.command(
            "Edit Playhead Position (Bars.Beats)",
            &["seek", "jump", "playhead", "bars", "beats", "transport"],
            PaletteCommand::EditTransport(TransportEditField::BarsPosition),
        );
        tr.command(
            "Edit Playhead Position (Time)",
            &["seek", "jump", "playhead", "time", "seconds", "transport"],
            PaletteCommand::EditTransport(TransportEditField::TimePosition),
        );
        tr.finish(&mut groups, &mut commands);
    }

    // 9. View, Grid & Mixer
    {
        let mut vg = GroupBuilder::new("View & Grid");
        vg.push(
            item(
                if app.settings.browser.visible {
                    "Hide Browser"
                } else {
                    "Show Browser"
                },
                &["browser", "panel", "samples", "plugins"],
            )
                .checked(app.settings.browser.visible)
                .action(Box::new(ToggleBrowser)),
            PaletteCommand::ActionDispatched,
        );
        vg.action(
            "Search in Browser",
            &["browser", "find", "samples", "plugins", "files"],
            SearchBrowser,
        );
        vg.command(
            "Add Folder to Browser…",
            &["browser", "samples", "places", "import"],
            PaletteCommand::AddBrowserFolder,
        );
        vg.action("Toggle Snap to Grid", &["snap", "grid", "align"], ToggleSnapToGrid);
        vg.action("Narrow Grid", &["grid", "subdivision", "finer", "smaller"], NarrowGrid);
        vg.action("Widen Grid", &["grid", "subdivision", "coarser", "larger"], WidenGrid);
        vg.action(
            "Optimize Track Heights",
            &["arrangement", "height", "fit", "tracks"],
            OptimizeTrackHeights,
        );
        vg.action(
            "Collapse / Expand All Tracks",
            &["arrangement", "fold", "unfold", "tracks"],
            ToggleCollapseAllTracks,
        );
        vg.toggle(
            if app.mixer.show_io {
                "Hide Mixer I/O Routing"
            } else {
                "Show Mixer I/O Routing"
            },
            &["mixer", "io", "routing", "inputs", "outputs"],
            app.mixer.show_io,
            PaletteCommand::ToggleMixerIo,
        );
        vg.toggle(
            if app.mixer.show_devices {
                "Hide Mixer Device Lists"
            } else {
                "Show Mixer Device Lists"
            },
            &["mixer", "devices", "plugins", "inserts"],
            app.mixer.show_devices,
            PaletteCommand::ToggleMixerDevices,
        );
        vg.command(
            "Zoom In",
            &["zoom", "timeline", "arrangement", "piano roll"],
            PaletteCommand::ZoomActivePanel(1.25),
        );
        vg.command(
            "Zoom Out",
            &["zoom", "timeline", "arrangement", "piano roll"],
            PaletteCommand::ZoomActivePanel(1.0 / 1.25),
        );
        vg.finish(&mut groups, &mut commands);
    }

    // 10. Project & Settings
    {
        let mut pg = GroupBuilder::new("Project & Settings");
        let undo_label = app
            .history
            .undo_label()
            .map(|l| format!("Undo: {l}"))
            .unwrap_or_else(|| "Undo".to_string());
        pg.push(
            item(undo_label, &["undo", "history", "revert"])
                .disabled(!app.history.can_undo())
                .action(Box::new(Undo)),
            PaletteCommand::ActionDispatched,
        );
        let redo_label = app
            .history
            .redo_label()
            .map(|l| format!("Redo: {l}"))
            .unwrap_or_else(|| "Redo".to_string());
        pg.push(
            item(redo_label, &["redo", "history"])
                .disabled(!app.history.can_redo())
                .action(Box::new(Redo)),
            PaletteCommand::ActionDispatched,
        );
        pg.action("Save Project", &["file", "save"], SaveProject);
        pg.action("Save Project As…", &["file", "save as"], SaveProjectAs);
        pg.action(
            "Collect Audio Files",
            &["file", "copy", "consolidate", "external", "media"],
            CollectAudioFiles,
        );
        pg.action(
            "Show Project Folder",
            &["file", "finder", "explorer", "reveal"],
            ShowProjectFolder,
        );
        pg.action("New Project", &["file", "new", "blank"], NewProject);
        pg.action("Open Project…", &["file", "open", "load"], OpenProject);
        pg.action("Open Settings", &["preferences", "config", "settings"], OpenSettings);
        pg.command(
            "Audio Settings",
            &["preferences", "audio", "interface", "buffer", "sample rate"],
            PaletteCommand::OpenSettingsTab(SettingsTab::Audio),
        );
        pg.command(
            "MIDI Settings",
            &["preferences", "midi", "ports", "controller"],
            PaletteCommand::OpenSettingsTab(SettingsTab::Midi),
        );
        pg.command(
            "Plugin Settings",
            &["preferences", "plugins", "vst3", "clap", "au", "folders"],
            PaletteCommand::OpenSettingsTab(SettingsTab::Plugins),
        );
        pg.finish(&mut groups, &mut commands);
    }

    PaletteModel {
        groups,
        commands,
        context_summary,
        placeholder: format!("Type a command or plugin for {track_name}…"),
        title: track_name,
        badge: track_kind_badge(track_kind),
        track_color,
        status: if app.scanning_plugins {
            "Scanning plugins…".to_string()
        } else {
            format!("{} plugins", app.scanned_plugins.len())
        },
        hints: ["↑↓ Navigate   ↵ Execute   Esc Clear / Close", "Plugins insert onto selected track"],
    }
}

/// Execute a confirmed [`PaletteCommand`] against `DawApp`.
pub fn execute_palette_command<H: DawHost>(
    app: &mut DawApp<H>,
    cmd: PaletteCommand,
    window: &mut Window,
    cx: &mut Context<DawApp<H>>,
) {
    match cmd {
        PaletteCommand::ActionDispatched => {
            // Already dispatched by `CommandState::confirm` via `CommandItem::action`.
        }
        PaletteCommand::ToggleDrawMode => app.toggle_piano_roll_draw_mode(cx),
        PaletteCommand::ToggleMidiLane(lane) => app.toggle_midi_lane(lane, cx),
        PaletteCommand::RandomizeMidiLane(tid, cid, lane) => {
            app.randomize_midi_lane(tid, cid, lane, cx);
        }
        PaletteCommand::TransposeNotes(semitones) => {
            app.nudge_selected_midi_notes(0, semitones, cx);
        }
        PaletteCommand::ToggleAudioWarp(tid, cid) => app.toggle_audio_clip_warp(tid, cid, cx),
        PaletteCommand::ScaleAudioSegBpm(tid, cid, factor) => {
            app.scale_audio_clip_seg_bpm(tid, cid, factor, cx);
        }
        PaletteCommand::ClearTimeSelection => app.clear_time_selection(cx),
        PaletteCommand::ScaleLoopLength(double) => app.scale_loop_region_length(double, cx),
        PaletteCommand::ToggleMute(tid) => app.toggle_mute(tid, cx),
        PaletteCommand::ToggleSolo(tid) => app.toggle_solo(tid, false, cx),
        PaletteCommand::ToggleArmed(tid) => app.toggle_armed(tid, false, cx),
        PaletteCommand::DuplicateTrack(tid) => app.duplicate_track(tid, cx),
        PaletteCommand::DeleteTrack(tid) => app.delete_track(tid, cx),
        PaletteCommand::ResetTrackVolume(tid) => app.reset_track_volume(tid, cx),
        PaletteCommand::ResetTrackPan(tid) => app.reset_track_pan(tid, cx),
        PaletteCommand::ToggleTrackAutomation(tid) => {
            app.toggle_track_automation_expanded(tid, cx);
        }
        PaletteCommand::SetMonitorMode(tid, mode) => app.set_monitor_mode(tid, mode, cx),
        PaletteCommand::ToggleMpe(tid) => app.toggle_mpe(tid, cx),
        PaletteCommand::AddMidiClip(tid) => {
            let beat = app.effective_insert_marker_beat();
            app.add_midi_clip(tid, beat, cx);
        }
        PaletteCommand::ImportFiles(tid) => {
            let beat = app.effective_insert_marker_beat();
            app.import_files_dialog(tid, beat, cx);
        }
        PaletteCommand::OpenDeviceEditor(tid, did) => app.open_device_editor(tid, did, cx),
        PaletteCommand::ToggleDeviceBypass(tid, did) => app.toggle_device_bypass(tid, did, cx),
        PaletteCommand::RemoveDevice(tid, did) => app.remove_device(tid, did, cx),
        PaletteCommand::PickControls(did) => app.pick_controls(did, cx),
        PaletteCommand::ToggleControl(did, param) => app.toggle_control(did, param, cx),
        PaletteCommand::InsertPlugin(tid, desc) => app.insert_plugin(tid, desc, cx),
        PaletteCommand::RescanPlugins => app.rescan_plugins(cx),
        PaletteCommand::AddIndividualPlugin => app.add_individual_plugin_dialog(cx),
        PaletteCommand::AddTrack(kind) => app.add_track(kind, cx),
        PaletteCommand::SelectTrack(tid) => app.select_track(tid, cx),
        PaletteCommand::EditTransport(field) => app.begin_edit_transport(field, window, cx),
        PaletteCommand::AddBrowserFolder => app.add_browser_folder_dialog(cx),
        PaletteCommand::ToggleMixerIo => app.toggle_mixer_io(cx),
        PaletteCommand::ToggleMixerDevices => app.toggle_mixer_devices(cx),
        PaletteCommand::ZoomActivePanel(factor) => {
            app.zoom_panel_selection(app.active_panel(), factor, cx);
        }
        PaletteCommand::OpenSettingsTab(tab) => app.open_settings_tab(tab, cx),
    }
}

/// Render the Command Palette modal overlay at root.
pub fn render_command_palette<H: DawHost>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let t = theme();
    let p = &t.colors;
    let model = build_palette_model(app);
    let PaletteModel {
        groups, commands, context_summary, title, badge, track_color, status, placeholder, hints,
    } = model;

    let commands_rc = Rc::new(commands);
    let app_confirm = cx.entity().downgrade();
    let app_cancel = cx.entity().downgrade();
    let app_dismiss = cx.entity().downgrade();

    let mut palette = Command::new(&app.palette.state)
        .bordered(false)
        .rounded(px(nested_radius(t.radius.large, t.stroke.thin)))
        .highlight_matches(true)
        .max_h(px(t.dialogs.palette_list_h))
        .placeholder(placeholder)
        .header(move |_, _, _| {
            div()
                .px(px(t.space.s12))
                .py(px(t.space.s8))
                .rounded_t(px(nested_radius(t.radius.large, t.stroke.thin)))
                .bg(rgb(p.bg_dark))
                .border_b(px(t.stroke.thin))
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(swatch(track_rgb(track_color)))
                        .child(panel_title(title.clone()))
                        .child(
                            div()
                                .px(px(t.space.s4))
                                .py(px(t.space.s2))
                                .rounded(px(t.radius.medium))
                                .bg(rgb(p.bg_surface))
                                .text_size(px(t.text.label))
                                .font_weight(t.weight.medium)
                                .text_color(rgb(p.text_muted))
                                .child(badge),
                        )
                        .child(
                            div()
                                .text_size(px(t.text.body))
                                .text_color(rgb(p.accent))
                                .child(context_summary.clone()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(t.text.body))
                        .text_color(rgb(p.text_muted))
                        .child(status.clone()),
                )
        })
        .footer(move |_, _, _| {
            div()
                .px(px(t.space.s12))
                .py(px(t.space.s6))
                .rounded_b(px(nested_radius(t.radius.large, t.stroke.thin)))
                .bg(rgb(p.bg_dark))
                .border_t(px(t.stroke.thin))
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_size(px(t.text.body))
                .text_color(rgb(p.text_muted))
                .children(hints)
        })
        .on_confirm(move |index_path, window, cx| {
            let cmd = commands_rc
                .get(index_path.section)
                .and_then(|rows| rows.get(index_path.row))
                .cloned();
            let _ = app_confirm.update(cx, |this, cx| {
                if !matches!(cmd, Some(PaletteCommand::ToggleControl(..))) {
                    this.close_command_palette_with_window(window, cx);
                }
                if let Some(cmd) = cmd {
                    execute_palette_command(this, cmd, window, cx);
                }
            });
        })
        .on_cancel(move |window, cx| {
            let _ = app_cancel.update(cx, |this, cx| {
                this.close_command_palette_with_window(window, cx);
            });
        });

    for (idx, group) in groups.into_iter().enumerate() {
        if idx > 0 {
            palette = palette.separator();
        }
        palette = palette.group(group);
    }

    let card = dialog_card("command-palette-card")
        .w(px(t.dialogs.palette_w))
        .on_action(|_: &CommandCancel, _, _| {
            // Consume propagated Cancel from Command::on_cancel so Escape does
            // not fall through to DawApp::on_key_down and clear active
            // time/loop selections.
        })
        .child(palette);

    ModalBackdrop::new("command-palette-backdrop", card).on_dismiss(move |window, cx| {
        let _ = app_dismiss.update(cx, |this, cx| {
            this.close_command_palette_with_window(window, cx);
        });
    })
}
