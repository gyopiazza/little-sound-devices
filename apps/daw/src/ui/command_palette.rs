//! Smart, context-aware Command Palette built on `gpui-kit`'s `Command` component.
//!
//! Prioritizes commands dynamically based on the active selection and panel
//! (Piano Roll / MIDI Notes, Selected Clip(s), Time/Loop Selection, Selected Track
//! & Devices, inline searchable Plugins ordered for the selected track type,
//! Tracks, Transport, View/Grid, and Project/Settings).

use std::rc::Rc;

use daw_core::{
    ClipId, ClipKind, DeviceId, MonitorMode, PluginDescriptor, PluginHost, PluginKind, TrackColor,
    TrackId, TrackKind,
};
use daw_ui::{ModalBackdrop, track_rgb};
use gpui_kit::{
    component::{
        Disableable as _,
        command::{Command, CommandGroup, CommandItem},
        dialog::Cancel as CommandCancel,
    },
    *,
};

use crate::actions::{
    ContinuePlay, CopySelection, DeleteSelection, DuplicateSelection, JoinClips, NarrowGrid,
    NewProject, OpenProject, OpenSettings, OptimizeTrackHeights, PasteSelection,
    PasteWithoutAutomation, PlayFromInsertMarker, PlaySelection, Redo, RenameTrack, SaveProject,
    SaveProjectAs, SplitClip, StopAndRewind, ToggleCollapseAllTracks, ToggleFollow, ToggleLoop, TogglePlay,
    ToggleRecord, ToggleSnapToGrid, Undo, WidenGrid,
};
use crate::app::{ActivePanel, DawApp, MidiLaneKind, SettingsTab, TransportEditField};
use crate::ui::widgets::PALETTE;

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
    ToggleVelocityLane,
    ToggleProbabilityLane,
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
    AddMidiClip(TrackId),
    ImportMidiClip(TrackId),
    ImportAudioClip(TrackId),
    // Devices on Selected Track
    OpenDeviceEditor(TrackId, DeviceId),
    ToggleDeviceBypass(TrackId, DeviceId),
    RemoveDevice(TrackId, DeviceId),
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
    ToggleBrowser,
    SearchBrowser,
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
    pub track_name: String,
    pub track_kind_badge: &'static str,
    pub track_color: TrackColor,
}

struct GroupBuilder {
    group: CommandGroup,
    commands: Vec<PaletteCommand>,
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

/// Build the smart, context-prioritized command list for the current `DawApp` state.
pub fn build_palette_model<H: PluginHost + Send + Sync + 'static>(app: &DawApp<H>) -> PaletteModel {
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
    let selected_clip_count = if !app.selected_clips.is_empty() {
        app.selected_clips.len()
    } else if primary_clip.is_some() {
        1
    } else {
        0
    };
    let in_midi_piano_roll = app.active_panel == ActivePanel::ClipDetail
        && matches!(primary_clip.map(|c| &c.kind), Some(ClipKind::Midi(_)));
    let selected_note_count = if in_midi_piano_roll {
        app.selected_note_indices.len()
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
    } else if app.time_selection.is_some() {
        "Time Selection".to_string()
    } else if app.loop_region_selected {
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
            g.push(
                CommandItem::new()
                    .label("Transpose +1 Semitone")
                    .keywords(["midi", "note", "pitch", "up", "semitone"]),
                PaletteCommand::TransposeNotes(1),
            );
            g.push(
                CommandItem::new()
                    .label("Transpose −1 Semitone")
                    .keywords(["midi", "note", "pitch", "down", "semitone"]),
                PaletteCommand::TransposeNotes(-1),
            );
            g.push(
                CommandItem::new()
                    .label("Transpose +1 Octave")
                    .keywords(["midi", "note", "pitch", "up", "octave", "12"]),
                PaletteCommand::TransposeNotes(12),
            );
            g.push(
                CommandItem::new()
                    .label("Transpose −1 Octave")
                    .keywords(["midi", "note", "pitch", "down", "octave", "12"]),
                PaletteCommand::TransposeNotes(-12),
            );
            g.push(
                CommandItem::new()
                    .label("Duplicate Notes")
                    .keywords(["midi", "note", "copy"])
                    .action(Box::new(DuplicateSelection)),
                PaletteCommand::ActionDispatched,
            );
            g.push(
                CommandItem::new()
                    .label("Copy Notes")
                    .keywords(["midi", "note", "clipboard"])
                    .action(Box::new(CopySelection)),
                PaletteCommand::ActionDispatched,
            );
            g.push(
                CommandItem::new()
                    .label("Delete Notes")
                    .keywords(["midi", "note", "remove"])
                    .action(Box::new(DeleteSelection)),
                PaletteCommand::ActionDispatched,
            );
        }

