//! Choosing the audio device and format. Every change restarts the engine.

use std::time::Instant;

use daw_core::{DawHost, EngineCommand};
use daw_engine::AudioEngine;
use gpui_kit::Context;

use super::DawApp;

impl<H: DawHost> DawApp<H> {
    pub fn set_audio_device(&mut self, device_name: Option<String>, cx: &mut Context<Self>) {
        self.settings.audio.output_device_name = device_name;
        self.apply_audio_settings(cx);
    }

    pub fn set_audio_input_device(
        &mut self,
        input_device_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.settings.audio.input_device_name = input_device_name;
        self.apply_audio_settings(cx);
    }

    pub fn set_audio_sample_rate(&mut self, sample_rate: Option<u32>, cx: &mut Context<Self>) {
        self.settings.audio.sample_rate = sample_rate;
        self.apply_audio_settings(cx);
    }

    pub fn set_audio_buffer_size(&mut self, buffer_size: Option<u32>, cx: &mut Context<Self>) {
        self.settings.audio.buffer_size = buffer_size;
        self.apply_audio_settings(cx);
    }

    fn apply_audio_settings(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        self.save_settings();
        let was_playing = self.transport.is_playing;
        let position_secs = self.transport.sample_position as f64
            / self.transport.sample_rate.max(1) as f64;
        let device_states = self.capture_all_device_states();

        self.close_all_plugins();
        self.stop_preview(cx);
        self.detach_overlay();
        self.engine = None;

        match AudioEngine::start_with_configs(&self.settings.audio, &self.settings.midi) {
            Ok(mut eng) => {
                Self::collect_retired_resources(&mut eng, cx);
                let sr = eng.sample_rate();
                let name = eng.output_device_name().to_string();
                self.project.sample_rate = sr;
                self.transport.sample_rate = sr;
                self.output_device_name = name;
                eng.sync_project(&self.project);
                // The same place in the song is another sample at another rate.
                let position = (position_secs * sr as f64).round() as u64;
                eng.send(EngineCommand::SeekSamples(position));
                self.transport.sample_position = position;
                self.playhead_samples = position as f64;
                self.playhead_clock.snap_to(position, Instant::now());
                self.last_stop_sample = None;
                self.play_selection_stop_sample = None;
                self.engine = Some(eng);
                self.sync_metronome_to_engine();
                self.schedule_all_audio_clip_renders(false);
                self.load_missing_devices(&device_states, cx);

                if was_playing {
                    self.transport.is_playing = true;
                    if let Some(ref mut eng) = self.engine {
                        eng.send(EngineCommand::Play);
                    }
                }
                self.status_message = Some(format!("Audio: {} ({} Hz)", self.output_device_name, sr));
            }
            Err(err) => {
                // Without sound, plugins still keep their settings and can be edited.
                self.load_missing_devices(&device_states, cx);
                self.status_message = Some(format!("Audio config failed: {err}"));
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use daw_core::TrackKind;
    use gpui_kit::TestAppContext;

    use crate::app::{TimeSelection, tests::open_test_daw};

    /// Without any device by that name, no real audio starts in the test.
    #[gpui_kit::test]
    fn changing_the_audio_device_keeps_the_selection_and_drops_the_old_overlay(
        cx: &mut TestAppContext,
    ) {
        let (_, app) = open_test_daw(cx);
        app.update(cx, |a, cx| {
            let track = a.project.add_track(TrackKind::Midi, None);
            a.add_midi_clip(track, 0.0, cx);
            let clip = a.project.track(track).unwrap().clips[0].id;
            a.select_clip(track, clip, cx);
            a.selection.time = Some(TimeSelection::range(track, track, 0.0, 4.0));
            let selected = a.project.selected_clips.clone();
            assert!(!selected.is_empty());
            let marker = a.insert_marker_beat;
            let range = a.selection.time;
            a.overlay_attach_attempted = true;

            a.set_audio_device(Some("no such device".into()), cx);

            assert!(a.engine.is_none());
            assert_eq!(a.project.selected_clips, selected);
            assert_eq!(a.insert_marker_beat, marker);
            assert!(range.is_some() && a.selection.time == range);
            assert!(!a.overlay_attach_attempted, "the next engine gets an overlay");
            assert!(a.status_message.as_ref().unwrap().contains("not found"));
        });
    }
}
