//! Follow: the Arrangement and Clip Detail turn the page to keep the playhead in view.
//!
//! Like in Live, one switch covers both views. Editing the timeline or scrolling it sideways
//! pauses following until playback starts again, the playhead is placed by hand, or the switch
//! is pressed.

use daw_core::{AutomationLane, ClipId, ClipKind, FocusTarget, PluginHost, Project, TrackId};
use gpui_kit::Context;

use super::{DawApp, DragState};

#[derive(Clone, Copy, Default)]
pub(super) struct FollowPause {
    paused: bool,
    /// Whether the switch has been redrawn since the pause.
    shown: bool,
}

/// Whether an edit changed something on the timeline, rather than in the mixer or on a device.
pub(super) fn edits_timeline(
    before: &Project,
    after: &Project,
    focus_before: &FocusTarget,
    focus_after: &FocusTarget,
) -> bool {
    let in_clip =
        |focus: &FocusTarget| matches!(focus, FocusTarget::Clip { .. } | FocusTarget::MidiNote { .. });
    let loop_region = |p: &Project| (p.loop_start_beat, p.loop_length_beats);
    in_clip(focus_before)
        || in_clip(focus_after)
        || loop_region(before) != loop_region(after)
        || !clip_spans(before).eq(clip_spans(after))
        || !automation(before).eq(automation(after))
}

/// Every track, each followed by the start and length of its clips.
fn clip_spans(project: &Project) -> impl Iterator<Item = (TrackId, Option<(ClipId, f64, f64)>)> {
    project.tracks.iter().flat_map(|t| {
        let clips = t.clips.iter().map(|c| Some((c.id, c.start_beat, c.length_beats)));
        std::iter::once(None).chain(clips).map(|clip| (t.id, clip))
    })
}

fn automation(project: &Project) -> impl Iterator<Item = &AutomationLane> {
    let tracks = project.tracks.iter().chain(&project.returns);
    tracks.chain([&project.master]).flat_map(|t| &t.automation)
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    /// Press the Follow switch: resumes following if it is paused, else turns it on or off.
    pub fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        if !self.follow_is_paused() {
            self.settings.follow_playback = !self.settings.follow_playback;
            self.save_settings();
        }
        self.resume_follow();
        // The overlay asks for the ticks that turn the page.
        self.wake_overlay();
        self.notify_transport(cx);
    }

    pub fn follow_is_paused(&self) -> bool {
        self.settings.follow_playback && self.transport.is_playing && self.follow_pause.paused
    }

    pub(super) fn pause_follow(&mut self) {
        self.follow_pause.paused = true;
    }

    pub(super) fn resume_follow(&mut self) {
        self.follow_pause = FollowPause::default();
    }

    /// Run a change the user does not make by hand without letting it pause following.
    pub(super) fn keep_follow(&mut self, change: impl FnOnce(&mut Self)) {
        let pause = self.follow_pause;
        change(self);
        self.follow_pause = pause;
    }

    pub(super) fn follow_needs_tick(&self) -> bool {
        self.settings.follow_playback
            && self.transport.is_playing
            && !(self.follow_pause.paused && self.follow_pause.shown)
    }

    /// Turn the page of the Arrangement and Clip Detail once the playhead leaves it.
    pub(super) fn follow_playhead(&mut self, cx: &mut Context<Self>) {
        if !self.follow_needs_tick() {
            return;
        }
        if self.follow_pause.paused {
            self.follow_pause.shown = true;
            self.notify_transport(cx);
            return;
        }
        if self.drag_state.is_some_and(holds_timeline) {
            return;
        }
        let beat = self.current_playhead_beat();
        let x = beat as f32 * self.arrangement_view.px_per_beat;
        if self.arrangement_view.follow_x(x, f32::INFINITY) {
            self.notify_arrangement(cx);
        }
        if let Some((x, content_w)) = self.detail_playhead_x(beat)
            && self.detail_view.follow_x(x, content_w)
        {
            self.notify_clip_detail(cx);
        }
    }

    /// Position of the playhead in the clip shown in Clip Detail, and the width of its content.
    fn detail_playhead_x(&self, beat: f64) -> Option<(f32, f32)> {
        let (track_id, clip_id) = self.project.selected_clip?;
        let clip = self.project.clip(track_id, clip_id)?;
        let rel_beat = beat - clip.start_beat;
        if !(0.0..=clip.length_beats).contains(&rel_beat) {
            return None;
        }
        let loop_beats = clip.loop_length_beats.max(1e-4);
        let in_loop = if clip.length_beats > loop_beats + 1e-4 {
            rel_beat % loop_beats
        } else {
            rel_beat
        };
        let (content_beat, total_beats) = match &clip.kind {
            ClipKind::Audio(audio) => {
                let bpm = self.project.bpm.max(1.0);
                let region_start = audio.region_start_beat(bpm);
                let total = audio.timeline_end_beat(bpm).max(region_start + loop_beats);
                ((region_start + in_loop).clamp(0.0, total), total)
            }
            ClipKind::Midi(midi) => {
                let region_start = midi.offset_beats.max(0.0);
                let total = (region_start + loop_beats).max(clip.length_beats);
                (region_start + in_loop, total)
            }
        };
        let px_per_beat = self.detail_view.px_per_beat;
        Some((
            content_beat as f32 * px_per_beat,
            total_beats as f32 * px_per_beat,
        ))
    }
}

