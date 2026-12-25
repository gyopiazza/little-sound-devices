//! The menu of the In and Out choosers of a mixer strip.

use daw_core::{
    AudioChannel, AudioInputSource, AudioOutputDest, DawHost, MIDI_CHANNELS, MidiChannelFilter,
    MidiInputSource, MidiOutputDest, TrackId, TrackKind, TrackRouting, TrackTapPoint,
};
use daw_engine::MAX_HW_CHANNELS;
use daw_ui::{Choice, ChoiceMenu, theme};
use gpui_kit::*;

use crate::app::{DawApp, RoutingMenuKind, RoutingMenuState, SettingsTab};

enum RoutingChoice {
    Route(TrackRouting),
    AudioSettings,
}

pub fn render_routing_menu<H: DawHost>(
    app: &DawApp<H>,
    menu: RoutingMenuState,
    cx: &mut Context<DawApp<H>>,
) -> Option<impl IntoElement> {
    let RoutingMenuState { track_id, kind, anchor } = menu;
    let track = app.project.track(track_id)?;
    let routing = &track.routing;
    // A choice that changes the routing, selected if that is how it is now.
    let route = |label: String, change: &dyn Fn(&mut TrackRouting)| {
        let mut changed = routing.clone();
        change(&mut changed);
        let selected = changed == *routing;
        Choice::new(label, RoutingChoice::Route(changed)).selected(selected)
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

    let choices = ChoiceMenu::new("routing-menu", anchor, theme().menu.narrow_w);
    let (undo_label, choices) = match kind {
        RoutingMenuKind::AudioInType => {
            let source = |label: String, source: AudioInputSource| {
                route(label, &|r| r.audio_in = source.clone())
            };
            let ext_in = match engine.and_then(|engine| engine.input_device_name()) {
                Some(device) => format!("Ext. In ({device})"),
                None => "Ext. In".to_string(),
            };
            let settings = Choice::new("Audio Input Settings…", RoutingChoice::AudioSettings);
            let choices = choices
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
                .group([settings]);
            ("Set Audio Input", choices)
        }
        RoutingMenuKind::AudioInChannel if matches!(routing.audio_in, AudioInputSource::Track(_)) => {
            let taps = [TrackTapPoint::PreFx, TrackTapPoint::PostFx, TrackTapPoint::PostMixer];
            let choices =
                choices.group(taps.map(|tap| {
                    route(tap.label().to_string(), &|r| r.audio_in_tap = tap)
                }));
            ("Set Audio Tap Point", choices)
        }
        RoutingMenuKind::AudioInChannel => {
            let channels =
                engine.map_or(2, |engine| engine.input_channels_for_source(&routing.audio_in));
            let glyph = &theme().glyph;
            let channel = |sign: &str, channel: AudioChannel| {
                route(format!("{sign} {}", channel.label()), &|r| r.audio_in_channel = channel)
            };
            let choices = choices
                .group(stereo_pairs(channels).map(|pair| channel(glyph.stereo, pair)))
                .group(
                    (1..=channels.clamp(1, MAX_HW_CHANNELS) as u16)
                        .map(|mono| channel(glyph.mono, AudioChannel::Mono(mono))),
                );
            ("Set Audio Input Channel", choices)
        }
        RoutingMenuKind::AudioOutType => {
            let dest = |label: String, dest: AudioOutputDest| {
                route(label, &|r| r.audio_out = dest.clone())
            };
            let targets = if track.kind == TrackKind::Return {
                Vec::new()
            } else {
                other_tracks(Some(TrackKind::Audio))
            };
            let choices = choices
                .group([
                    dest("Master".into(), AudioOutputDest::Master),
                    dest("Ext. Out".into(), AudioOutputDest::ExtOut),
                    dest("Sends Only".into(), AudioOutputDest::SendsOnly),
                ])
                .group(
                    targets.into_iter().map(|(id, name)| dest(name, AudioOutputDest::Track(id))),
                );
            ("Set Audio Output", choices)
        }
        RoutingMenuKind::AudioOutChannel => {
            let channels = engine.map_or(2, |engine| engine.output_channels()).max(2);
            let choices = choices.group(
                stereo_pairs(channels)
                    .map(|pair| route(pair.label(), &|r| r.audio_out_channel = pair)),
            );
            ("Set Audio Output Channel", choices)
        }
        RoutingMenuKind::MidiInType => {
            let source = |label: String, source: MidiInputSource| {
                route(label, &|r| r.midi_in = source.clone())
            };
            let ports = hardware.midi_inputs.iter().filter(|port| midi.is_input_enabled(port));
            let choices = choices
                .group([
                    source("All Ins".into(), MidiInputSource::AllIns),
                    source("No Input".into(), MidiInputSource::NoInput),
                ])
                .group(ports.map(|port| source(port.clone(), MidiInputSource::Device(port.clone()))))
                .group(
                    other_tracks(Some(TrackKind::Midi))
                        .into_iter()
                        .map(|(id, name)| source(name, MidiInputSource::Track(id))),
                );
            ("Set MIDI Input", choices)
        }
        RoutingMenuKind::MidiInChannel => {
            let filter = |label: String, filter: MidiChannelFilter| {
                route(label, &|r| r.midi_in_channel = filter)
            };
            let choices = choices
                .group([filter("All Ch.".into(), MidiChannelFilter::All)])
                .group((1..=MIDI_CHANNELS).map(MidiChannelFilter::Channel).map(|channel| {
                    filter(channel.label(), channel)
                }));
            ("Set MIDI Input Channel", choices)
        }
        RoutingMenuKind::MidiOutType => {
            let dest = |label: String, dest: MidiOutputDest| {
                route(label, &|r| r.midi_out = dest.clone())
            };
            let ports = hardware.midi_outputs.iter().filter(|port| midi.is_output_enabled(port));
            let choices = choices
                .group([dest("No Output".into(), MidiOutputDest::NoOutput)])
                .group(ports.map(|port| dest(port.clone(), MidiOutputDest::Device(port.clone()))))
                .group(
                    other_tracks(Some(TrackKind::Midi))
                        .into_iter()
                        .map(|(id, name)| dest(name, MidiOutputDest::Track(id))),
                );
            ("Set MIDI Output", choices)
        }
        RoutingMenuKind::MidiOutChannel => {
            let choices = choices.group((1..=MIDI_CHANNELS).map(|channel| {
                route(format!("Ch. {channel}"), &|r| r.midi_out_channel = channel)
            }));
            ("Set MIDI Output Channel", choices)
        }
    };
    let menu = choices
        .on_pick(cx.listener(move |this, choice: &RoutingChoice, _w, cx| match choice {
            RoutingChoice::Route(routing) => {
                this.update_track_routing(track_id, undo_label, |r| *r = routing.clone(), cx);
            }
            RoutingChoice::AudioSettings => this.open_settings_tab(SettingsTab::Audio, cx),
        }))
        .on_dismiss(cx.listener(|this, _: &(), _w, cx| this.close_routing_dropdown(cx)));
    Some(menu)
}

/// Channels 1 and 2, 3 and 4, and so on, of a device with that many.
fn stereo_pairs(channels: usize) -> impl Iterator<Item = AudioChannel> {
    let channels = channels.min(MAX_HW_CHANNELS) as u16;
    (1..channels).step_by(2).map(AudioChannel::Stereo)
}
