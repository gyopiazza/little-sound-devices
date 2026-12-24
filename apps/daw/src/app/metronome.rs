//! Metronome options, and starting the transport with or without a count-in.

use daw_core::{EngineCommand, MetronomeConfig, PluginHost};
use gpui_kit::*;

use super::DawApp;

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    /// Start the engine from its current position, after the count-in if there is one.
    pub(super) fn start_engine_playback(&mut self) {
        let bars = self
            .settings
            .metronome
            .count_in_bars(self.recording.is_some());
        self.resume_follow();
        self.transport.is_playing = true;
        self.transport.counting_in = bars > 0;
        if let Some(ref mut eng) = self.engine {
            eng.send(if bars > 0 {
                EngineCommand::PlayAfterCountIn { bars }
            } else {
                EngineCommand::Play
            });
        }
    }

    pub(super) fn sync_metronome_to_engine(&mut self) {
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetMetronome(self.settings.metronome));
        }
    }

    /// Change the metronome options and remember them for the next launch.
    pub fn update_metronome(
        &mut self,
        change: impl FnOnce(&mut MetronomeConfig),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.settings.metronome);
        self.sync_metronome_to_engine();
        self.save_settings();
        self.notify_transport(cx);
    }

    /// Follow a volume drag. Saved once it ends, in `handle_mouse_up`.
    pub(super) fn drag_metronome_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.settings.metronome.volume = volume.clamp(0.0, 1.0);
        self.sync_metronome_to_engine();
        self.notify_transport(cx);
    }
}

#[cfg(test)]
mod tests {
    use daw_core::{CountIn, TrackKind};
    use daw_engine::AudioEngine;
    use gpui_kit::{
        App, AppContext as _, TestAppContext, Window, point, px, test::TestWindowExt as _,
    };

    use crate::app::tests::open_test_daw;

    #[gpui_kit::test]
    fn count_in_delays_playback_and_recording(cx: &mut TestAppContext) {
        let (_handle, app) = open_test_daw(cx);
        app.update(cx, |a, cx| {
            let mut engine = AudioEngine::start_offline(48_000, 512);
            engine.sync_project(&a.project);
            a.engine = Some(engine);
            let mut out = vec![0.0f32; 1024];

            // Off: playback starts at once, whatever the count-in is.
            a.update_metronome(|m| m.count_in = CountIn::OneBar, cx);
            a.play_from_insert_marker(cx);
            assert!(!a.transport.counting_in);
            a.stop_playback(cx);

            // On: the playhead waits. Stopping during the count-in leaves it in place.
            a.update_metronome(|m| m.enabled = true, cx);
            a.set_insert_marker_beat(4.0, cx);
            a.play_from_insert_marker(cx);
            assert!(a.transport.is_playing && a.transport.counting_in);
            let engine = a.engine.as_mut().unwrap();
            engine.process_offline(&mut out, 2);
            assert!(engine.transport().counting_in);
            a.stop_playback(cx);
            assert!(!a.transport.counting_in);
            assert!((a.current_playhead_beat() - 4.0).abs() < 1e-6);

            // Only while recording: normal playback is not delayed, recording is.
            a.update_metronome(|m| m.only_while_recording = true, cx);
            a.play_from_insert_marker(cx);
            assert!(!a.transport.counting_in);
            a.stop_playback(cx);
            let track = a.project.tracks.iter_mut();
            for t in track.filter(|t| t.kind == TrackKind::Midi) {
                t.armed = true;
            }
            a.toggle_record(cx);
            assert!(a.is_recording() && a.transport.counting_in);
        });
    }

    #[gpui_kit::test]
    fn transport_bar_button_and_menu_change_the_metronome(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);
        // One interaction at a time: the menu closes once the events of a click are handled.
        let mut step = |act: &mut dyn FnMut(&mut Window, &mut App)| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                act(window, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let app = app.read(cx);
                let (metronome, layout) = (app.settings.metronome, app.overlay_layout.borrow());
                assert!(!layout.occluded);
                let menu = window.try_find("popup-menu").map(|menu| menu.bounds());
                assert_eq!(menu.is_none(), layout.cutout.is_empty());
                (metronome, menu, layout.cutout)
            })
            .unwrap()
        };

        let (metronome, ..) = step(&mut |window, cx| window.click("btn-metronome", cx));
        assert!(metronome.enabled);

        // The playhead, counters and meters keep out of the menu, and only of the menu.
        let (_, menu, cut) = step(&mut |window, cx| window.click("btn-metronome-menu", cx));
        let menu = menu.expect("the menu is open");
        for (cut, edge) in [
            (cut.x, menu.left()),
            (cut.y, menu.top()),
            (cut.x + cut.w, menu.right()),
            (cut.y + cut.h, menu.bottom()),
        ] {
            assert!((cut - f32::from(edge)).abs() <= 6.0, "{cut} {edge:?}");
        }

        // Choosing an option closes the menu, like the grid menu.
        let (metronome, menu, _) =
            step(&mut |window, cx| window.within("popup-menu").click(3usize, cx));
        assert_eq!(metronome.count_in, CountIn::TwoBars);
        assert!(menu.is_none());
        step(&mut |window, cx| window.click("btn-metronome-menu", cx));
        let (metronome, menu, _) =
            step(&mut |window, cx| window.within("popup-menu").click(6usize, cx));
        assert!(metronome.only_while_recording);
        assert!(menu.is_none());

        // The slider follows the pointer and leaves the menu open.
        step(&mut |window, cx| window.click("btn-metronome-menu", cx));
        let (metronome, menu, _) = step(&mut |window, cx| {
            let slider = window.find("metronome-volume").bounds();
            let from = slider.center();
            window.drag(from, from + point(slider.size.width * 0.25, px(0.0)), cx);
        });
        assert!((metronome.volume - 0.75).abs() < 0.01, "{metronome:?}");
        assert!(menu.is_some());

        let (_, menu, _) = step(&mut |window, cx| window.press("escape", cx));
        assert!(menu.is_none());
    }
}