/// Whether a drag needs the timeline to stay in place under the pointer.
fn holds_timeline(drag: DragState) -> bool {
    !matches!(
        drag,
        DragState::Volume { .. }
            | DragState::Pan { .. }
            | DragState::Send { .. }
            | DragState::Bpm { .. }
            | DragState::MetronomeVolume { .. }
            | DragState::PreviewVolume { .. }
            | DragState::ScrollMixerX { .. }
    )
}

#[cfg(test)]
mod tests {
    use daw_core::{MidiClip, SharedNotes, TrackKind, beats_to_samples};
    use gpui_kit::{
        AppContext as _, Bounds, Entity, Modifiers, MouseMoveEvent, ScrollDelta, ScrollEvent,
        TestAppContext, point, px, size, test::TestWindowExt as _,
    };

    use super::*;
    use crate::app::{
        ActivePanel, TimeSelection, TransportEditField, test_support::TestPluginHost,
        tests::open_test_daw,
    };

    type App = DawApp<TestPluginHost>;

    /// Playing a 64-beat clip, too long to fit in either view.
    fn play_long_clip(app: &Entity<App>, cx: &mut TestAppContext) {
        app.update(cx, |a, cx| {
            let track = a.project.add_track(TrackKind::Midi, None);
            let notes = ClipKind::Midi(MidiClip::new(SharedNotes::default()));
            let clip = a.project.add_clip(track, "Long", 0.0, 64.0, notes).unwrap();
            a.project.selected_clip = Some((track, clip));
            for view in [&mut a.arrangement_view, &mut a.detail_view] {
                view.px_per_beat = 80.0;
                view.scroll_x = 0.0;
                let area = size(px(800.0), px(400.0));
                view.bounds.set(Bounds::new(point(px(0.0), px(0.0)), area));
            }
            a.play_from_insert_marker(cx);
        });
    }

    /// Move the playhead to `beat`; returns the first beat shown in the two views.
    fn play_to(a: &mut App, beat: f64, cx: &mut Context<App>) -> (f32, f32) {
        a.playhead_samples = beats_to_samples(beat, 48_000.0, a.project.bpm) as f64;
        a.follow_playhead(cx);
        let first_beat = |view: &daw_ui::TimelineViewport| view.scroll_x / view.px_per_beat;
        (first_beat(&a.arrangement_view), first_beat(&a.detail_view))
    }

