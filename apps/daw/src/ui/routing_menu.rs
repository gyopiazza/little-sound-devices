//! The menu of the In and Out choosers of a mixer strip.

use daw_core::{
    AudioChannel, AudioInputSource, AudioOutputDest, DawHost, MIDI_CHANNELS, MidiChannelFilter,
    MidiInputSource, MidiOutputDest, TrackId, TrackKind, TrackRouting, TrackTapPoint,
};
use daw_engine::MAX_HW_CHANNELS;
use daw_ui::{MenuGroup as _, theme};
use gpui_kit::{
    component::menu::{PopupMenu, PopupMenuItem},
    *,
};

use crate::app::{DawApp, MPE_ON, RoutingMenuKind, SettingsTab};

/// Changes the routing of a track from a menu.
struct Route<'a, H: DawHost> {
    app: &'a WeakEntity<DawApp<H>>,
    track_id: TrackId,
    routing: &'a TrackRouting,
    undo_label: &'static str,
}

impl<H: DawHost> Route<'_, H> {
    /// An item that makes `change`, checked if that is how it is now.
    fn item(&self, label: String, change: impl Fn(&mut TrackRouting) + 'static) -> PopupMenuItem {
        let mut changed = self.routing.clone();
        change(&mut changed);
        let (app, track_id, undo_label) = (self.app.clone(), self.track_id, self.undo_label);
        PopupMenuItem::new(label).checked(changed == *self.routing).on_click(move |_, _w, cx| {
            let _ = app.update(cx, |app, cx| {
                app.update_track_routing(track_id, undo_label, |r| change(r), cx);
            });
        })
    }
}

