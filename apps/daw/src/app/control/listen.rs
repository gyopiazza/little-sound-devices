//! Lets an agent hear the project: renders it with a second set of plugins, so playback and
//! the user's plugin windows are not disturbed, and measures the result.

use std::collections::HashSet;
use std::time::Duration;

use daw_control::limits::{DEFAULT_RENDER_SECS, MAX_RENDER_SECS};
use daw_control::tools::RenderAnalyze;
use daw_control::{ToolError, ToolResult};
use daw_core::{
    AudioInputSource, AudioOutputDest, ClipKind, DeviceSlot, MidiInputSource, MidiOutputDest,
    PluginHost, PluginInstance, Project, Track, TrackId, TrackKind,
};
use daw_engine::{AudioEngine, BANDS, OfflineDevice, analyze};
use gpui_kit::{AsyncApp, Context, Task, WeakEntity};
use serde_json::{Value, json};

use super::{no_track, num, seconds};
use crate::app::{DawApp, DeviceStatus};
use crate::app::plugins::{OFFLINE_BLOCK_SIZE, device_slots};

/// How often, and how many times, to check whether audio clips have finished stretching.
const CLIP_POLL: Duration = Duration::from_millis(100);
const CLIP_POLLS: usize = 300;

/// Peaks below this are reported as silence.
const SILENCE_DB: f64 = -90.0;

/// Leave only what is needed to hear `target`: the tracks it plays through on the way to the
/// master, without their own clips, and the tracks that feed it.
fn isolate_track(project: &mut Project, target: TrackId) {
    let feeds = |from: &Track, to: &Track| {
        from.routing.audio_out == AudioOutputDest::Track(to.id)
            || from.routing.midi_out == MidiOutputDest::Track(to.id)
    };
    let listens = |to: &Track, from: &Track| {
        to.routing.audio_in == AudioInputSource::Track(from.id)
            || to.routing.midi_in == MidiInputSource::Track(from.id)
    };
    let tracks = &project.tracks;
    let after = reachable(tracks, target, feeds);
    let before = reachable(tracks, target, |to, from| feeds(from, to) || listens(to, from));

    project
        .tracks
        .retain(|t| after.contains(&t.id) || before.contains(&t.id));
    for track in &mut project.tracks {
        // Soloed tracks are heard; those feeding them only play into them.
        track.soloed = after.contains(&track.id);
        track.muted &= !track.soloed;
        if track.soloed && !before.contains(&track.id) {
            track.clips.clear();
        }
    }
}

/// `start` and every track that can be reached from it in steps allowed by `connects`.
fn reachable(
    tracks: &[Track],
    start: TrackId,
    connects: impl Fn(&Track, &Track) -> bool,
) -> HashSet<TrackId> {
    let mut found = HashSet::from([start]);
    let mut open = vec![start];
    while let Some(id) = open.pop() {
        let Some(here) = tracks.iter().find(|t| t.id == id) else {
            continue;
        };
        for next in tracks.iter().filter(|t| connects(here, t)) {
            if found.insert(next.id) {
                open.push(next.id);
            }
        }
    }
    found
}