        g.push(
            CommandItem::new()
                .label(if app.piano_roll_draw_mode {
                    "Disable Draw Mode"
                } else {
                    "Enable Draw Mode"
                })
                .keywords(["piano roll", "midi", "draw", "pencil", "notes"])
                .checked(app.piano_roll_draw_mode),
            PaletteCommand::ToggleDrawMode,
        );
        g.push(
            CommandItem::new()
                .label(if app.show_velocity_lane {
                    "Hide Velocity Lane"
                } else {
                    "Show Velocity Lane"
                })
                .keywords(["piano roll", "midi", "velocity", "lane"])
                .checked(app.show_velocity_lane),
            PaletteCommand::ToggleVelocityLane,
        );
        g.push(
            CommandItem::new()
                .label(if app.show_probability_lane {
                    "Hide Probability Lane"
                } else {
                    "Show Probability Lane"
                })
                .keywords(["piano roll", "midi", "probability", "chance", "lane"])
                .checked(app.show_probability_lane),
            PaletteCommand::ToggleProbabilityLane,
        );
        g.push(
            CommandItem::new()
                .label("Randomize Velocity")
                .keywords(["piano roll", "midi", "velocity", "humanize", "random"]),
            PaletteCommand::RandomizeMidiLane(clip_tid, clip_cid, MidiLaneKind::Velocity),
        );
        g.push(
            CommandItem::new()
                .label("Randomize Probability")
                .keywords(["piano roll", "midi", "probability", "chance", "random"]),
            PaletteCommand::RandomizeMidiLane(clip_tid, clip_cid, MidiLaneKind::Probability),
        );