pub fn routing_menu<H: DawHost>(
    choices: PopupMenu,
    app: &DawApp<H>,
    entity: &WeakEntity<DawApp<H>>,
    track_id: TrackId,
    kind: RoutingMenuKind,
) -> PopupMenu {
    let Some(track) = app.project.track(track_id) else {
        return choices;
    };
    let routing = &track.routing;
    let taps_a_track = matches!(routing.audio_in, AudioInputSource::Track(_));
    let undo_label = match kind {
        RoutingMenuKind::AudioInType => "Set Audio Input",
        RoutingMenuKind::AudioInChannel if taps_a_track => "Set Audio Tap Point",
        RoutingMenuKind::AudioInChannel => "Set Audio Input Channel",
        RoutingMenuKind::AudioOutType => "Set Audio Output",
        RoutingMenuKind::AudioOutChannel => "Set Audio Output Channel",
        RoutingMenuKind::MidiInType => "Set MIDI Input",
        RoutingMenuKind::MidiInChannel => "Set MIDI Input Channel",
        RoutingMenuKind::MidiOutType => "Set MIDI Output",
        RoutingMenuKind::MidiOutChannel => "Set MIDI Output Channel",
    };
    let route = Route { app: entity, track_id, routing, undo_label };
    // Notes have channels of their own then, so it is a choice among the channels.
    let mpe = || {
        let route = Route { app: entity, track_id, routing, undo_label: MPE_ON };
        route.item("MPE".into(), |r| r.mpe = true)
    };
    let other_tracks = |only: Option<TrackKind>| -> Vec<(TrackId, String)> {
        let tracks = app.project.tracks.iter().filter(|t| t.id != track_id);
        tracks
            .filter(|t| only.is_none_or(|kind| t.kind == kind))
            .map(|t| (t.id, t.name.clone()))
            .collect()
    };
    let engine = app.engine.as_ref();
    let hardware = &app.settings_window.hardware;
    let midi = &app.settings.midi;

    let choices = choices.min_w(px(theme().menu.narrow_w));
    match kind {
        RoutingMenuKind::AudioInType => {
            let source = |label: String, source: AudioInputSource| {
                route.item(label, move |r| r.audio_in = source.clone())
            };
            let ext_in = match engine.and_then(|engine| engine.input_device_name()) {
                Some(device) => format!("Ext. In ({device})"),
                None => "Ext. In".to_string(),
            };
            let entity = entity.clone();
            let settings =
                PopupMenuItem::new("Audio Input Settings…").on_click(move |_, _w, cx| {
                    let _ = entity
                        .update(cx, |app, cx| app.open_settings_tab(SettingsTab::Audio, cx));
                });
            choices
                .group([
                    source(ext_in, AudioInputSource::ExtIn),
                    source("No Input".into(), AudioInputSource::NoInput),
                ])
                .group(hardware.inputs.iter().map(|device| {
                    let label = format!("{} ({} ch)", device.name, device.channels);
                    source(label, AudioInputSource::Device(device.name.clone()))
                }))
                .group(
                    other_tracks(None)
                        .into_iter()
                        .map(|(id, name)| source(name, AudioInputSource::Track(id))),
                )
                .group([settings])
        }
        RoutingMenuKind::AudioInChannel if taps_a_track => {
            let taps = [TrackTapPoint::PreFx, TrackTapPoint::PostFx, TrackTapPoint::PostMixer];
            choices.group(taps.map(|tap| {
                route.item(tap.label().to_string(), move |r| r.audio_in_tap = tap)
            }))
        }
        RoutingMenuKind::AudioInChannel => {
            let channels =
                engine.map_or(2, |engine| engine.input_channels_for_source(&routing.audio_in));
            let glyph = &theme().glyph;
            let channel = |sign: &str, channel: AudioChannel| {
                route.item(format!("{sign} {}", channel.label()), move |r| r.audio_in_channel = channel)
            };
            choices
                .group(stereo_pairs(channels).map(|pair| channel(glyph.stereo, pair)))
                .group(
                    (1..=channels.clamp(1, MAX_HW_CHANNELS) as u16)
                        .map(|mono| channel(glyph.mono, AudioChannel::Mono(mono))),
                )
        }
        RoutingMenuKind::AudioOutType => {
            let dest = |label: String, dest: AudioOutputDest| {
                route.item(label, move |r| r.audio_out = dest.clone())
            };
            let targets = if track.kind == TrackKind::Return {
                Vec::new()
            } else {
                other_tracks(Some(TrackKind::Audio))
            };
            choices
                .group([
                    dest("Master".into(), AudioOutputDest::Master),
                    dest("Ext. Out".into(), AudioOutputDest::ExtOut),
                    dest("Sends Only".into(), AudioOutputDest::SendsOnly),
                ])
                .group(
                    targets.into_iter().map(|(id, name)| dest(name, AudioOutputDest::Track(id))),
                )
        }
        RoutingMenuKind::AudioOutChannel => {
            let channels = engine.map_or(2, |engine| engine.output_channels()).max(2);
            choices.group(
                stereo_pairs(channels)
                    .map(|pair| route.item(pair.label(), move |r| r.audio_out_channel = pair)),
            )
        }
        RoutingMenuKind::MidiInType => {
            let source = |label: String, source: MidiInputSource| {
                route.item(label, move |r| r.midi_in = source.clone())
            };
            let ports = hardware.midi_inputs.iter().filter(|port| midi.is_input_enabled(port));
            choices
                .group([
                    source("All Ins".into(), MidiInputSource::AllIns),
                    source("No Input".into(), MidiInputSource::NoInput),
                ])
                .group(ports.map(|port| source(port.clone(), MidiInputSource::Device(port.clone()))))
                .group(
                    other_tracks(Some(TrackKind::Midi))
                        .into_iter()
                        .map(|(id, name)| source(name, MidiInputSource::Track(id))),
                )
        }
        RoutingMenuKind::MidiInChannel => {
            let filter = |label: String, filter: MidiChannelFilter| {
                route.item(label, move |r| {
                    r.midi_in_channel = filter;
                    r.mpe = false;
                })
            };
            choices
                .group([filter("All Ch.".into(), MidiChannelFilter::All), mpe()])
                .group((1..=MIDI_CHANNELS).map(MidiChannelFilter::Channel).map(|channel| {
                    filter(channel.label(), channel)
                }))
        }
        RoutingMenuKind::MidiOutType => {
            let dest = |label: String, dest: MidiOutputDest| {
                route.item(label, move |r| r.midi_out = dest.clone())
            };
            let ports = hardware.midi_outputs.iter().filter(|port| midi.is_output_enabled(port));
            choices
                .group([dest("No Output".into(), MidiOutputDest::NoOutput)])
                .group(ports.map(|port| dest(port.clone(), MidiOutputDest::Device(port.clone()))))
                .group(
                    other_tracks(Some(TrackKind::Midi))
                        .into_iter()
                        .map(|(id, name)| dest(name, MidiOutputDest::Track(id))),
                )
        }
        RoutingMenuKind::MidiOutChannel => {
            choices.group([mpe()]).group((1..=MIDI_CHANNELS).map(|channel| {
                route.item(format!("Ch. {channel}"), move |r| {
                    r.midi_out_channel = channel;
                    r.mpe = false;
                })
            }))
        }
    }
}

/// Channels 1 and 2, 3 and 4, and so on, of a device with that many.
fn stereo_pairs(channels: usize) -> impl Iterator<Item = AudioChannel> {
    let channels = channels.min(MAX_HW_CHANNELS) as u16;
    (1..channels).step_by(2).map(AudioChannel::Stereo)
}