    fn scroll(a: &mut App, panel: ActivePanel, dx: f32, dy: f32, cx: &mut Context<App>) {
        let event = ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            ..Default::default()
        };
        a.handle_viewport_scroll(panel, &event, cx);
    }

    #[gpui_kit::test]
    fn one_switch_turns_the_page_of_both_views(cx: &mut TestAppContext) {
        let (_handle, app) = open_test_daw(cx);
        play_long_clip(&app, cx);
        app.update(cx, |a, cx| {
            assert_eq!(play_to(a, 5.0, cx), (0.0, 0.0));
            let (arrangement, detail) = play_to(a, 30.0, cx);
            for first_beat in [arrangement, detail] {
                assert!((26.0..30.0).contains(&first_beat), "{first_beat}");
            }

            a.toggle_follow(cx);
            assert!(!a.settings.follow_playback && !a.follow_needs_tick());
            assert_eq!(play_to(a, 60.0, cx), (arrangement, detail));

            // The Arrangement goes on past the last clip.
            a.toggle_follow(cx);
            assert!(play_to(a, 100.0, cx).0 > 90.0);

            a.stop_playback(cx);
            assert!(!a.follow_needs_tick());
        });
    }

    #[gpui_kit::test]
    fn scrolling_sideways_pauses_until_resumed(cx: &mut TestAppContext) {
        let (_handle, app) = open_test_daw(cx);
        play_long_clip(&app, cx);
        app.update(cx, |a, cx| {
            for panel in [ActivePanel::Arrangement, ActivePanel::ClipDetail] {
                scroll(a, panel, 0.0, -30.0, cx);
                assert!(!a.follow_is_paused(), "vertical scrolling keeps following");
                scroll(a, panel, -40.0, 0.0, cx);
                assert!(a.follow_is_paused());
                let before = (a.arrangement_view.scroll_x, a.detail_view.scroll_x);
                play_to(a, 50.0, cx);
                assert_eq!(before, (a.arrangement_view.scroll_x, a.detail_view.scroll_x));
                assert!(!a.follow_needs_tick(), "nothing to do while paused");

                // Pressing the switch resumes instead of turning it off.
                a.toggle_follow(cx);
                assert!(a.settings.follow_playback && !a.follow_is_paused());
                assert!(play_to(a, 50.0, cx).0 > 40.0);
                play_to(a, 1.0, cx);
            }

            // So does dragging the view, until playback starts again.
            a.start_pan(ActivePanel::Arrangement, point(px(300.0), px(9.0)), false, cx);
            assert!(!a.follow_is_paused());
            let to = MouseMoveEvent { position: point(px(200.0), px(9.0)), ..Default::default() };
            a.handle_mouse_move(&to, cx);
            a.handle_mouse_up(cx);
            assert!(a.follow_is_paused());
            a.stop_playback(cx);
            assert!(!a.follow_is_paused());
            a.play_from_insert_marker(cx);
            assert!(!a.follow_is_paused());

            // Or until the playhead is placed by hand.
            a.pause_follow();
            a.start_scrub(ActivePanel::Arrangement, 0.0, px(80.0), &Modifiers::default(), cx);
            assert!(!a.follow_is_paused());
        });
    }

    #[gpui_kit::test]
    fn only_timeline_edits_by_the_user_pause(cx: &mut TestAppContext) {
        let (_handle, app) = open_test_daw(cx);
        play_long_clip(&app, cx);
        app.update(cx, |a, cx| {
            let (track, clip) = a.project.selected_clip.unwrap();
            a.toggle_mute(track, cx);
            a.undo(cx);
            a.set_bpm(90.0, cx);
            assert!(!a.follow_is_paused());

            let mut pauses = |what: &str, edit: &mut dyn FnMut(&mut App, &mut Context<App>)| {
                a.resume_follow();
                edit(a, cx);
                assert!(a.follow_is_paused(), "{what}");
            };
            pauses("loop", &mut |a, cx| a.nudge_loop_region(1, cx));
            pauses("clip", &mut |a, cx| a.add_midi_clip(track, 80.0, cx));
            pauses("undo", &mut |a, cx| a.undo(cx));
            pauses("redo", &mut |a, cx| a.redo(cx));
            pauses("trim", &mut |a, cx| {
                a.active_panel = ActivePanel::Arrangement;
                a.time_selection = Some(TimeSelection::range(track, track, 48.0, 64.0));
                a.delete_selection(cx);
                assert_eq!(a.project.clip(track, clip).unwrap().length_beats, 48.0);
            });
            pauses("undo trim", &mut |a, cx| a.undo(cx));
            pauses("delete", &mut |a, cx| a.remove_clip(track, clip, cx));

            // Agents and finished recordings edit the project behind the user's back.
            a.resume_follow();
            let before = a.project.clone();
            a.project.loop_start_beat += 1.0;
            let (from, to) = (FocusTarget::Global, FocusTarget::Global);
            a.record_background_undo("Agent", before, from, to, Default::default(), Default::default());
            assert!(!a.follow_is_paused());
        });
    }

    #[gpui_kit::test]
    fn dragging_holds_the_page(cx: &mut TestAppContext) {
        let (_handle, app) = open_test_daw(cx);
        play_long_clip(&app, cx);
        app.update(cx, |a, cx| {
            a.start_drag_loop_region(2, px(10.0), cx);
            assert_eq!(play_to(a, 30.0, cx), (0.0, 0.0));
            a.handle_mouse_up(cx);
            assert!(play_to(a, 30.0, cx).0 > 20.0);
        });
    }

    #[gpui_kit::test]
    fn dragging_past_the_edge_pauses(cx: &mut TestAppContext) {
        let (_handle, app) = open_test_daw(cx);
        play_long_clip(&app, cx);
        app.update(cx, |a, cx| {
            a.start_marquee_select_clips(None, point(px(400.0), px(200.0)), false, cx);
            let past_edge = a.arrangement_view.bounds.get().right() + px(100.0);
            let to = MouseMoveEvent { position: point(past_edge, px(200.0)), ..Default::default() };
            a.handle_mouse_move(&to, cx);
            assert!(!a.follow_is_paused());
            for _ in 0..50 {
                a.tick_arrangement_drag_autoscroll(cx);
            }
            a.handle_mouse_up(cx);
            let scrolled = a.arrangement_view.scroll_x;
            assert!(scrolled > 0.0 && a.follow_is_paused());
            play_to(a, 0.0, cx);
            assert_eq!(a.arrangement_view.scroll_x, scrolled);
        });
    }

    #[gpui_kit::test]
    fn typing_a_position_resumes(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);
        play_long_clip(&app, cx);
        for (field, position) in [
            (TransportEditField::BarsPosition, "9.1.1"),
            (TransportEditField::TimePosition, "00:16.000"),
        ] {
            cx.update_window(handle, |_, window, cx| {
                app.update(cx, |a, cx| {
                    a.pause_follow();
                    a.begin_edit_transport(field, window, cx);
                    let input = a.editing_transport.as_ref().unwrap().input.clone();
                    input.update(cx, |input, cx| input.set_value(position, window, cx));
                    a.commit_edit_transport(window, cx);
                    assert!(!a.follow_is_paused(), "{position}");
                    assert!((a.current_playhead_beat() - 32.0).abs() < 0.1, "{position}");
                });
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn transport_bar_button_toggles(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);
        for on in [false, true] {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.click("btn-follow", cx);
            })
            .unwrap();
            app.read_with(cx, |a, _| assert_eq!(a.settings.follow_playback, on));
        }
    }
}