        g.finish(&mut groups, &mut commands);
    }

    // 2. Selected Clip(s)
    if selected_clip_count > 0 {
        let group_title = if selected_clip_count > 1 {
            format!("Selected Clips ({selected_clip_count})")
        } else if let Some(clip) = primary_clip {
            format!("Clip — {}", clip.name)
        } else {
            "Selected Clip".to_string()
        };
        let mut g = GroupBuilder::new(group_title);

        if selected_clip_count == 1 {
            if let (Some((tid, cid)), Some(clip)) = (primary_clip_ref, primary_clip) {
                if let ClipKind::Audio(audio) = &clip.kind {
                    let warped = audio.warp.enabled;
                    g.push(
                        CommandItem::new()
                            .label(if warped {
                                "Disable Audio Warp"
                            } else {
                                "Enable Audio Warp"
                            })
                            .keywords(["warp", "stretch", "tempo", "audio", "clip"])
                            .checked(warped),
                        PaletteCommand::ToggleAudioWarp(tid, cid),
                    );
                    if warped {
                        g.push(
                            CommandItem::new()
                                .label("Double Segment BPM (×2)")
                                .keywords(["warp", "tempo", "bpm", "double", "audio", "clip"]),
                            PaletteCommand::ScaleAudioSegBpm(tid, cid, 2.0),
                        );
                        g.push(
                            CommandItem::new()
                                .label("Halve Segment BPM (÷2)")
                                .keywords(["warp", "tempo", "bpm", "half", "halve", "audio"]),
                            PaletteCommand::ScaleAudioSegBpm(tid, cid, 0.5),
                        );
                    }
                }
            }
        }

        g.push(
            CommandItem::new()
                .label("Split Clip")
                .keywords(["cut", "slice", "divide", "clip"])
                .action(Box::new(SplitClip)),
            PaletteCommand::ActionDispatched,
        );
        if selected_clip_count > 1 {
            g.push(
                CommandItem::new()
                    .label("Join Clips")
                    .keywords(["merge", "consolidate", "combine", "clips"])
                    .action(Box::new(JoinClips)),
                PaletteCommand::ActionDispatched,
            );
        }
        g.push(
            CommandItem::new()
                .label("Duplicate")
                .keywords(["clone", "repeat", "clip"])
                .action(Box::new(DuplicateSelection)),
            PaletteCommand::ActionDispatched,
        );
        g.push(
            CommandItem::new()
                .label("Copy")
                .keywords(["clipboard", "clip"])
                .action(Box::new(CopySelection)),
            PaletteCommand::ActionDispatched,
        );
        g.push(
            CommandItem::new()
                .label("Paste")
                .keywords(["clipboard", "clip"])
                .action(Box::new(PasteSelection)),
            PaletteCommand::ActionDispatched,
        );
        if app.clipboard_has_clip_automation() {
            g.push(
                CommandItem::new()
                    .label("Paste Without Automation")
                    .keywords(["clipboard", "clip", "automation"])
                    .action(Box::new(PasteWithoutAutomation)),
                PaletteCommand::ActionDispatched,
            );
        }
        g.push(
            CommandItem::new()
                .label("Delete")
                .keywords(["remove", "clip"])
                .action(Box::new(DeleteSelection)),
            PaletteCommand::ActionDispatched,
        );
        g.push(
            CommandItem::new()
                .label("Play Selection")
                .keywords(["audition", "transport", "clip"])
                .action(Box::new(PlaySelection)),
            PaletteCommand::ActionDispatched,
        );
        play_selection_shown = true;

        g.finish(&mut groups, &mut commands);
    }

    // 3. Time Selection / Loop Region
    if app.time_selection.is_some() || app.loop_region_selected {
        let mut g = GroupBuilder::new(if app.loop_region_selected {
            "Loop Region"
        } else {
            "Time Selection"
        });
        if app.time_selection.is_some() {
            if !play_selection_shown {
                g.push(
                    CommandItem::new()
                        .label("Play Selection")
                        .keywords(["transport", "audition", "range"])
                        .action(Box::new(PlaySelection)),
                    PaletteCommand::ActionDispatched,
                );
                play_selection_shown = true;
            }
            if selected_clip_count == 0 {
                g.push(
                    CommandItem::new()
                        .label("Split at Selection")
                        .keywords(["cut", "slice", "split"])
                        .action(Box::new(SplitClip)),
                    PaletteCommand::ActionDispatched,
                );
                g.push(
                    CommandItem::new()
                        .label("Duplicate Selection")
                        .keywords(["clone", "repeat"])
                        .action(Box::new(DuplicateSelection)),
                    PaletteCommand::ActionDispatched,
                );
            }
            g.push(
                CommandItem::new()
                    .label("Clear Time Selection")
                    .keywords(["deselect", "selection", "escape"]),
                PaletteCommand::ClearTimeSelection,
            );
        }
        if app.loop_region_selected || app.project.loop_enabled {
            g.push(
                CommandItem::new()
                    .label("Double Loop Length (×2)")
                    .keywords(["loop", "region", "double", "extend"]),
                PaletteCommand::ScaleLoopLength(true),
            );
            g.push(
                CommandItem::new()
                    .label("Halve Loop Length (÷2)")
                    .keywords(["loop", "region", "halve", "shorten"]),
                PaletteCommand::ScaleLoopLength(false),
            );
        }
        g.finish(&mut groups, &mut commands);
    }

    // 4. Selected Track Controls
    if let Some(track) = selected_track {
        let mut g = GroupBuilder::new(format!("Track — {}", track.name));
        let is_master = track.kind == TrackKind::Master;
        let is_user_track = matches!(track.kind, TrackKind::Audio | TrackKind::Midi);

        // Content insertion tailored to track kind
        match track.kind {
            TrackKind::Midi => {
                g.push(
                    CommandItem::new()
                        .label("Add MIDI Clip")
                        .keywords(["new", "create", "clip", "midi", "track"]),
                    PaletteCommand::AddMidiClip(track.id),
                );
                g.push(
                    CommandItem::new()
                        .label("Import MIDI File…")
                        .keywords(["load", "open", "mid", "clip", "midi", "track"]),
                    PaletteCommand::ImportMidiClip(track.id),
                );
            }
            TrackKind::Audio => {
                g.push(
                    CommandItem::new()
                        .label("Import Audio Clip…")
                        .keywords(["add", "load", "wav", "mp3", "flac", "aiff", "audio", "clip"]),
                    PaletteCommand::ImportAudioClip(track.id),
                );
            }
            TrackKind::Return | TrackKind::Master => {}
        }

        g.push(
            CommandItem::new()
                .label(if track.muted {
                    "Unmute Track"
                } else {
                    "Mute Track"
                })
                .keywords(["mute", "silence", "track", &track.name]),
            PaletteCommand::ToggleMute(track.id),
        );

        if !is_master {
            g.push(
                CommandItem::new()
                    .label(if track.soloed {
                        "Unsolo Track"
                    } else {
                        "Solo Track"
                    })
                    .keywords(["solo", "isolate", "track", &track.name]),
                PaletteCommand::ToggleSolo(track.id),
            );
        }

        if is_user_track {
            g.push(
                CommandItem::new()
                    .label(if track.armed {
                        "Disarm Track for Recording"
                    } else {
                        "Arm Track for Recording"
                    })
                    .keywords(["record", "arm", "rec", "track", &track.name]),
                PaletteCommand::ToggleArmed(track.id),
            );
        }

        if !is_master {
            g.push(
                CommandItem::new()
                    .label("Rename Track")
                    .keywords(["name", "title", "track", &track.name])
                    .action(Box::new(RenameTrack)),
                PaletteCommand::ActionDispatched,
            );
            g.push(
                CommandItem::new()
                    .label("Duplicate Track")
                    .keywords(["clone", "copy", "track", &track.name]),
                PaletteCommand::DuplicateTrack(track.id),
            );
            g.push(
                CommandItem::new()
                    .label("Delete Track")
                    .keywords(["remove", "track", &track.name]),
                PaletteCommand::DeleteTrack(track.id),
            );
        }

        g.push(
            CommandItem::new()
                .label(if track.automation_expanded {
                    "Hide Automation Lanes"
                } else {
                    "Show Automation Lanes"
                })
                .keywords(["automation", "lane", "envelope", "track", &track.name]),
            PaletteCommand::ToggleTrackAutomation(track.id),
        );
        g.push(
            CommandItem::new()
                .label("Reset Track Volume (0 dB)")
                .keywords(["volume", "gain", "fader", "reset", "track"]),
            PaletteCommand::ResetTrackVolume(track.id),
        );
        g.push(
            CommandItem::new()
                .label("Reset Track Pan (Center)")
                .keywords(["pan", "balance", "center", "reset", "track"]),
            PaletteCommand::ResetTrackPan(track.id),
        );

        if is_user_track {
            let current_mode = track.routing.monitor;
            for (mode, label, kw) in [
                (MonitorMode::In, "Monitor Mode: In", "in input live"),
                (MonitorMode::Auto, "Monitor Mode: Auto", "auto input"),
                (MonitorMode::Off, "Monitor Mode: Off", "off mute input"),
            ] {
                g.push(
                    CommandItem::new()
                        .label(label)
                        .keywords(["monitor", "routing", "track", kw])
                        .checked(current_mode == mode),
                    PaletteCommand::SetMonitorMode(track.id, mode),
                );
            }
        }

        g.finish(&mut groups, &mut commands);

        // 5. Device Chain on Selected Track
        if !track.devices.is_empty() {
            let mut dg = GroupBuilder::new(format!("Devices — {}", track.name));
            for slot in &track.devices {
                let vendor = slot.descriptor.vendor.as_str();
                let fmt = slot.descriptor.format.badge();
                dg.push(
                    CommandItem::new()
                        .label(format!("Open Plugin Editor: {}", slot.name))
                        .keywords(["open", "editor", "window", "gui", "device", "plugin", vendor, fmt]),
                    PaletteCommand::OpenDeviceEditor(track.id, slot.id),
                );
                dg.push(
                    CommandItem::new()
                        .label(if slot.bypassed {
                            format!("Enable Device: {}", slot.name)
                        } else {
                            format!("Bypass Device: {}", slot.name)
                        })
                        .keywords(["bypass", "enable", "disable", "toggle", "device", vendor, fmt]),
                    PaletteCommand::ToggleDeviceBypass(track.id, slot.id),
                );
                dg.push(
                    CommandItem::new()
                        .label(format!("Remove Device: {}", slot.name))
                        .keywords(["remove", "delete", "device", "plugin", vendor, fmt]),
                    PaletteCommand::RemoveDevice(track.id, slot.id),
                );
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
            pg.push(
                CommandItem::new().label(label).keywords([
                    "plugin",
                    "add",
                    "insert",
                    "device",
                    fmt,
                    kind_str,
                    extra_kind_kw,
                    desc.vendor.as_str(),
                ]),
                PaletteCommand::InsertPlugin(selected_track_id, desc.clone()),
            );
        }
        pg.push(
            CommandItem::new()
                .label(if app.scanning_plugins {
                    "Rescan Plugins (Scanning…)"
                } else {
                    "Rescan Plugins"
                })
                .keywords(["plugin", "scan", "refresh", "vst3", "clap", "au"])
                .disabled(app.scanning_plugins),
            PaletteCommand::RescanPlugins,
        );
        pg.push(
            CommandItem::new()
                .label("Add Individual Plugin…")
                .keywords(["plugin", "browse", "load", "vst3", "clap", "au"]),
            PaletteCommand::AddIndividualPlugin,
        );
        pg.finish(&mut groups, &mut commands);
    }

    // 7. Tracks & Quick Navigation
    {
        let mut tg = GroupBuilder::new("Tracks");
        tg.push(
            CommandItem::new()
                .label("Add Audio Track")
                .keywords(["new", "create", "track", "audio"]),
            PaletteCommand::AddTrack(TrackKind::Audio),
        );
        tg.push(
            CommandItem::new()
                .label("Add MIDI Track")
                .keywords(["new", "create", "track", "midi", "instrument"]),
            PaletteCommand::AddTrack(TrackKind::Midi),
        );
        tg.push(
            CommandItem::new()
                .label("Add Return Track")
                .keywords(["new", "create", "track", "return", "send", "aux"]),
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
            tg.push(
                CommandItem::new()
                    .label(format!("Select Track: {}", track.name))
                    .keywords(["go", "jump", "focus", "track", badge, &track.name]),
                PaletteCommand::SelectTrack(track.id),
            );
        }
        tg.finish(&mut groups, &mut commands);
    }

    // 8. Transport
    {
        let mut tr = GroupBuilder::new("Transport");
        tr.push(
            CommandItem::new()
                .label(if app.transport.is_playing {
                    "Stop Playback"
                } else {
                    "Play"
                })
                .keywords(["transport", "play", "stop", "space"])
                .action(Box::new(TogglePlay)),
            PaletteCommand::ActionDispatched,
        );
        tr.push(
            CommandItem::new()
                .label("Continue Play")
                .keywords(["transport", "resume", "play"])
                .action(Box::new(ContinuePlay)),
            PaletteCommand::ActionDispatched,
        );
        tr.push(
            CommandItem::new()
                .label("Play from Insert Marker")
                .keywords(["transport", "play", "marker"])
                .action(Box::new(PlayFromInsertMarker)),
            PaletteCommand::ActionDispatched,
        );
        if !play_selection_shown {
            tr.push(
                CommandItem::new()
                    .label("Play Selection")
                    .keywords(["transport", "play", "selection"])
                    .action(Box::new(PlaySelection)),
                PaletteCommand::ActionDispatched,
            );
        }
        tr.push(
            CommandItem::new()
                .label("Stop & Rewind")
                .keywords(["transport", "stop", "rewind", "start", "home"])
                .action(Box::new(StopAndRewind)),
            PaletteCommand::ActionDispatched,
        );
        tr.push(
            CommandItem::new()
                .label(if app.is_recording() {
                    "Stop Recording"
                } else {
                    "Start Recording"
                })
                .keywords(["transport", "record", "rec"])
                .action(Box::new(ToggleRecord)),
            PaletteCommand::ActionDispatched,
        );
        tr.push(
            CommandItem::new()
                .label(if app.project.loop_enabled {
                    "Disable Loop"
                } else {
                    "Enable Loop"
                })
                .keywords(["transport", "loop", "cycle"])
                .action(Box::new(ToggleLoop)),
            PaletteCommand::ActionDispatched,
        );
        tr.push(
            CommandItem::new()
                .label("Follow Playback")
                .keywords(["transport", "follow", "scroll", "playhead"])
                .checked(app.settings.follow_playback)
                .action(Box::new(ToggleFollow)),
            PaletteCommand::ActionDispatched,
        );
        tr.push(
            CommandItem::new()
                .label(format!("Edit BPM ({:.1})", app.project.bpm))
                .keywords(["tempo", "bpm", "speed", "transport"]),
            PaletteCommand::EditTransport(TransportEditField::Bpm),
        );
        tr.push(
            CommandItem::new()
                .label("Edit Playhead Position (Bars.Beats)")
                .keywords(["seek", "jump", "playhead", "bars", "beats", "transport"]),
            PaletteCommand::EditTransport(TransportEditField::BarsPosition),
        );
        tr.push(
            CommandItem::new()
                .label("Edit Playhead Position (Time)")
                .keywords(["seek", "jump", "playhead", "time", "seconds", "transport"]),
            PaletteCommand::EditTransport(TransportEditField::TimePosition),
        );
        tr.finish(&mut groups, &mut commands);
    }

    // 9. View, Grid & Mixer
    {
        let mut vg = GroupBuilder::new("View & Grid");
        vg.push(
            CommandItem::new()
                .label(if app.settings.browser.visible {
                    "Hide Browser"
                } else {
                    "Show Browser"
                })
                .keywords(["browser", "panel", "samples", "plugins"])
                .checked(app.settings.browser.visible),
            PaletteCommand::ToggleBrowser,
        );
        vg.push(
            CommandItem::new()
                .label("Search in Browser")
                .keywords(["browser", "find", "samples", "plugins", "files"]),
            PaletteCommand::SearchBrowser,
        );
        vg.push(
            CommandItem::new()
                .label("Add Folder to Browser…")
                .keywords(["browser", "samples", "places", "import"]),
            PaletteCommand::AddBrowserFolder,
        );
        vg.push(
            CommandItem::new()
                .label("Toggle Snap to Grid")
                .keywords(["snap", "grid", "align"])
                .action(Box::new(ToggleSnapToGrid)),
            PaletteCommand::ActionDispatched,
        );
        vg.push(
            CommandItem::new()
                .label("Narrow Grid")
                .keywords(["grid", "subdivision", "finer", "smaller"])
                .action(Box::new(NarrowGrid)),
            PaletteCommand::ActionDispatched,
        );
        vg.push(
            CommandItem::new()
                .label("Widen Grid")
                .keywords(["grid", "subdivision", "coarser", "larger"])
                .action(Box::new(WidenGrid)),
            PaletteCommand::ActionDispatched,
        );
        vg.push(
            CommandItem::new()
                .label("Optimize Track Heights")
                .keywords(["arrangement", "height", "fit", "tracks"])
                .action(Box::new(OptimizeTrackHeights)),
            PaletteCommand::ActionDispatched,
        );
        vg.push(
            CommandItem::new()
                .label("Collapse / Expand All Tracks")
                .keywords(["arrangement", "fold", "unfold", "tracks"])
                .action(Box::new(ToggleCollapseAllTracks)),
            PaletteCommand::ActionDispatched,
        );
        vg.push(
            CommandItem::new()
                .label(if app.show_mixer_io {
                    "Hide Mixer I/O Routing"
                } else {
                    "Show Mixer I/O Routing"
                })
                .keywords(["mixer", "io", "routing", "inputs", "outputs"])
                .checked(app.show_mixer_io),
            PaletteCommand::ToggleMixerIo,
        );
        vg.push(
            CommandItem::new()
                .label(if app.show_mixer_devices {
                    "Hide Mixer Device Lists"
                } else {
                    "Show Mixer Device Lists"
                })
                .keywords(["mixer", "devices", "plugins", "inserts"])
                .checked(app.show_mixer_devices),
            PaletteCommand::ToggleMixerDevices,
        );
        vg.push(
            CommandItem::new()
                .label("Zoom In")
                .keywords(["zoom", "timeline", "arrangement", "piano roll"]),
            PaletteCommand::ZoomActivePanel(1.25),
        );
        vg.push(
            CommandItem::new()
                .label("Zoom Out")
                .keywords(["zoom", "timeline", "arrangement", "piano roll"]),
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
            CommandItem::new()
                .label(undo_label)
                .keywords(["undo", "history", "revert"])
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
            CommandItem::new()
                .label(redo_label)
                .keywords(["redo", "history"])
                .disabled(!app.history.can_redo())
                .action(Box::new(Redo)),
            PaletteCommand::ActionDispatched,
        );
        pg.push(
            CommandItem::new()
                .label("Save Project")
                .keywords(["file", "save"])
                .action(Box::new(SaveProject)),
            PaletteCommand::ActionDispatched,
        );
        pg.push(
            CommandItem::new()
                .label("Save Project As…")
                .keywords(["file", "save as"])
                .action(Box::new(SaveProjectAs)),
            PaletteCommand::ActionDispatched,
        );
        pg.push(
            CommandItem::new()
                .label("New Project")
                .keywords(["file", "new", "blank"])
                .action(Box::new(NewProject)),
            PaletteCommand::ActionDispatched,
        );
        pg.push(
            CommandItem::new()
                .label("Open Project…")
                .keywords(["file", "open", "load"])
                .action(Box::new(OpenProject)),
            PaletteCommand::ActionDispatched,
        );
        pg.push(
            CommandItem::new()
                .label("Open Settings")
                .keywords(["preferences", "config", "settings"])
                .action(Box::new(OpenSettings)),
            PaletteCommand::ActionDispatched,
        );
        pg.push(
            CommandItem::new()
                .label("Audio Settings")
                .keywords(["preferences", "audio", "interface", "buffer", "sample rate"]),
            PaletteCommand::OpenSettingsTab(SettingsTab::Audio),
        );
        pg.push(
            CommandItem::new()
                .label("MIDI Settings")
                .keywords(["preferences", "midi", "ports", "controller"]),
            PaletteCommand::OpenSettingsTab(SettingsTab::Midi),
        );
        pg.push(
            CommandItem::new()
                .label("Plugin Settings")
                .keywords(["preferences", "plugins", "vst3", "clap", "au", "folders"]),
            PaletteCommand::OpenSettingsTab(SettingsTab::Plugins),
        );
        pg.finish(&mut groups, &mut commands);
    }

    PaletteModel {
        groups,
        commands,
        context_summary,
        track_name,
        track_kind_badge: track_kind_badge(track_kind),
        track_color,
    }
}