fn one_decimal(value: f64) -> Value {
    num((value * 10.0).round() / 10.0)
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    pub(super) fn render_analyze(
        &mut self,
        args: RenderAnalyze,
        cx: &mut Context<Self>,
    ) -> Task<ToolResult> {
        cx.spawn(async move |this, cx| {
            Self::wait_for_audio_clips(&this, cx).await?;
            let prepared = this
                .update(cx, |app, _| app.prepare_render(&args))
                .map_err(|e| e.to_string())?;
            let (project, slots, from, to) = prepared?;
            let secs = seconds(&project, to - from);

            // Plugins must be created and dropped on this thread, and outlive their processors.
            let mut plugins = Vec::new();
            let mut devices = Vec::new();
            let mut skipped = Vec::new();
            let mut sample_rate = project.sample_rate;
            for (track_id, slot) in slots {
                let loaded = this
                    .update(cx, |app, _| {
                        sample_rate = app.engine_sample_rate();
                        app.load_second_instance(&slot, sample_rate)
                    })
                    .map_err(|e| e.to_string())?;
                match loaded {
                    Ok(mut plugin) => {
                        devices.extend(plugin.take_processor().map(|processor| OfflineDevice {
                            track_id,
                            device_id: slot.id,
                            bypassed: false,
                            processor,
                        }));
                        plugins.push(plugin);
                    }
                    Err(err) => skipped.push(format!("{}: {err}", slot.name)),
                }
                // Let the window redraw between plugins that are slow to start.
                cx.background_executor()
                    .timer(Duration::from_millis(1))
                    .await;
            }

            let render = async move {
                let audio = AudioEngine::render_offline(
                    &project,
                    devices,
                    sample_rate,
                    OFFLINE_BLOCK_SIZE,
                    from,
                    secs,
                );
                analyze(&audio, sample_rate)
            };
            let analysis = cx.background_executor().spawn(render).await;
            drop(plugins);

            let mut out = json!({
                "from": num(from),
                "to": num(to),
                "seconds": one_decimal(secs),
            });
            if analysis.peak_db <= SILENCE_DB {
                out["silent"] = json!(true);
            } else {
                let bands = BANDS.iter().zip(analysis.bands_db);
                out["lufs"] = json!(analysis.lufs.map(one_decimal));
                out["peak_db"] = one_decimal(analysis.peak_db);
                out["rms_db"] = one_decimal(analysis.rms_db);
                out["stereo_correlation"] = num((analysis.correlation * 100.0).round() / 100.0);
                out["band_share_db"] = bands
                    .map(|((name, ..), db)| (name.to_string(), one_decimal(db)))
                    .collect::<serde_json::Map<_, _>>()
                    .into();
            }
            if analysis.clipped > 0 {
                out["clipped_samples"] = json!(analysis.clipped);
            }
            if !skipped.is_empty() {
                out["plugins_not_rendered"] = json!(skipped);
            }
            Ok(out)
        })
    }

    async fn wait_for_audio_clips(
        this: &WeakEntity<Self>,
        cx: &mut AsyncApp,
    ) -> Result<(), ToolError> {
        for _ in 0..CLIP_POLLS {
            let rendering = this
                .update(cx, |app, _| {
                    app.project.tracks.iter().any(|t| {
                        t.clips.iter().any(|c| {
                            matches!(c.kind, ClipKind::Audio(_))
                                && app.is_audio_clip_rendering(t.id, c.id)
                        })
                    })
                })
                .map_err(|e| e.to_string())?;
            if !rendering {
                return Ok(());
            }
            cx.background_executor().timer(CLIP_POLL).await;
        }
        Err("Audio clips are still being processed. Try again in a moment.".into())
    }

    /// The project as it should be rendered, the devices that matter, and the beats to render.
    #[allow(clippy::type_complexity)]
    fn prepare_render(
        &self,
        args: &RenderAnalyze,
    ) -> Result<(Project, Vec<(TrackId, DeviceSlot)>, f64, f64), ToolError> {
        let mut project = self.project.clone();
        let from = args.from.max(0.0);
        let beats = |secs: f64| secs * project.bpm / 60.0;
        let to = args.to.unwrap_or_else(|| {
            project
                .content_end_beat()
                .min(from + beats(DEFAULT_RENDER_SECS))
        });
        if to <= from {
            return Err(
                "There is nothing to render: `to` must be after `from`, and `from` \
                        before the end of the project."
                    .into(),
            );
        }
        if seconds(&project, to - from) > MAX_RENDER_SECS + 1e-6 {
            return Err(format!(
                "At most {MAX_RENDER_SECS} seconds ({} beats) can be rendered at once.",
                num(beats(MAX_RENDER_SECS))
            )
            .into());
        }

        if let Some(id) = args.track {
            let target = TrackId(id);
            match project.track(target).ok_or_else(|| no_track(id))?.kind {
                TrackKind::Master => {}
                TrackKind::Return => {
                    return Err("A return track cannot be heard alone. Render a track that \
                                sends to it, or the full mix."
                        .into());
                }
                TrackKind::Audio | TrackKind::Midi => {
                    isolate_track(&mut project, target);
                }
            }
        }
        let slots = device_slots(&project)
            .filter(|(_, slot)| !slot.bypassed)
            .map(|(track, slot)| (track, slot.clone()))
            .collect();
        Ok((project, slots, from, to))
    }

    /// Another instance of a running plugin with the same settings.
    fn load_second_instance(
        &self,
        slot: &DeviceSlot,
        sample_rate: u32,
    ) -> Result<H::Instance, String> {
        let Some(live) = self.plugin_instances.get(&slot.id) else {
            return Err(match self.device_status(slot.id) {
                DeviceStatus::Failed(reason) => reason,
                _ => "it is still being loaded; try again in a moment".into(),
            });
        };
        let state = live.save_state()?;
        let mut plugin = self
            .host
            .instantiate(&slot.descriptor, sample_rate as f64, OFFLINE_BLOCK_SIZE)
            .map_err(|e| e.to_string())?;
        if !state.is_empty() {
            plugin.load_state(&state)?;
        }
        Ok(plugin)
    }
}