/// Execute a confirmed [`PaletteCommand`] against `DawApp`.
pub fn execute_palette_command<H: PluginHost + Send + Sync + 'static>(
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
        PaletteCommand::ToggleVelocityLane => app.toggle_velocity_lane(cx),
        PaletteCommand::ToggleProbabilityLane => app.toggle_probability_lane(cx),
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
        PaletteCommand::AddMidiClip(tid) => {
            let beat = app.effective_insert_marker_beat();
            app.add_midi_clip(tid, beat, cx);
        }
        PaletteCommand::ImportMidiClip(tid) => {
            let beat = app.effective_insert_marker_beat();
            app.add_midi_clip_dialog(tid, beat, cx);
        }
        PaletteCommand::ImportAudioClip(tid) => {
            let beat = app.effective_insert_marker_beat();
            app.add_audio_clip_dialog(tid, beat, cx);
        }
        PaletteCommand::OpenDeviceEditor(tid, did) => app.open_device_editor(tid, did, cx),
        PaletteCommand::ToggleDeviceBypass(tid, did) => app.toggle_device_bypass(tid, did, cx),
        PaletteCommand::RemoveDevice(tid, did) => app.remove_device(tid, did, cx),
        PaletteCommand::InsertPlugin(tid, desc) => app.insert_plugin(tid, desc, cx),
        PaletteCommand::RescanPlugins => app.rescan_plugins(cx),
        PaletteCommand::AddIndividualPlugin => app.add_individual_plugin_dialog(cx),
        PaletteCommand::AddTrack(kind) => app.add_track(kind, cx),
        PaletteCommand::SelectTrack(tid) => app.select_track(tid, cx),
        PaletteCommand::EditTransport(field) => app.begin_edit_transport(field, window, cx),
        PaletteCommand::ToggleBrowser => app.toggle_browser(cx),
        PaletteCommand::SearchBrowser => app.search_browser(cx),
        PaletteCommand::AddBrowserFolder => app.add_browser_folder_dialog(cx),
        PaletteCommand::ToggleMixerIo => app.toggle_mixer_io(cx),
        PaletteCommand::ToggleMixerDevices => app.toggle_mixer_devices(cx),
        PaletteCommand::ZoomActivePanel(factor) => {
            app.zoom_panel_selection(app.active_panel, factor, cx);
        }
        PaletteCommand::OpenSettingsTab(tab) => app.open_settings_tab(tab, cx),
    }
}

/// Render the Command Palette modal overlay at root.
pub fn render_command_palette<H: PluginHost + Send + Sync + 'static>(
    app: &DawApp<H>,
    cx: &mut Context<DawApp<H>>,
) -> impl IntoElement {
    let p = PALETTE;
    let model = build_palette_model(app);
    let track_name = model.track_name.clone();
    let track_badge = model.track_kind_badge;
    let track_color = model.track_color;
    let context_summary = model.context_summary.clone();
    let plugin_status = if app.scanning_plugins {
        "Scanning plugins…".to_string()
    } else {
        format!("{} plugins", app.scanned_plugins.len())
    };
    let placeholder = format!("Type a command or plugin for {track_name}…");

    let commands_rc = Rc::new(model.commands);
    let app_confirm = cx.entity().downgrade();
    let app_cancel = cx.entity().downgrade();
    let app_dismiss = cx.entity().downgrade();

    let mut palette = Command::new(&app.command_palette_state)
        .bordered(false)
        .highlight_matches(true)
        .max_h(px(380.0))
        .placeholder(placeholder)
        .header(move |_, _, _| {
            div()
                .px(px(12.0))
                .py(px(7.0))
                .bg(rgb(p.bg_dark))
                .border_b_1()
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
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded(px(2.0))
                                .bg(track_rgb(track_color)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text_primary))
                                .child(track_name.clone()),
                        )
                        .child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .bg(rgb(p.bg_surface))
                                .text_size(px(9.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text_muted))
                                .child(track_badge),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(p.accent))
                                .child(context_summary.clone()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(p.text_muted))
                        .child(plugin_status.clone()),
                )
        })
        .footer(move |_, _, _| {
            div()
                .px(px(12.0))
                .py(px(6.0))
                .bg(rgb(p.bg_dark))
                .border_t_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_size(px(10.5))
                .text_color(rgb(p.text_muted))
                .child("↑↓ Navigate   ↵ Execute   Esc Clear / Close")
                .child("Plugins insert onto selected track")
        })
        .on_confirm(move |index_path, window, cx| {
            let cmd = commands_rc
                .get(index_path.section)
                .and_then(|rows| rows.get(index_path.row))
                .cloned();
            let _ = app_confirm.update(cx, |this, cx| {
                this.close_command_palette_with_window(window, cx);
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

    for (idx, group) in model.groups.into_iter().enumerate() {
        if idx > 0 {
            palette = palette.separator();
        }
        palette = palette.group(group);
    }

    let card = div()
        .id("command-palette-card")
        .w(px(580.0))
        .max_w(px(640.0))
        .rounded(px(8.0))
        .bg(rgb(p.bg_elevated))
        .border_1()
        .border_color(rgb(p.border_strong))
        .shadow_lg()
        .overflow_hidden()
        .on_action(|_: &CommandCancel, _, _| {
            // Consume propagated Cancel from Command::on_cancel so Escape does
            // not fall through to DawApp::on_key_down and clear active
            // time/loop selections.
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(palette);

    ModalBackdrop::new("command-palette-backdrop", card).on_dismiss(move |window, cx| {
        let _ = app_dismiss.update(cx, |this, cx| {
            this.close_command_palette_with_window(window, cx);
        });
    })
}
