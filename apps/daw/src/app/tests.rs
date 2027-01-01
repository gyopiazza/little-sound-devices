//! The app as a whole, in a window without audio hardware.

use super::test_support::TestPluginHost;
use super::{ActivePanel, DawApp, DawShell, TimeSelection};
use crate::actions::{run_commands_on, setup_menus_and_keybindings};
use daw_core::{
    ClipId, ClipKind, MidiChannelFilter, MidiClip, NoteKey, Project, SharedNotes, TrackId, TrackKind,
};
use gpui_kit::{
    AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions,
    px, size,
    test::TestWindowExt as _,
};
use std::sync::Arc;

/// Keys of the notes `indices` of a clip.
pub(super) fn note_keys<T: FromIterator<NoteKey>>(
    track_id: TrackId,
    clip_id: ClipId,
    indices: impl IntoIterator<Item = usize>,
) -> T {
    indices.into_iter().map(|index| NoteKey { track_id, clip_id, index }).collect()
}

pub(crate) fn open_test_daw(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<DawApp<TestPluginHost>>,
) {
    open_test_daw_sized(size(px(1360.0), px(840.0)), cx)
}

pub(super) fn open_test_daw_sized(
    window_size: gpui_kit::Size<gpui_kit::Pixels>,
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<DawApp<TestPluginHost>>,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| daw_ui::apply_theme(cx));
    cx.update(setup_menus_and_keybindings);

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Point::default(),
            window_size,
        ))),
        ..Default::default()
    };
    let host = Arc::new(TestPluginHost::default());
    let mut app_holder = None;
    let handle = cx
        .update(|cx| {
            gpui_kit::open_window(options, cx, |window, cx| {
                let app_entity =
                    cx.new(|cx| DawApp::new_headless_for_test(host, window, cx));
                app_holder = Some(app_entity.clone());
                run_commands_on(&app_entity, cx);
                cx.new(|_| DawShell { app: app_entity })
            })
        })
        .unwrap()
        .0;
    let app_entity = app_holder.unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    (handle, app_entity)
}

#[gpui_kit::test]
fn backspace_and_delete_keys_remove_selected_tracks_and_respect_clip_priority(
    cx: &mut TestAppContext,
) {
    let (handle, app) = open_test_daw(cx);

    // Default project: [MIDI, Audio], Returns [A Reverb, B Delay], Master.
    let (t_midi, t_audio, r0) = app.read_with(cx, |a, _| {
        (a.project.tracks[0].id, a.project.tracks[1].id, a.project.returns[0].id)
    });

    // 1. Select MIDI track and press Backspace -> deletes MIDI track.
    app.update(cx, |a, cx| {
        a.select_track(t_midi, cx);
        assert!(a.selection.track_active);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("backspace", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!(a.project.track(t_midi).is_none());
        assert_eq!(a.project.tracks.len(), 1);
        assert_eq!(a.project.selected_track, t_audio);
        assert!(a.selection.track_active);
    });

    // Undo restores MIDI track cleanly.
    app.update(cx, |a, cx| a.undo(cx));
    app.read_with(cx, |a, _| {
        assert_eq!(a.project.tracks.len(), 2);
        assert!(a.project.track(t_midi).is_some());
    });

    // 2. Select Audio track and press forward-delete (`delete` = European `Canc`) -> deletes Audio track.
    app.update(cx, |a, cx| {
        a.select_track(t_audio, cx);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("delete", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!(a.project.track(t_audio).is_none());
        assert_eq!(a.project.tracks.len(), 1);
    });

    // 3. Select a Return track and press Backspace -> deletes Return track.
    app.update(cx, |a, cx| {
        a.select_track(r0, cx);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("backspace", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!(a.project.track(r0).is_none());
        assert_eq!(a.project.returns.len(), 1);
    });

    // 4. Master cannot be deleted even when selected + Backspace pressed.
    app.update(cx, |a, cx| {
        a.select_track(Project::MASTER_ID, cx);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("backspace", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert_eq!(a.project.master.id, Project::MASTER_ID);
    });

    // 5. Clip selection clears `track_selection_active`: Backspace deletes only the clip, not the track.
    let (extra_tid, clip_id) = app.update(cx, |a, cx| {
        a.add_track(TrackKind::Midi, cx);
        let tid = a.project.selected_track;
        let cid = a
            .project
            .add_clip(
                tid,
                "Clip",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip::new(SharedNotes::default())),
            )
            .unwrap();
        a.select_track(tid, cx);
        // Suppose user had selected MIDI notes earlier; clicking track header must clear that.
        a.active_panel = ActivePanel::ClipDetail;
        a.selection.notes = note_keys(tid, cid, [0]);
        a.select_track(tid, cx);
        assert_eq!(a.active_panel, ActivePanel::Arrangement);
        assert!(a.selection.notes.is_empty());

        // Now select the clip -> deletes clip instead of track!
        a.select_clip(tid, cid, cx);
        assert!(!a.selection.track_active);
        (tid, cid)
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("backspace", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!(a.project.track(extra_tid).is_some(), "clip delete must not remove track");
        assert!(a.project.clip(extra_tid, clip_id).is_none(), "clip should be deleted");
    });

    // 6. Selecting track then clicking lane (`start_time_range_select`) clears track selection.
    app.update(cx, |a, cx| {
        a.select_track(extra_tid, cx);
        assert!(a.selection.track_active);
        a.start_time_range_select(ActivePanel::Arrangement, extra_tid, 0.0, px(120.0), cx);
        a.drag.state = None;
        assert!(!a.selection.track_active);
        a.selection.time = Some(TimeSelection::point(extra_tid, 2.0));
        a.delete_selection(cx);
        assert!(a.project.track(extra_tid).is_some());
    });
}

#[gpui_kit::test]
fn loop_region_keyboard_shortcuts_and_toggle_work(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);

    // Set fixed 1-beat grid and initial loop region [4.0, 8.0] (length 4.0).
    app.update(cx, |a, cx| {
        a.arrangement.grid = daw_ui::GridSettings {
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
            snap: true,
        };
        a.project.set_loop_region(4.0, 4.0);
        a.selection.loop_region = true;
        a.active_panel = ActivePanel::Arrangement;
        a.notify_arrangement(cx);
    });

    #[cfg(target_os = "macos")]
    let toggle_key = "cmd-l";
    #[cfg(not(target_os = "macos"))]
    let toggle_key = "ctrl-l";
    #[cfg(target_os = "macos")]
    let mod_prefix = "cmd-";
    #[cfg(not(target_os = "macos"))]
    let mod_prefix = "ctrl-";

    // 1. Cmd/Ctrl+L toggles loop on and off.
    cx.update_window(handle, |_, window, cx| {
        window.press(toggle_key, cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!(a.project.loop_enabled);
    });

    // 2. Right / Left arrow nudges loop region by current grid (1 beat).
    cx.update_window(handle, |_, window, cx| {
        window.press("right", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_start_beat - 5.0).abs() < 1e-6);
        assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("left", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_start_beat - 4.0).abs() < 1e-6);
    });

    // 3. Down / Up arrow shifts loop region right / left by its length (4 beats).
    cx.update_window(handle, |_, window, cx| {
        window.press("down", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_start_beat - 8.0).abs() < 1e-6);
        assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("up", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_start_beat - 4.0).abs() < 1e-6);
    });

    // 4. Cmd/Ctrl + Right / Left lengthens / shortens loop by grid (1 beat).
    let mod_right = format!("{mod_prefix}right");
    let mod_left = format!("{mod_prefix}left");
    cx.update_window(handle, |_, window, cx| {
        window.press(&mod_right, cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_start_beat - 4.0).abs() < 1e-6);
        assert!((a.project.loop_length_beats - 5.0).abs() < 1e-6);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press(&mod_left, cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
    });

    // 5. Cmd/Ctrl + Up / Down doubles / halves loop length.
    let mod_up = format!("{mod_prefix}up");
    let mod_down = format!("{mod_prefix}down");
    cx.update_window(handle, |_, window, cx| {
        window.press(&mod_up, cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_length_beats - 8.0).abs() < 1e-6);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press(&mod_down, cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
    });

    // 6. Cmd/Ctrl+L toggles loop off.
    cx.update_window(handle, |_, window, cx| {
        window.press(toggle_key, cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| {
        assert!(!a.project.loop_enabled);
    });
}

#[gpui_kit::test]
fn live_63_transport_insert_marker_continue_play_stop_rewind_and_scrub_area(
    cx: &mut TestAppContext,
) {
    use daw_core::beats_to_samples;
    use gpui_kit::{Modifiers, point};

    let (_handle, app) = open_test_daw(cx);

    app.update(cx, |a, cx| {
        a.arrangement.grid = daw_ui::GridSettings {
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
            snap: true,
        };
        a.arrangement.view.px_per_beat = 40.0;
        a.arrangement.view.scroll_x = 0.0;
        a.arrangement.view.bounds.set(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(800.0), px(400.0)),
        ));

        // 1. Moving Insert Marker while stopped updates the Insert Marker without moving Playhead.
        a.set_insert_marker_beat(4.0, cx);
        assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);
        assert!((a.current_playhead_beat() - 0.0).abs() < 1e-4);

        // 2. Space (toggle_play) starts playback from Insert Marker (beat 4.0).
        a.toggle_play(cx);
        assert!(a.transport.is_playing);
        assert!((a.current_playhead_beat() - 4.0).abs() < 1e-4);

        // Simulate playback advancing to beat 7.5, then Stop.
        let sr = a.transport.sample_rate.max(1) as f64;
        let bpm = a.project.bpm;
        let stop_samples = beats_to_samples(7.5, sr, bpm);
        a.transport.sample_position = stop_samples;
        a.playhead_samples = stop_samples as f64;
        a.stop_playback(cx);

        assert!(!a.transport.is_playing);
        assert!(a.last_stop_sample.is_some());
        // Playhead stays at stop position (does NOT jump back to Insert Marker on Stop).
        assert_eq!(a.transport.sample_position, a.last_stop_sample.unwrap());
        assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);

        // 3. Shift+Space (continue_play) resumes from last_stop_sample.
        a.last_stop_sample = Some(stop_samples);
        a.continue_play(cx);
        assert!(a.transport.is_playing);
        assert_eq!(a.transport.sample_position, stop_samples);

        // 4. Space while stopped jumps Playhead back to Insert Marker (4.0) and plays.
        a.stop_playback(cx);
        assert!(!a.transport.is_playing);
        a.toggle_play(cx);
        assert!(a.transport.is_playing);
        assert!((a.current_playhead_beat() - 4.0).abs() < 1e-4);

        // 5. Clicking Play while already playing restarts from Insert Marker (4.0).
        a.transport.sample_position = stop_samples;
        a.play_from_insert_marker(cx);
        assert!(a.transport.is_playing);
        assert!((a.current_playhead_beat() - 4.0).abs() < 1e-4);

        // 6. Separate Stop button: 1st click stops (keeps Insert Marker),
        //    2nd click while stopped rewinds Insert Marker & Playhead to 1.1.1 (beat 0.0).
        a.stop_transport(cx);
        assert!(!a.transport.is_playing);
        assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);
        a.stop_transport(cx);
        assert!(!a.transport.is_playing);
        assert!((a.insert_marker_beat - 0.0).abs() < 1e-6);
        assert!((a.current_playhead_beat() - 0.0).abs() < 1e-4);
        assert!(a.last_stop_sample.is_none());

        // 7. Play Selection starts at selection start and arms stop_at_sample at selection end.
        let tid = a.project.tracks[0].id;
        a.selection.time = Some(TimeSelection {
            track_id: tid,
            end_track_id: tid,
            anchor_beat: 2.0,
            head_beat: 6.0,
            lane: None,
            head_lane: None,
        });
        a.play_selection(cx);
        assert!(a.transport.is_playing);
        assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);
        assert!((a.current_playhead_beat() - 2.0).abs() < 1e-4);
        let expected_stop = beats_to_samples(6.0, sr, bpm);
        assert_eq!(a.play_selection_stop_sample, Some(expected_stop));

        // Engine auto-stop keeps Playhead at stop point (6.0) and preserves Insert Marker (2.0).
        a.handle_engine_auto_stop(expected_stop, cx);
        assert!(!a.transport.is_playing);
        assert!(a.play_selection_stop_sample.is_none());
        assert_eq!(a.last_stop_sample, Some(expected_stop));
        assert_eq!(a.transport.sample_position, expected_stop);
        assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);

        // 8. Scrub Area click/drag snaps to grid (1 beat), stays silent while held,
        //    preserves Insert Marker (2.0), and launches playback cleanly on mouse release.
        // x = 132px at 40 px/beat => 3.3 beats -> snaps to 3.0.
        a.start_scrub_area(px(132.0), &Modifiers::default(), cx);
        assert!(!a.transport.is_playing);
        assert!((a.current_playhead_beat() - 3.0).abs() < 1e-4);
        assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);
        a.handle_mouse_up(cx);
        assert!(a.transport.is_playing);
        assert!((a.current_playhead_beat() - 3.0).abs() < 1e-4);
        assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);

        // With snap-bypass modifier (Cmd on macOS, Ctrl elsewhere), Scrub Area seeks unsnapped
        // (pausing playback while held) and launches playback cleanly on release.
        let mut bypass_mods = Modifiers::default();
        #[cfg(target_os = "macos")]
        {
            bypass_mods.platform = true;
        }
        #[cfg(not(target_os = "macos"))]
        {
            bypass_mods.control = true;
        }
        a.start_scrub_area(px(132.0), &bypass_mods, cx);
        assert!(!a.transport.is_playing);
        assert!((a.current_playhead_beat() - 3.3).abs() < 1e-3);
        assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);
        a.handle_mouse_up(cx);
        assert!(a.transport.is_playing);
        assert!((a.current_playhead_beat() - 3.3).abs() < 1e-3);
        assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);

        // 9. Time Ruler scrub snaps to grid and respects Cmd/Ctrl snap-bypass without auto-playing.
        a.stop_playback(cx);
        a.start_scrub(
            ActivePanel::Arrangement,
            0.0,
            px(132.0),
            &Modifiers::default(),
            cx,
        );
        assert!(!a.transport.is_playing);
        assert!((a.current_playhead_beat() - 3.0).abs() < 1e-4);
        assert!((a.insert_marker_beat - 3.0).abs() < 1e-6);

        a.start_scrub(ActivePanel::Arrangement, 0.0, px(132.0), &bypass_mods, cx);
        assert!(!a.transport.is_playing);
        assert!((a.current_playhead_beat() - 3.3).abs() < 1e-3);
        assert!((a.insert_marker_beat - 3.3).abs() < 1e-3);
        a.drag.state = None;
    });
}

#[gpui_kit::test]
fn marquee_time_frame_arrangement_snaps_to_grid_and_preserves_offsets_on_duplicate_and_paste(
    cx: &mut TestAppContext,
) {
    use daw_core::{ClipKind, MidiClip};
    use gpui_kit::{Bounds, point, px, size};

    let (_handle, app) = open_test_daw(cx);

    app.update(cx, |a, cx| {
        a.arrangement.grid = daw_ui::GridSettings {
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
            snap: true,
        };
        a.arrangement.view.px_per_beat = 40.0;
        a.arrangement.view.scroll_x = 0.0;
        a.arrangement.view.bounds.set(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(800.0), px(400.0)),
        ));
        a.arrangement.bounds.set(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(800.0), px(400.0)),
        ));

        // Ensure two MIDI tracks with off-grid clips inside bar 1 [0.0..4.0].
        a.project.tracks.clear();
        let t0 = a.project.add_track(TrackKind::Midi, Some("MIDI 1".into()));
        let t1 = a.project.add_track(TrackKind::Midi, Some("MIDI 2".into()));
        a.project.add_clip(
            t0,
            "OffGrid A",
            0.25,
            1.25,
            ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
        );
        a.project.add_clip(
            t1,
            "OffGrid B",
            1.75,
            0.75,
            ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
        );

        // Marquee drag across both tracks from raw 0.1 beats (4px) to 3.9 beats (156px).
        let t0_h = crate::ui::arrangement::track_main_height(a.project.track(t0).unwrap());
        a.apply_marquee_select_clips(4.0, 4.0, px(156.0), px(t0_h + 10.0));

        let sel = a.selection.time.expect("marquee should set time_selection");
        assert_eq!(sel.track_id, t0);
        assert_eq!(sel.end_track_id, t1);
        assert!((sel.start() - 0.0).abs() < 1e-6);
        assert!((sel.end() - 4.0).abs() < 1e-6);
        assert!((a.insert_marker_beat - 0.0).abs() < 1e-6);
        assert_eq!(a.project.selected_clips.len(), 2);

        // Duplicate preserves the 4-beat grid frame across both tracks.
        a.active_panel = ActivePanel::Arrangement;
        a.duplicate_selection(cx);

        let t0_starts: Vec<f64> = a
            .project
            .track(t0)
            .unwrap()
            .clips
            .iter()
            .map(|c| c.start_beat)
            .collect();
        let t1_starts: Vec<f64> = a
            .project
            .track(t1)
            .unwrap()
            .clips
            .iter()
            .map(|c| c.start_beat)
            .collect();
        assert_eq!(t0_starts.len(), 2);
        assert!((t0_starts[0] - 0.25).abs() < 1e-6);
        assert!((t0_starts[1] - 4.25).abs() < 1e-6);
        assert_eq!(t1_starts.len(), 2);
        assert!((t1_starts[0] - 1.75).abs() < 1e-6);
        assert!((t1_starts[1] - 5.75).abs() < 1e-6);

        let sel_after = a.selection.time.expect("duplicate should advance time_selection");
        assert!((sel_after.start() - 4.0).abs() < 1e-6);
        assert!((sel_after.end() - 8.0).abs() < 1e-6);
        assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);

        // Copy the [4.0..8.0] frame and paste at beat 12.0 across both tracks.
        a.copy_selection(cx);
        a.selection.time = Some(TimeSelection::point(t0, 12.0));
        a.paste_selection(cx);

        let t0_starts: Vec<f64> = a
            .project
            .track(t0)
            .unwrap()
            .clips
            .iter()
            .map(|c| c.start_beat)
            .collect();
        let t1_starts: Vec<f64> = a
            .project
            .track(t1)
            .unwrap()
            .clips
            .iter()
            .map(|c| c.start_beat)
            .collect();
        assert_eq!(t0_starts.len(), 3);
        assert!((t0_starts[2] - 12.25).abs() < 1e-6);
        assert_eq!(t1_starts.len(), 3);
        assert!((t1_starts[2] - 13.75).abs() < 1e-6);
        let after_paste = a.selection.time.expect("paste should advance insert point");
        assert!((after_paste.start() - 16.0).abs() < 1e-6);
    });
}

#[gpui_kit::test]
fn marquee_time_frame_piano_roll_preserves_offsets_and_enter_toggles_notes_only(
    cx: &mut TestAppContext,
) {
    use daw_core::{ClipKind, MidiClip, MidiNote};
    use gpui_kit::{Bounds, Modifiers, MouseMoveEvent, point, px, size};

    let (_handle, app) = open_test_daw(cx);

    app.update(cx, |a, cx| {
        a.detail.grid = daw_ui::GridSettings {
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
            snap: true,
        };
        a.detail.view.px_per_beat = 40.0;
        a.detail.view.scroll_x = 0.0;
        a.detail.scroll_y = 0.0;
        a.detail.bounds.set(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(800.0), px(1200.0)),
        ));

        a.project.tracks.clear();
        let tid = a.project.add_track(TrackKind::Midi, Some("Synth".into()));
        let mut midi = MidiClip::new(daw_core::SharedNotes::default());
        midi.notes.make_mut().push(MidiNote {
            pitch: 60,
            start_beat: 0.25,
            duration_beats: 0.5,
            velocity: 100,
            ..Default::default()
        });
        let cid = a
            .project
            .add_clip(tid, "Pattern", 4.0, 16.0, ClipKind::Midi(midi))
            .unwrap();
        a.project.select_track(tid);
        a.project.selected_clip = Some((tid, cid));
        a.active_panel = ActivePanel::ClipDetail;

        // Pitch 60 row Y in piano roll.
        let row_60 = (crate::ui::clip_detail::MAX_PITCH - 60) as f32;
        let y0 = px(row_60 * daw_ui::theme().piano_roll.row_h - 4.0);
        let y1 = px((row_60 + 1.0) * daw_ui::theme().piano_roll.row_h + 4.0);

        // Marquee drag from raw 0.1 beats (4px) to 3.9 beats (156px) -> snaps to [0.0, 4.0].
        a.start_marquee_select_notes(tid, cid, point(px(4.0), y0), false, cx);
        a.handle_mouse_move(
            &MouseMoveEvent {
                position: point(px(156.0), y1),
                pressed_button: Some(gpui_kit::MouseButton::Left),
                modifiers: Modifiers::default(),
            },
            cx,
        );
        a.handle_mouse_up(cx);

        assert_eq!(a.selection.notes.len(), 1);
        let sel = a.selection.time.expect("piano roll marquee should set timespan");
        assert_eq!(sel.track_id, tid);
        assert!((sel.start() - 4.0).abs() < 1e-6);
        assert!((sel.end() - 8.0).abs() < 1e-6);
        assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);

        // Duplicate with active timespan preserves the 0.25 offset in the next 4-beat bar.
        a.duplicate_selection(cx);
        let starts = |project: &Project| -> Vec<f64> {
            match &project.clip(tid, cid).unwrap().kind {
                ClipKind::Midi(m) => {
                    let mut v: Vec<f64> = m.notes.iter().map(|n| n.start_beat).collect();
                    v.sort_by(f64::total_cmp);
                    v
                }
                _ => unreachable!(),
            }
        };
        let s = starts(&a.project);
        assert_eq!(s.len(), 2);
        assert!((s[0] - 0.25).abs() < 1e-6);
        assert!((s[1] - 4.25).abs() < 1e-6);
        let sel2 = a.selection.time.expect("duplicate should advance timespan");
        assert!((sel2.start() - 8.0).abs() < 1e-6);
        assert!((sel2.end() - 12.0).abs() < 1e-6);

        // Copy timespan [8.0..12.0] (rel [4.0..8.0], note at rel 4.25 -> offset 0.25) and paste at 12.0 (rel 8.0).
        a.copy_selection(cx);
        a.selection.time = Some(TimeSelection::point(tid, 12.0));
        a.paste_selection(cx);
        let s = starts(&a.project);
        assert_eq!(s.len(), 3);
        assert!((s[2] - 8.25).abs() < 1e-6);

        // Toggle to timespan via Enter, then back to notes-only via Enter.
        a.selection.time = Some(TimeSelection::range(tid, tid, 12.0, 16.0));
        assert!(a.toggle_midi_timespan_selection(cx));
        assert!(a.selection.time.is_none());
        assert_eq!(a.selection.notes.len(), 1);

        // In notes-only mode, duplicate places note right after its own end (8.25 + 0.5 = 8.75).
        a.duplicate_selection(cx);
        let s = starts(&a.project);
        assert_eq!(s.len(), 4);
        assert!((s[3] - 8.75).abs() < 1e-6);

        // Pressing Enter again restores the last timespan.
        assert!(a.toggle_midi_timespan_selection(cx));
        let restored = a.selection.time.expect("Enter should restore last timespan");
        assert!((restored.start() - 12.0).abs() < 1e-6);
        assert!((restored.end() - 16.0).abs() < 1e-6);
    });
}

/// The clip plays its notes from beat 2 on, so content beat 2 is heard at beat 4.
#[gpui_kit::test]
fn notes_keep_their_place_in_a_clip_without_its_beginning(cx: &mut TestAppContext) {
    use daw_core::{ClipKind, MidiClip, MidiNote};
    use gpui_kit::{Bounds, Modifiers, MouseMoveEvent, point, px, size};

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        a.detail.grid = daw_ui::GridSettings {
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
            snap: true,
        };
        a.detail.view.px_per_beat = 40.0;
        a.detail.scroll_y = 0.0;
        a.detail.bounds
            .set(Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(1200.0))));
        let note = |start_beat| MidiNote {
            pitch: 60,
            start_beat,
            duration_beats: 0.5,
            velocity: 100,
            ..Default::default()
        };
        let mut midi = MidiClip::new(vec![note(0.25), note(2.25)]);
        midi.offset_beats = 2.0;
        let tid = a.project.add_track(TrackKind::Midi, None);
        let cid = a.project.add_clip(tid, "Pattern", 4.0, 8.0, ClipKind::Midi(midi)).unwrap();
        a.project.selected_clip = Some((tid, cid));
        a.active_panel = ActivePanel::ClipDetail;
        a.detail.view.scroll_x = 0.0;
        let starts = |a: &DawApp<_>| -> Vec<f64> {
            match &a.project.clip(tid, cid).unwrap().kind {
                ClipKind::Midi(m) => m.notes.iter().map(|n| n.start_beat).collect(),
                ClipKind::Audio(_) => unreachable!(),
            }
        };
        let range = |a: &DawApp<_>| a.selection.time.map(|s| (s.start(), s.end()));

        // A marquee over content beats 2 to 4 selects beats 4 to 6 of the arrangement.
        let row = (crate::ui::clip_detail::MAX_PITCH - 60) as f32;
        let y = |rows: f32| px((row + rows) * daw_ui::theme().piano_roll.row_h);
        a.start_marquee_select_notes(tid, cid, point(px(80.0), y(0.1)), false, cx);
        a.handle_mouse_move(
            &MouseMoveEvent {
                position: point(px(160.0), y(0.9)),
                pressed_button: Some(gpui_kit::MouseButton::Left),
                modifiers: Modifiers::default(),
            },
            cx,
        );
        a.handle_mouse_up(cx);
        assert_eq!(range(a), Some((4.0, 6.0)));
        assert_eq!(a.selection.notes, note_keys(tid, cid, [1]));

        // Enter finds the time of the selected note again.
        a.selection.time = None;
        a.selection.last_midi_timespan = None;
        assert!(a.toggle_midi_timespan_selection(cx));
        assert_eq!(range(a), Some((4.25, 4.75)));

        // Copying a range without selected notes takes those heard in it.
        a.selection.notes.clear();
        a.selection.time = Some(TimeSelection::range(tid, tid, 4.0, 6.0));
        a.copy_selection(cx);
        a.selection.time = Some(TimeSelection::point(tid, 6.0));
        a.paste_selection(cx);
        assert_eq!(starts(a), [0.25, 2.25, 4.25]);
        assert_eq!(range(a), Some((8.0, 8.0)));

        // The same for duplicating.
        a.selection.notes.clear();
        a.selection.time = Some(TimeSelection::range(tid, tid, 6.0, 8.0));
        a.duplicate_selection(cx);
        assert_eq!(starts(a), [0.25, 2.25, 4.25, 6.25]);
        assert_eq!(range(a), Some((8.0, 10.0)));

        // Without a place to paste at, notes go where the clip starts to play.
        a.selection.time = None;
        a.paste_selection(cx);
        assert_eq!(starts(a).last(), Some(&2.25));
    });
}

#[gpui_kit::test]
fn selected_clip_can_be_looped_and_multi_track_split_splits_all_spanned_clips(
    cx: &mut TestAppContext,
) {
    use daw_core::{ClipKind, MidiClip};

    let (_handle, app) = open_test_daw(cx);

    app.update(cx, |a, cx| {
        a.project.tracks.clear();
        let t0 = a.project.add_track(TrackKind::Midi, Some("Track 1".into()));
        let t1 = a.project.add_track(TrackKind::Midi, Some("Track 2".into()));
        let c0 = a
            .project
            .add_clip(
                t0,
                "Clip 1",
                2.0,
                8.0,
                ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
            )
            .unwrap();
        let _c1 = a
            .project
            .add_clip(
                t1,
                "Clip 2",
                0.0,
                12.0,
                ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
            )
            .unwrap();

        // 1. Selecting a clip replaces the time selection and leaves the Insert Marker alone,
        //    and Cmd+L loops the clip.
        a.project.loop_enabled = false;
        a.selection.time = Some(TimeSelection::range(t0, t1, 5.0, 6.0));
        a.set_insert_marker_beat(5.0, cx);
        a.select_clip(t0, c0, cx);
        assert!(a.selection.time.is_none());
        assert!((a.effective_insert_marker_beat() - 5.0).abs() < 1e-6);

        a.toggle_loop(cx);
        assert!(a.project.loop_enabled);
        assert!((a.project.loop_start_beat - 2.0).abs() < 1e-6);
        assert!((a.project.loop_length_beats - 8.0).abs() < 1e-6);

        // 2. Multi-track timespan [4.0..8.0] across t0..=t1 + Cmd+E splits BOTH tracks' clips
        //    at 4.0 and 8.0 and selects both middle portions.
        a.selection.time = Some(TimeSelection::range(t0, t1, 4.0, 8.0));
        a.split_at_selection(cx);

        let t0_clips = &a.project.track(t0).unwrap().clips;
        let t1_clips = &a.project.track(t1).unwrap().clips;
        assert_eq!(t0_clips.len(), 3, "t0 clip [2..10] should split into [2..4], [4..8], [8..10]");
        assert_eq!(t1_clips.len(), 3, "t1 clip [0..12] should split into [0..4], [4..8], [8..12]");
        assert_eq!(a.project.selected_clips.len(), 2, "both split middle portions should be selected");
        for &(tid, cid) in &a.project.selected_clips {
            let clip = a.project.clip(tid, cid).unwrap();
            assert!((clip.start_beat - 4.0).abs() < 1e-6);
            assert!((clip.length_beats - 4.0).abs() < 1e-6);
        }
    });
}

/// Moving, copying and deleting selected clips works without a time selection.
#[gpui_kit::test]
fn selected_clips_are_edited_without_a_time_selection(cx: &mut TestAppContext) {
    use daw_core::{
        AutomationLane, AutomationTarget, AutomationValueKind, ClipKind, MidiClip, MixerParam,
    };

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        let track = a.project.add_track(TrackKind::Midi, None);
        let mut add = |start| {
            let kind = ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default()));
            a.project.add_clip(track, "Clip", start, 4.0, kind).unwrap()
        };
        let (first, second) = (add(0.0), add(4.0));
        a.active_panel = ActivePanel::Arrangement;
        a.set_insert_marker_beat(16.0, cx);
        a.select_clip(track, first, cx);
        a.select_clip_with_shift(track, second, true, cx);
        assert_eq!(a.project.selected_clips.len(), 2);
        assert!(a.selection.time.is_none());
        assert_eq!(a.selected_span(), Some((0.0, 8.0)));

        // Copies go to the Insert Marker.
        a.copy_selection(cx);
        a.paste_selection(cx);
        let starts = |a: &DawApp<_>| -> Vec<f64> {
            a.project.track(track).unwrap().clips.iter().map(|c| c.start_beat).collect()
        };
        assert_eq!(starts(a), [0.0, 4.0, 16.0, 20.0]);

        // Deleting a clip takes the automation under it along, and nothing else.
        let target = AutomationTarget::Mixer(MixerParam::Volume);
        let mut lane = AutomationLane::new(target, "Volume", AutomationValueKind::Continuous, 0.5);
        lane.insert_point(2.0, 0.5);
        lane.insert_point(10.0, 0.5);
        a.project.add_automation_lane(track, lane);
        let points = |a: &DawApp<_>| -> Vec<f64> {
            let lane = a.project.track(track).unwrap().automation_lane(target).unwrap();
            lane.points.iter().map(|p| p.beat).collect()
        };
        a.select_clip(track, first, cx);
        a.delete_selection(cx);
        assert_eq!(starts(a), [4.0, 16.0, 20.0]);
        assert!(!points(a).contains(&2.0) && points(a).contains(&10.0));
    });
}

#[test]
fn resize_midi_note_start_keeps_end_pinned_and_respects_bounds() {
    use super::resize_midi_note_start;

    // Extend left: [1.0, 2.0] dragged -0.5 -> [0.5, 2.0]
    let (s, d) = resize_midi_note_start(1.0, 1.0, -0.5, 0.25, 0.25);
    assert!((s - 0.5).abs() < 1e-6);
    assert!((d - 1.5).abs() < 1e-6);

    // Extend left past 0.0: clamps start to 0.0, end stays 2.0
    let (s, d) = resize_midi_note_start(1.0, 1.0, -3.0, 0.25, 0.25);
    assert!((s - 0.0).abs() < 1e-6);
    assert!((d - 2.0).abs() < 1e-6);

    // Shrink right past end: clamps duration to min_len, end stays 2.0
    let (s, d) = resize_midi_note_start(1.0, 1.0, 2.0, 0.25, 0.25);
    assert!((s - 1.75).abs() < 1e-6);
    assert!((d - 0.25).abs() < 1e-6);

    // Already shorter than min_len: dragging right must not jump left
    let (s, d) = resize_midi_note_start(1.0, 0.125, 0.25, 0.25, 0.25);
    assert!((s - 1.0).abs() < 1e-6);
    assert!((d - 0.125).abs() < 1e-6);
}

#[gpui_kit::test]
fn resize_midi_notes_from_start_and_end_works_in_both_modes(cx: &mut TestAppContext) {
    use super::MidiNoteResizeEdge;
    use daw_core::{ClipKind, MidiClip, MidiNote};
    use daw_ui::{FixedGrid, GridMode, GridSettings};
    use gpui_kit::{Modifiers, MouseButton, MouseMoveEvent, point};

    let (_handle, app) = open_test_daw(cx);

    app.update(cx, |a, cx| {
        a.project.tracks.clear();
        let t0 = a.project.add_track(TrackKind::Midi, Some("Track 1".into()));
        let c0 = a
            .project
            .add_clip(
                t0,
                "MIDI",
                0.0,
                8.0,
                ClipKind::Midi(MidiClip::new(vec![
                    MidiNote {
                        pitch: 60,
                        start_beat: 1.0,
                        duration_beats: 1.0,
                        velocity: 100,
                        ..Default::default()
                    },
                    MidiNote {
                        pitch: 64,
                        start_beat: 0.25,
                        duration_beats: 0.75,
                        velocity: 100,
                        ..Default::default()
                    },
                ])),
            )
            .unwrap();

        a.detail.view.px_per_beat = 64.0;
        a.detail.grid = GridSettings {
            snap: true,
            mode: GridMode::Fixed(FixedGrid::Sixteenth),
        };

        let make_move = |x: f32| MouseMoveEvent {
            position: point(px(x), px(100.0)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        };

        // 1. Resize note 0 from the beginning with draw_mode = false.
        let key = NoteKey { track_id: t0, clip_id: c0, index: 0 };
        a.piano_roll_draw_mode = false;
        a.selection.notes = note_keys(t0, c0, [0]);
        a.press_midi_note(key, Some(MidiNoteResizeEdge::Start), point(px(100.0), px(100.0)), false, cx);
        // Drag left by 32px = -0.5 beats -> start 0.5, duration 1.5 (end pinned at 2.0)
        a.handle_mouse_move(&make_move(68.0), cx);
        a.handle_mouse_up(cx);
        if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
            assert!((m.notes[0].start_beat - 0.5).abs() < 1e-6);
            assert!((m.notes[0].duration_beats - 1.5).abs() < 1e-6);
        } else {
            panic!("expected midi clip");
        }

        // 2. Multi-note resize from the beginning with draw_mode = true.
        a.piano_roll_draw_mode = true;
        a.selection.notes = note_keys(t0, c0, 0..2);
        a.press_midi_note(key, Some(MidiNoteResizeEdge::Start), point(px(100.0), px(100.0)), false, cx);
        // Drag left by 32px = -0.5 beats:
        // note 0: [0.5, 2.0] -> [0.0, 2.0] (dur 2.0)
        // note 1: [0.25, 1.0] -> clamped to [0.0, 1.0] (dur 1.0)
        a.handle_mouse_move(&make_move(68.0), cx);
        a.handle_mouse_up(cx);
        if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
            assert!((m.notes[0].start_beat - 0.0).abs() < 1e-6);
            assert!((m.notes[0].duration_beats - 2.0).abs() < 1e-6);
            assert!((m.notes[1].start_beat - 0.0).abs() < 1e-6);
            assert!((m.notes[1].duration_beats - 1.0).abs() < 1e-6);
        } else {
            panic!("expected midi clip");
        }

        // 3. Resize note 0 from the end with draw_mode = true.
        a.selection.notes = note_keys(t0, c0, [0]);
        a.press_midi_note(key, Some(MidiNoteResizeEdge::End), point(px(100.0), px(100.0)), false, cx);
        // Drag right by 64px = +1.0 beat -> start stays 0.0, duration 3.0
        a.handle_mouse_move(&make_move(164.0), cx);
        a.handle_mouse_up(cx);
        if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
            assert!((m.notes[0].start_beat - 0.0).abs() < 1e-6);
            assert!((m.notes[0].duration_beats - 3.0).abs() < 1e-6);
        } else {
            panic!("expected midi clip");
        }
    });
}

#[gpui_kit::test]
fn midi_velocity_and_probability_ramp_randomize_and_reset(cx: &mut gpui_kit::TestAppContext) {
    use super::MidiLaneKind;
    use daw_core::{ClipKind, MidiClip, MidiNote, TrackKind};

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        a.project.tracks.clear();
        let t0 = a.project.add_track(TrackKind::Midi, Some("Track 1".into()));
        let c0 = a
            .project
            .add_clip(
                t0,
                "Expr",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip::new(vec![
                    MidiNote::new(60, 100, 0.0, 0.5),
                    MidiNote::new(64, 100, 1.0, 0.5),
                    MidiNote::new(67, 100, 2.0, 0.5),
                ])),
            )
            .unwrap();
        a.detail.view.px_per_beat = 64.0;
        a.detail.view.scroll_x = 0.0;
        a.midi_lanes.velocity.bounds.set(Bounds::new(
            gpui_kit::point(px(0.0), px(0.0)),
            size(px(400.0), px(76.0)),
        ));
        a.midi_lanes.probability.bounds.set(Bounds::new(
            gpui_kit::point(px(0.0), px(0.0)),
            size(px(400.0), px(76.0)),
        ));

        // Linear ramp across beats [0.0..2.0] (x = [0..128]) from norm 0.0 -> 1.0
        a.snapshot_all_notes_for_drag(t0, c0);
        assert!(a.apply_midi_lane_ramp(
            t0,
            c0,
            MidiLaneKind::Velocity,
            px(0.0),
            0.0,
            px(128.0),
            1.0
        ));
        if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
            assert_eq!(m.notes[0].velocity, 1);
            assert!((m.notes[1].velocity as i32 - 64).abs() <= 1);
            assert_eq!(m.notes[2].velocity, 127);
        }

        // Reset note 0 velocity to default (100)
        a.reset_midi_lane_note(t0, c0, MidiLaneKind::Velocity, 0, cx);
        if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
            assert_eq!(m.notes[0].velocity, 100);
        }

        // Randomize probability only for selected note 1
        a.selection.notes = note_keys(t0, c0, [1]);
        a.midi_lanes.probability_amount = 0.5;
        a.randomize_midi_lane(t0, c0, MidiLaneKind::Probability, cx);
        if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
            assert_eq!(m.notes[0].probability, 1.0);
            assert!((0.0..=1.0).contains(&m.notes[1].probability));
            assert_eq!(m.notes[2].probability, 1.0);
        }
    });
}

#[gpui_kit::test]
fn mixer_device_slots_visibility_and_direct_actions(cx: &mut gpui_kit::TestAppContext) {
    use daw_core::{PluginDescriptor, PluginFormat, PluginKind, TrackKind};

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        a.project.tracks.clear();
        let t0 = a.project.add_track(TrackKind::Audio, Some("Drums".into()));
        let t1 = a.project.add_track(TrackKind::Midi, Some("Synth".into()));
        a.project.select_track(t0);

        // With no devices, mixer device slots stay collapsed.
        assert_eq!(a.max_track_devices(), 0);
        assert!(!a.mixer_devices_visible());
        a.mixer.show_io = false;
        assert_eq!(a.mixer_strip_w(false), daw_ui::theme().mixer.strip_w);
        assert_eq!(a.mixer_strip_step_w(), daw_ui::theme().mixer.strip_w + 1.0);

        // Adding a device on an unselected track surfaces device slots and widens strips.
        let desc = PluginDescriptor {
            id: "test.clipper".into(),
            name: "Clipper".into(),
            vendor: "Test".into(),
            format: PluginFormat::Clap,
            kind: PluginKind::Effect,
            uri: "test://clipper".into(),
        };
        let dev_id = a.project.add_device(t1, desc, None).expect("add device slot");
        assert_eq!(a.max_track_devices(), 1);
        assert!(a.mixer_devices_visible());
        assert_eq!(a.mixer_strip_w(false), daw_ui::theme().mixer.strip_io_w);
        assert_eq!(a.mixer_strip_step_w(), daw_ui::theme().mixer.strip_io_w + 1.0);

        assert!(!a.project.track(t1).unwrap().devices[0].bypassed);

        // Toggling bypass and opening editor on t1 leaves selected_track on t0.
        a.toggle_device_bypass(t1, dev_id, cx);
        assert!(a.project.track(t1).unwrap().devices[0].bypassed);
        assert_eq!(a.project.selected_track, t0);

        a.open_device_editor(t1, dev_id, cx);
        assert_eq!(a.project.selected_track, t0);

        // Hiding mixer device slots via the toggle collapses strip width when I-O is off.
        a.toggle_mixer_devices(cx);
        assert!(!a.mixer.show_devices);
        assert!(!a.mixer_devices_visible());
        assert_eq!(a.mixer_strip_w(false), daw_ui::theme().mixer.strip_w);
    });
}

#[gpui_kit::test]
fn command_palette_smart_prioritization_and_plugin_ordering(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::ui::command_palette::{PaletteCommand, build_palette_model};
    use daw_core::{MidiNote, PluginDescriptor, PluginFormat, PluginKind, TrackKind};

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, _cx| {
        a.project.tracks.clear();
        let audio_id = a.project.add_track(TrackKind::Audio, Some("Vocals".into()));
        let midi_id = a.project.add_track(TrackKind::Midi, Some("Lead".into()));

        let fx_desc = PluginDescriptor {
            id: "fx.alpha".into(),
            name: "Alpha EQ".into(),
            vendor: "Acme".into(),
            format: PluginFormat::Vst3,
            kind: PluginKind::Effect,
            uri: "test://alpha-eq".into(),
        };
        let inst_desc = PluginDescriptor {
            id: "inst.zebra".into(),
            name: "Zebra Synth".into(),
            vendor: "Acme".into(),
            format: PluginFormat::Clap,
            kind: PluginKind::Instrument,
            uri: "test://zebra".into(),
        };
        a.scanned_plugins = Arc::from([fx_desc.clone(), inst_desc.clone()]);

        // 1. MIDI track without an instrument: Instruments rank ahead of Effects
        a.project.select_track(midi_id);
        a.project.selected_clip = None;
        a.project.selected_clips.clear();
        a.active_panel = ActivePanel::Arrangement;
        let model = build_palette_model(a);
        assert_eq!(model.groups[0].heading().unwrap().as_ref(), "Track — Lead");
        let plugin_cmds: Vec<&PluginDescriptor> = model
            .commands
            .iter()
            .flatten()
            .filter_map(|c| match c {
                PaletteCommand::InsertPlugin(_, d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(plugin_cmds.len(), 2);
        assert_eq!(plugin_cmds[0].kind, PluginKind::Instrument);
        assert_eq!(plugin_cmds[1].kind, PluginKind::Effect);

        // 2. Audio track: only audio effects are offered
        a.project.select_track(audio_id);
        let model = build_palette_model(a);
        assert_eq!(
            model.groups[0].heading().unwrap().as_ref(),
            "Track — Vocals"
        );
        let plugin_cmds: Vec<&PluginDescriptor> = model
            .commands
            .iter()
            .flatten()
            .filter_map(|c| match c {
                PaletteCommand::InsertPlugin(_, d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(plugin_cmds, [&fx_desc]);

        // 3. MIDI Clip in Piano Roll with selected notes: Piano Roll group promoted to #1
        a.project.select_track(midi_id);
        let notes = vec![MidiNote {
            pitch: 60,
            velocity: 100,
            start_beat: 0.0,
            duration_beats: 1.0,
            ..Default::default()
        }];
        let clip_id = a
            .project
            .add_clip(
                midi_id,
                "Hook",
                0.0,
                4.0,
                ClipKind::Midi(MidiClip {
                    notes: SharedNotes::from(notes),
                    offset_beats: 0.0,
                }),
            )
            .expect("add midi clip");
        a.project.selected_clip = Some((midi_id, clip_id));
        a.project.selected_clips.insert((midi_id, clip_id));
        a.active_panel = ActivePanel::ClipDetail;
        a.selection.notes = note_keys(midi_id, clip_id, [0]);

        let model = build_palette_model(a);
        assert!(
            model.groups[0]
                .heading()
                .unwrap()
                .as_ref()
                .starts_with("Piano Roll")
        );
        assert!(
            model.commands[0]
                .iter()
                .any(|c| matches!(c, PaletteCommand::TransposeNotes(12)))
        );

        // 4. Master track selected: non-deletable/non-soloable commands omitted
        a.project.select_track(Project::MASTER_ID);
        a.project.selected_clip = None;
        a.project.selected_clips.clear();
        a.active_panel = ActivePanel::Arrangement;
        let model = build_palette_model(a);
        assert!(
            !model
                .commands
                .iter()
                .flatten()
                .any(|c| matches!(c, PaletteCommand::DeleteTrack(_) | PaletteCommand::ToggleSolo(_)))
        );
    });
}

#[gpui_kit::test]
fn command_palette_open_close_occlusion_and_execution(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::command_palette::{PaletteCommand, execute_palette_command};
    use daw_core::TrackKind;

    let (handle, app) = open_test_daw(cx);
    handle
        .update(cx, |_, window, cx| {
            app.update(cx, |a, cx| {
                a.project.tracks.clear();
                let t0 = a.project.add_track(TrackKind::Midi, Some("Keys".into()));
                a.project.select_track(t0);

                assert!(!a.palette.open);
                a.update_overlay_layout_state();
                assert!(!a.overlay_layout.borrow().occluded);

                // Toggle open occludes LiveOverlay
                a.toggle_command_palette(cx);
                assert!(a.palette.open);
                a.update_overlay_layout_state();
                assert!(a.overlay_layout.borrow().occluded);

                // Execute Mute Track and Add Audio Track via palette executor
                execute_palette_command(a, PaletteCommand::ToggleMute(t0), window, cx);
                assert!(a.project.track(t0).unwrap().muted);
                execute_palette_command(a, PaletteCommand::ToggleMpe(t0), window, cx);
                assert!(a.project.track(t0).unwrap().routing.mpe);
                a.undo(cx);
                assert!(!a.project.track(t0).unwrap().routing.mpe);
                a.redo(cx);
                assert!(a.project.track(t0).unwrap().routing.mpe);

                let before_tracks = a.project.tracks.len();
                execute_palette_command(
                    a,
                    PaletteCommand::AddTrack(TrackKind::Audio),
                    window,
                    cx,
                );
                assert_eq!(a.project.tracks.len(), before_tracks + 1);

                // Close palette clears occlusion
                a.close_command_palette_with_window(window, cx);
                assert!(!a.palette.open);
                a.update_overlay_layout_state();
                assert!(!a.overlay_layout.borrow().occluded);
            });
        })
        .expect("window update");
}

#[gpui_kit::test]
fn command_palette_focus_selection_escape_and_modal_transitions(
    cx: &mut gpui_kit::TestAppContext,
) {
    use super::{PendingUnsavedAction, TransportEditField};

    let (handle, app) = open_test_daw(cx);
    let mut visual_cx = gpui_kit::VisualTestContext::from_window(handle.into(), cx);

    // 1. Opening palette while editing transport commits transport without stealing focus,
    //    and selects the first command immediately.
    visual_cx.update(|window, cx| {
        app.update(cx, |a, cx| {
            a.begin_edit_transport(TransportEditField::Bpm, window, cx);
            assert!(a.editing_transport.is_some());
            a.open_command_palette(cx);
            assert!(a.editing_transport.is_none());
            assert!(a.palette.open);
        });
    });
    visual_cx.run_until_parked();

    visual_cx.read(|cx| {
        let a = app.read(cx);
        assert!(a.palette.open);
        assert!(
            a.palette.state.read(cx).selected_index().is_some(),
            "first command should be selected on open"
        );
    });

    // 2. Pressing Escape closes the palette without clearing an active time selection.
    visual_cx.update(|_window, cx| {
        app.update(cx, |a, cx| {
            a.selection.time = Some(TimeSelection::point(a.project.selected_track, 4.0));
            cx.notify();
        });
    });
    visual_cx.run_until_parked();
    visual_cx.simulate_keystrokes("escape");
    visual_cx.run_until_parked();

    visual_cx.read(|cx| {
        let a = app.read(cx);
        assert!(
            !a.palette.open,
            "Escape should close the command palette"
        );
        assert!(
            a.selection.time.is_some(),
            "Escape closing the palette must not clear the active time selection"
        );
    });

    // 3. Triggering Unsaved Changes modals while palette is open closes the palette
    //    and schedules focus restoration.
    visual_cx.update(|_window, cx| {
        app.update(cx, |a, cx| {
            a.add_track(daw_core::TrackKind::Audio, cx);
            assert!(a.history.is_dirty());

            a.open_command_palette(cx);
            assert!(a.palette.open);
            a.request_new_project(cx);
            assert!(!a.palette.open);
            assert!(a.restore_focus_pending);
            assert_eq!(
                a.pending_unsaved_action,
                Some(PendingUnsavedAction::NewProject)
            );

            a.cancel_pending_unsaved_action(cx);
            a.open_command_palette(cx);
            assert!(a.palette.open);
            a.request_quit(cx);
            assert!(!a.palette.open);
            assert!(a.restore_focus_pending);
            assert_eq!(a.pending_unsaved_action, Some(PendingUnsavedAction::Quit));
        });
    });
}

#[gpui_kit::test]
fn warp_markers_snap_drag_isolation_and_shift_slide(cx: &mut gpui_kit::TestAppContext) {
    use daw_core::{AudioBuffer, AudioClip, ClipKind, TrackKind};
    use daw_ui::{FixedGrid, GridMode, GridSettings};
    use gpui_kit::Modifiers;

    // Warped clips are rendered on a thread of their own, which wakes the app.
    cx.executor().allow_parking();
    let (handle, app) = open_test_daw(cx);
    let mut visual_cx = gpui_kit::VisualTestContext::from_window(handle.into(), cx);

    let primary_mod = || {
        #[cfg(target_os = "macos")]
        {
            Modifiers {
                platform: true,
                ..Default::default()
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Modifiers {
                control: true,
                ..Default::default()
            }
        }
    };

    visual_cx.update(|_window, cx| {
        app.update(cx, |a, cx| {
            a.project.bpm = 120.0;
            // 4.0 seconds = 8.0 beats at 120 BPM.
            let tid = a.project.add_track(TrackKind::Audio, Some("Audio".into()));
            let src = Arc::new(AudioBuffer::from_stereo(
                48_000,
                vec![0.5; 48_000 * 4],
                vec![0.5; 48_000 * 4],
            ));
            let cid = a
                .project
                .add_clip(
                    tid,
                    "Loop",
                    0.0,
                    8.0,
                    ClipKind::Audio(AudioClip::new(src, "loop.wav".into(), None)),
                )
                .unwrap();
            a.select_clip(tid, cid, cx);
            a.detail.view.px_per_beat = 100.0;
            a.detail.grid = GridSettings {
                mode: GridMode::Fixed(FixedGrid::Quarter),
                snap: true,
            };

            // 1. Enabling Warp creates Ableton's default Start (0.0s -> 0.0b) & End (4.0s -> 8.0b) markers.
            a.toggle_audio_clip_warp(tid, cid, cx);
            {
                let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                    panic!("audio");
                };
                assert!(audio.warp.enabled);
                assert_eq!(audio.warp.markers.len(), 2);
                assert!((audio.warp.markers[0].source_sec - 0.0).abs() < 1e-9);
                assert!((audio.warp.markers[0].beat - 0.0).abs() < 1e-9);
                assert!((audio.warp.markers[1].source_sec - 4.0).abs() < 1e-9);
                assert!((audio.warp.markers[1].beat - 8.0).abs() < 1e-9);
            }

            // 2. Snap ON + no modifier -> snaps to 1.0 beat grid; Snap ON + Cmd/Ctrl -> free.
            a.update_snap_bypass(&Modifiers::default());
            let snap = a.detail_snap_beats();
            assert!((snap - 1.0).abs() < 1e-9);
            let raw_beat = 2.37;
            let snapped_beat = daw_ui::snap_to_grid(raw_beat, snap);
            a.insert_audio_warp_marker(tid, cid, snapped_beat, raw_beat, cx);

            // Cmd/Ctrl inverts snap (ON -> OFF), placing at exact raw beat 4.37.
            a.update_snap_bypass(&primary_mod());
            assert_eq!(a.detail_snap_beats(), 0.0);
            a.insert_audio_warp_marker(tid, cid, 4.37, 4.37, cx);

            // Snap OFF + Cmd/Ctrl inverts snap (OFF -> ON), placing at snapped beat 6.0.
            a.detail.grid.snap = false;
            a.update_snap_bypass(&primary_mod());
            let snap_inv = a.detail_snap_beats();
            assert!((snap_inv - 1.0).abs() < 1e-9);
            let snapped_6 = daw_ui::snap_to_grid(5.82, snap_inv);
            a.insert_audio_warp_marker(tid, cid, snapped_6, 5.82, cx);
            a.detail.grid.snap = true;
            a.update_snap_bypass(&Modifiers::default());

            // Markers are now: [Start(0.0), M1(2.0), M2(4.37), M3(6.0), End(8.0)].
            {
                let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                    panic!("audio");
                };
                assert_eq!(audio.warp.markers.len(), 5);
                assert!((audio.warp.markers[0].beat - 0.0).abs() < 1e-6);
                assert!((audio.warp.markers[1].beat - 2.0).abs() < 1e-6);
                assert!((audio.warp.markers[2].beat - 4.37).abs() < 1e-6);
                assert!((audio.warp.markers[3].beat - 6.0).abs() < 1e-6);
                assert!((audio.warp.markers[4].beat - 8.0).abs() < 1e-6);
            }

            // 3. Drag middle marker (idx 2, between 2.0 and 6.0) with grid snap ON:
            //    +80 px = +0.80 beats from 4.37 -> raw 5.17 -> snaps to 5.0.
            //    Outer segments, clip start/end, and clip region MUST remain 100% locked!
            a.start_drag_warp_marker(tid, cid, 2, px(500.0), false, cx);
            a.update_drag_warp_marker(tid, cid, 2, px(500.0), 4.37, false, px(580.0), cx);
            {
                let clip = a.project.clip(tid, cid).unwrap();
                let ClipKind::Audio(audio) = &clip.kind else {
                    panic!("audio");
                };
                let map = audio.warp_map();
                assert!((audio.warp.markers[2].beat - 5.0).abs() < 1e-6);
                assert!((audio.warp.markers[1].beat - 2.0).abs() < 1e-6);
                assert!((audio.warp.markers[3].beat - 6.0).abs() < 1e-6);
                assert!((map.start_beat() - 0.0).abs() < 1e-6);
                assert!((map.end_beat() - 8.0).abs() < 1e-6);
                assert!((audio.offset_beats - 0.0).abs() < 1e-6);
                assert!((clip.loop_length_beats - 8.0).abs() < 1e-6);
            }

            // 4. Mid-drag Cmd/Ctrl bypasses snap -> exact unsnapped 5.17 beats.
            a.update_snap_bypass(&primary_mod());
            a.update_drag_warp_marker(tid, cid, 2, px(500.0), 4.37, false, px(580.0), cx);
            {
                let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                    panic!("audio");
                };
                assert!((audio.warp.markers[2].beat - 5.17).abs() < 1e-6);
            }

            // 5. Dragging into neighbor marker (6.0) with snap ON stops cleanly on grid 5.0
            //    instead of crushing the segment to 5.999.
            a.update_snap_bypass(&Modifiers::default());
            a.update_drag_warp_marker(tid, cid, 2, px(500.0), 4.37, false, px(750.0), cx);
            {
                let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                    panic!("audio");
                };
                assert!((audio.warp.markers[2].beat - 5.0).abs() < 1e-6);
            }
            a.handle_mouse_up(cx);

            // 6. Dragging M1 (idx 1 at 2.0) left compresses [Start, M1] instead of pushing audio before 0.0.
            a.start_drag_warp_marker(tid, cid, 1, px(200.0), false, cx);
            a.update_drag_warp_marker(tid, cid, 1, px(200.0), 2.0, false, px(100.0), cx);
            {
                let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                    panic!("audio");
                };
                let map = audio.warp_map();
                assert!((audio.warp.markers[1].beat - 1.0).abs() < 1e-6);
                assert!((map.start_beat() - 0.0).abs() < 1e-6);
                assert!((map.end_beat() - 8.0).abs() < 1e-6);
            }
            a.handle_mouse_up(cx);

            // 7. After deleting the End marker (idx 4), dragging the new last marker (idx 3 at 6.0)
            //    stretches ONLY [idx 2 -> idx 3]; trailing audio stays unstretched at 120 BPM.
            a.delete_audio_warp_marker(tid, cid, 4, cx);
            a.start_drag_warp_marker(tid, cid, 3, px(600.0), false, cx);
            a.update_drag_warp_marker(tid, cid, 3, px(600.0), 6.0, false, px(700.0), cx);
            {
                let clip = a.project.clip(tid, cid).unwrap();
                let ClipKind::Audio(audio) = &clip.kind else {
                    panic!("audio");
                };
                let map = audio.warp_map();
                assert!((audio.warp.markers[3].beat - 7.0).abs() < 1e-6);
                assert!((audio.warp.seg_bpm - 120.0).abs() < 1e-6);
                assert!((map.end_beat() - 9.0).abs() < 1e-6);
                assert!((audio.offset_beats - 0.0).abs() < 1e-6);
                assert!((clip.loop_length_beats - 8.0).abs() < 1e-6);
            }
            a.handle_mouse_up(cx);

            // 8. Shift+Drag right pulls earlier audio rightward under the fixed marker beat.
            let before_src = match &a.project.clip(tid, cid).unwrap().kind {
                ClipKind::Audio(audio) => audio.warp.markers[1].source_sec,
                _ => unreachable!(),
            };
            a.start_drag_warp_marker(tid, cid, 1, px(100.0), true, cx);
            a.update_drag_warp_marker(tid, cid, 1, px(100.0), 1.0, true, px(150.0), cx);
            {
                let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                    panic!("audio");
                };
                assert!((audio.warp.markers[1].beat - 1.0).abs() < 1e-6);
                assert!(
                    audio.warp.markers[1].source_sec < before_src,
                    "Shift+dragging right should pull earlier audio under the fixed beat"
                );
            }
            a.handle_mouse_up(cx);

            // 9. Deleting down to 1 marker stops at 1 (cannot delete the last remaining marker),
            //    and dragging that sole marker translates rigidly without touching the Clip Region.
            while let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind {
                if audio.warp.markers.len() <= 1 {
                    break;
                }
                a.delete_audio_warp_marker(tid, cid, audio.warp.markers.len() - 1, cx);
            }
            a.delete_audio_warp_marker(tid, cid, 0, cx);
            {
                let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                    panic!("audio");
                };
                assert_eq!(audio.warp.markers.len(), 1, "last remaining marker cannot be deleted");
            }
            a.start_drag_warp_marker(tid, cid, 0, px(0.0), false, cx);
            a.update_drag_warp_marker(tid, cid, 0, px(0.0), 0.0, false, px(100.0), cx);
            {
                let clip = a.project.clip(tid, cid).unwrap();
                let ClipKind::Audio(audio) = &clip.kind else {
                    panic!("audio");
                };
                assert!((audio.warp.markers[0].beat - 1.0).abs() < 1e-6);
                assert!((audio.offset_beats - 0.0).abs() < 1e-6);
                assert!((clip.loop_length_beats - 8.0).abs() < 1e-6);
                assert!((audio.playback_offset_secs(120.0) - (-0.5)).abs() < 1e-6);
            }
            a.handle_mouse_up(cx);
        });
    });
}

/// Track ids repeat between projects, so what is kept by id must not leak into the next one.
#[gpui_kit::test]
fn an_opened_project_looks_as_it_was_saved(cx: &mut TestAppContext) {
    let (_, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        let mut saved = Project::new_default(44_100);
        saved.tracks[0].height = Some(90.0);
        saved.master.automation_expanded = true;
        let id = saved.tracks[0].id;
        assert_eq!(a.project.tracks[0].id, id);
        a.project.tracks[0].height = Some(150.0);
        a.project.tracks[1].collapsed = true;
        a.selection.notes = note_keys(id, ClipId(1), [3]);
        let rate = a.engine_sample_rate();

        a.show_project(daw_core::LoadedProject::from(saved), None, cx);

        assert_eq!(a.project.tracks[0].height, Some(90.0));
        assert!(!a.project.tracks[1].collapsed);
        assert!(a.project.master.automation_expanded);
        assert_eq!(a.project.sample_rate, rate);
        assert!(a.selection.notes.is_empty());

        // Undo keeps the rows as the user has them now.
        a.add_track(TrackKind::Midi, cx);
        a.project.tracks[0].height = Some(120.0);
        a.undo(cx);
        assert_eq!(a.project.tracks[0].height, Some(120.0));
    });
}

#[gpui_kit::test]
fn a_routing_is_picked_from_a_menu_that_stays_in_the_window(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let track_id = app.update(cx, |a, cx| {
        a.mixer.show_io = true;
        cx.notify();
        a.project.tracks.iter().find(|t| t.kind == TrackKind::Midi).unwrap().id
    });
    let chooser = ("io-min-ch", track_id.0);
    let mut step = |act: &mut dyn FnMut(&mut gpui_kit::Window, &mut gpui_kit::App)| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        // A menu whose field is gone is only released after that frame.
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            let menu = window.try_find("popup-menu").map(|menu| menu.bounds());
            // What is drawn above GPUI would cover the menu.
            assert_eq!(app.read(cx).overlay_layout.borrow().occluded, menu.is_some());
            menu
        })
        .unwrap()
    };

    let menu = step(&mut |window, cx| window.click(chooser, cx)).expect("the menu is open");
    assert!(menu.right() < px(1360.0) && menu.bottom() < px(840.0), "{menu:?}");
    // "All Ch.", "MPE", a line, then the channels.
    step(&mut |window, cx| window.within("popup-menu").click(1usize, cx));
    step(&mut |window, cx| {
        let a = app.read(cx);
        assert!(a.project.track(track_id).unwrap().routing.mpe);
        assert_eq!(a.history.undo_label().as_deref(), Some("Turn MPE On"));
        window.click(chooser, cx);
    });
    let menu = step(&mut |window, cx| window.within("popup-menu").click(5usize, cx));
    assert!(menu.is_none());
    step(&mut |_, cx| {
        let a = app.read(cx);
        let routing = &a.project.track(track_id).unwrap().routing;
        assert_eq!(routing.midi_in_channel, MidiChannelFilter::Channel(3));
        assert!(!routing.mpe);
        assert_eq!(a.history.undo_label().as_deref(), Some("Set MIDI Input Channel"));
    });

    // It closes with Escape, with a click on its field, with an undo, and with its field.
    let mut closes = |close: &mut dyn FnMut(&mut gpui_kit::Window, &mut gpui_kit::App)| {
        assert!(step(&mut |window, cx| window.click(chooser, cx)).is_some());
        assert!(step(close).is_none());
    };
    closes(&mut |window, cx| window.press("escape", cx));
    closes(&mut |window, cx| window.click(chooser, cx));
    closes(&mut |_, cx| app.update(cx, |a, cx| a.undo(cx)));
    closes(&mut |_, cx| app.update(cx, |a, cx| a.toggle_mixer_io(cx)));
}

/// The mouse cursor, after `events`.
pub(super) fn cursor_after(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    events: impl IntoIterator<Item = gpui_kit::PlatformInput>,
) -> String {
    for event in events {
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_event(event, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    }
    let state = cx.read(|cx| cx.debug_state());
    state["windows"][0]["cursor_style"].as_str().unwrap_or("Arrow").to_string()
}

pub(super) fn move_to(position: Point<gpui_kit::Pixels>) -> gpui_kit::PlatformInput {
    gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent { position, ..Default::default() })
}

pub(super) fn press_at(position: Point<gpui_kit::Pixels>) -> gpui_kit::PlatformInput {
    gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
        position,
        button: gpui_kit::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    })
}

pub(super) fn release_at(position: Point<gpui_kit::Pixels>) -> gpui_kit::PlatformInput {
    gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
        position,
        button: gpui_kit::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    })
}

/// The middle of the time ruler, and of the BPM readout in the transport bar.
fn ruler_and_bpm(
    cx: &mut TestAppContext,
    app: &gpui_kit::Entity<DawApp<TestPluginHost>>,
    handle: gpui_kit::AnyWindowHandle,
) -> (Point<gpui_kit::Pixels>, Point<gpui_kit::Pixels>) {
    let ruler = app.read_with(cx, |a, _| a.arrangement.view.bounds.get().center());
    // Nothing else in the transport bar is dragged up and down.
    let y = px(daw_ui::theme().transport.height * 0.5);
    let bpm = (0..340)
        .map(|i| gpui_kit::point(px(i as f32 * 4.0), y))
        .find(|&at| cursor_after(cx, handle, [move_to(at)]) == "ResizeUpDown")
        .expect("the BPM readout is in the transport bar");
    (ruler, bpm)
}

#[gpui_kit::test]
fn a_drag_keeps_its_cursor_over_other_controls(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (ruler, bpm) = ruler_and_bpm(cx, &app, handle);
    assert_eq!(cursor_after(cx, handle, [move_to(ruler)]), "PointingHand");

    assert_eq!(cursor_after(cx, handle, [move_to(bpm), press_at(bpm)]), "ResizeUpDown");
    assert_eq!(cursor_after(cx, handle, [drag_to(ruler, false)]), "ResizeUpDown");
    assert_eq!(cursor_after(cx, handle, [release_at(ruler)]), "PointingHand");

    assert_eq!(cursor_after(cx, handle, [press_at(ruler), drag_to(bpm, false)]), "ResizeLeftRight");
    assert_eq!(cursor_after(cx, handle, [release_at(bpm)]), "ResizeUpDown");
}

#[gpui_kit::test]
fn controls_below_a_modal_do_not_change_the_cursor(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (_, bpm) = ruler_and_bpm(cx, &app, handle);
    let cases: [(fn(&mut DawApp<TestPluginHost>, &mut gpui_kit::Context<DawApp<TestPluginHost>>), _); 2] = [
        (|a, cx| a.open_settings(cx), "settings"),
        (|a, cx| a.open_command_palette(cx), "command palette"),
    ];
    for (open, name) in cases {
        app.update(cx, open);
        cx.run_until_parked();
        assert_eq!(cursor_after(cx, handle, [move_to(bpm)]), "Arrow", "{name}");
        // Beside the dialog, which closes it.
        cursor_after(cx, handle, [press_at(bpm), release_at(bpm)]);
        app.read_with(cx, |a, _| assert!(!a.settings_window.open && !a.palette.open, "{name}"));
        assert_eq!(cursor_after(cx, handle, [move_to(bpm)]), "ResizeUpDown", "{name}");
    }
}

/// macOS runs the menu item of a shortcut that the window leaves alone and that types nothing.
#[gpui_kit::test]
fn shortcuts_leave_the_project_alone_while_typing(cx: &mut TestAppContext) {
    use super::{TrackPanel, TransportEditField};
    use gpui_kit::{App, Context, InputEvent as _, KeyDownEvent, Keystroke, Window};

    type Open = fn(&mut DawApp<TestPluginHost>, &mut Window, &mut Context<DawApp<TestPluginHost>>);
    let fields: [(&str, Open); 5] = [
        ("track in the Arrangement", |a, window, cx| {
            a.begin_rename_track(a.project.tracks[0].id, TrackPanel::Arrangement, window, cx);
        }),
        ("track in the Mixer", |a, window, cx| {
            a.begin_rename_track(a.project.tracks[0].id, TrackPanel::Mixer, window, cx);
        }),
        ("tempo", |a, window, cx| a.begin_edit_transport(TransportEditField::Bpm, window, cx)),
        ("browser", |a, _, cx| a.search_browser(cx)),
        ("command palette", |a, _, cx| a.open_command_palette(cx)),
    ];
    let key_down = |keystroke: Keystroke| {
        KeyDownEvent { keystroke, is_held: false, prefer_character_input: false }.to_platform_input()
    };
    let (handle, app) = open_test_daw_sized(size(px(1360.0), px(1500.0)), cx);
    let shortcuts: Vec<Keystroke> = cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let ours = keymap.bindings().filter(|b| b.action().name().starts_with("daw::"));
        let off = ours.filter(|b| b.predicate().is_some());
        off.map(|b| b.keystrokes()[0].inner().clone().with_simulated_ime()).collect()
    });
    assert!(shortcuts.len() > 20);

    for (name, open) in fields {
        let mut in_field = |act: &mut dyn FnMut(&mut Window, &mut App)| {
            cx.update_window(handle, |_, window, cx| {
                app.update(cx, |a, cx| open(a, window, cx));
            })
            .unwrap();
            for _ in 0..2 {
                cx.run_until_parked();
                cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
            }
            cx.update_window(handle, |_, window, cx| act(window, cx)).unwrap();
            cx.run_until_parked();
        };
        for key in &shortcuts {
            in_field(&mut |window, cx| {
                assert!(window.context_stack().iter().any(|c| c.contains("Input")), "{name}");
                // Also with nothing selected, which leaves Copy without anything to do.
                for _ in 0..2 {
                    let is_left = window.dispatch_event(key_down(key.clone()), cx).propagate;
                    assert_eq!(is_left, key.key_char.is_some(), "{name}: {key:?}");
                    window.dispatch_event(key_down(Keystroke::parse("end").unwrap()), cx);
                }
            });
        }
        // On macOS, Option types other characters.
        in_field(&mut |window, cx| {
            let key = Keystroke { key_char: Some("ü".into()), ..Keystroke::parse("alt-u").unwrap() };
            assert!(window.dispatch_event(key_down(key), cx).propagate, "{name}");
        });

        let mut cut = None;
        in_field(&mut |window, cx| {
            for key in ["secondary-a", "n", "h", "n", "secondary-a", "secondary-x"] {
                window.press(key, cx);
            }
            cut = cx.read_from_clipboard().and_then(|item| item.text());
        });
        assert_eq!(cut.as_deref(), Some("nhn"), "{name}");
        app.read_with(cx, |a, _| {
            assert!(!a.history.can_undo() && !a.focus_mode, "{name}");
        });
    }

    // The same keys work outside of text fields.
    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |a, cx| {
            a.close_command_palette(cx);
            window.focus(&a.focus_handle, cx);
        });
        window.render_frame(cx);
        window.press("alt-down", cx);
    })
    .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |a, _| assert!(a.history.can_undo()));
}

#[gpui_kit::test]
fn escape_closes_the_settings_opened_from_the_browser(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| a.search_browser(cx));
    cx.run_until_parked();
    cursor_after(cx, handle, [move_to(Point::default())]);
    app.update(cx, |a, cx| a.open_settings(cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    app.read_with(cx, |a, _| assert!(!a.settings_window.open));
}

#[gpui_kit::test]
fn a_marquee_selects_and_outlines_clips_and_places_the_insert_marker(cx: &mut TestAppContext) {
    use crate::ui::arrangement::collect_visible_paint_clips;

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        a.arrangement.view.px_per_beat = 40.0;
        let bounds = Bounds::new(Point::default(), size(px(800.0), px(400.0)));
        a.arrangement.view.bounds.set(bounds);
        a.arrangement.bounds.set(bounds);
        a.arrangement.grid = daw_ui::GridSettings {
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
            snap: true,
        };
        let track = a.project.tracks[0].id;
        a.add_midi_clip(track, 4.0, cx);
        let clip = a.project.tracks[0].clips[0].id;

        // Over beats 5 to 7, and then within one step of the grid.
        for (from, to, range) in [(200.0, 280.0, true), (202.0, 206.0, false)] {
            a.selection = Default::default();
            a.project.selected_clips.clear();
            a.insert_marker_beat = 0.0;
            a.apply_marquee_select_clips(from, 4.0, px(to), px(20.0));
            assert_eq!(a.selection.time.is_some_and(|s| s.is_range()), range);
            assert_eq!(a.insert_marker_beat, 5.0);
            assert_eq!(a.effective_insert_marker_beat(), 5.0);
            assert!(a.project.selected_clips.iter().eq([&(track, clip)]));
            let painted = collect_visible_paint_clips(
                &a.project.tracks[0],
                track,
                a.project.selected_clip,
                &a.project.selected_clips,
                a.selection.time.map(|s| (s.start(), s.end())),
                None,
                40.0,
                0.0,
                800.0,
                true,
            );
            // What commands apply to: that part of the clip, or all of it.
            let length = a.project.tracks[0].clips[0].length_beats;
            assert_eq!(painted[0].outline, Some(if range { (1.0, 3.0) } else { (0.0, length) }));
        }
    });
}

#[gpui_kit::test]
fn undo_selects_all_clips_again(cx: &mut TestAppContext) {
    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        let track = a.project.tracks[0].id;
        a.add_midi_clip(track, 0.0, cx);
        a.add_midi_clip(track, 32.0, cx);
        a.add_midi_clip(track, 64.0, cx);
        let ids: Vec<_> = a.project.tracks[0].clips.iter().map(|c| (track, c.id)).collect();
        let starts = |a: &DawApp<TestPluginHost>| {
            a.project.tracks[0].clips.iter().map(|c| c.start_beat).collect::<Vec<_>>()
        };
        let both = std::collections::BTreeSet::from([ids[0], ids[1]]);

        a.select_clip(track, ids[0].1, cx);
        a.select_clip_with_shift(track, ids[1].1, true, cx);
        a.nudge_selected_clips(1, cx);
        assert_ne!(starts(a), [0.0, 32.0, 64.0]);

        // Whatever is selected by then.
        a.select_clip(track, ids[2].1, cx);
        a.undo(cx);
        assert_eq!(starts(a), [0.0, 32.0, 64.0]);
        assert_eq!(a.project.selected_clips, both);
        a.redo(cx);
        assert_eq!(a.project.selected_clips, both);
        a.undo(cx);

        a.delete_selected_clips(cx);
        assert!(a.project.selected_clips.is_empty());
        a.undo(cx);
        assert_eq!(a.project.selected_clips, both);
    });
}

/// With the mouse, as undo steps of drags are recorded in another way.
#[gpui_kit::test]
fn undoing_a_drag_keeps_all_clips_selected(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let both = app.update(cx, |a, cx| {
        let track = a.project.tracks[0].id;
        a.add_midi_clip(track, 0.0, cx);
        a.add_midi_clip(track, 16.0, cx);
        let ids = a.project.tracks[0].clips.iter().map(|c| (track, c.id));
        a.project.selected_clips = ids.collect();
        a.arrangement.view.px_per_beat = 20.0;
        a.arrangement.view.scroll_x = 0.0;
        a.project.selected_clips.clone()
    });
    cx.run_until_parked();
    cursor_after(cx, handle, [move_to(Point::default())]);
    let title = app.read_with(cx, |a, _| {
        let tracks = a.arrangement.bounds.get().origin.y;
        gpui_kit::point(a.arrangement.view.bounds.get().origin.x + px(40.0), tracks + px(8.0))
    });
    let to = title + gpui_kit::point(px(80.0), px(0.0));
    cursor_after(cx, handle, [move_to(title), press_at(title), drag_to(to, false), release_at(to)]);
    app.update(cx, |a, cx| {
        let start = |a: &DawApp<TestPluginHost>| a.project.tracks[0].clips[0].start_beat;
        assert_eq!(start(a), 4.0);
        a.undo(cx);
        assert_eq!(start(a), 0.0);
        assert_eq!(a.project.selected_clips, both);
    });
}

#[gpui_kit::test]
fn a_drag_is_all_that_the_mouse_does(cx: &mut TestAppContext) {
    use super::DragState;

    let (handle, app) = open_test_daw(cx);
    let (ruler, bpm) = ruler_and_bpm(cx, &app, handle);
    cursor_after(cx, handle, [press_at(bpm), drag_to(ruler, false), press_at(ruler)]);
    app.read_with(cx, |a, _| assert!(matches!(a.drag.state, Some(DragState::Bpm { .. }))));
    // The mouse works as usual again right after it.
    cursor_after(cx, handle, [release_at(ruler), press_at(ruler)]);
    app.read_with(cx, |a, _| {
        assert!(matches!(a.drag.state, Some(DragState::ScrubPlayhead { .. })));
    });
}

/// Such as when a dialog of the system took the release.
#[gpui_kit::test]
fn a_drag_ends_if_the_window_did_not_hear_of_the_release(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    let (ruler, bpm) = ruler_and_bpm(cx, &app, handle);
    let before = app.read_with(cx, |a, _| a.project.bpm);
    let up = bpm - gpui_kit::point(px(0.0), px(10.0));
    cursor_after(cx, handle, [press_at(bpm), drag_to(up, false)]);
    let dragged = app.read_with(cx, |a, _| a.project.bpm);
    assert_ne!(dragged, before);
    app.update(cx, |a, cx| {
        a.undo(cx);
        assert_eq!(a.project.bpm, dragged);
    });
    cursor_after(cx, handle, [move_to(ruler)]);
    app.update(cx, |a, cx| {
        assert!(a.drag.state.is_none() && a.drag.undo.is_none());
        assert_eq!(a.project.bpm, dragged);
        a.undo(cx);
        assert_eq!(a.project.bpm, before);
    });
}

#[gpui_kit::test]
fn a_marquee_with_shift_extends_the_selection(cx: &mut TestAppContext) {
    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        a.arrangement.view.px_per_beat = 10.0;
        let bounds = Bounds::new(Point::default(), size(px(1000.0), px(600.0)));
        a.arrangement.view.bounds.set(bounds);
        a.arrangement.bounds.set(bounds);
        a.arrangement.grid = daw_ui::GridSettings {
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
            snap: true,
        };
        a.project.tracks.clear();
        let tracks = [(); 2].map(|_| a.project.add_track(TrackKind::Midi, None));
        for start in [0.0, 20.0, 40.0] {
            a.add_midi_clip(tracks[0], start, cx);
        }
        a.add_midi_clip(tracks[1], 40.0, cx);
        let first = a.project.tracks[0].clips[0].id;
        let below = crate::ui::arrangement::track_total_height(&a.project.tracks[0]) + 10.0;
        let span = |a: &DawApp<TestPluginHost>| {
            let time = a.selection.time.unwrap();
            (time.track_id, time.end_track_id, time.start(), time.end())
        };

        // From a range of time that covers the first clip in part, to the clip on the other track.
        a.selection.time = Some(TimeSelection::range(tracks[0], tracks[0], 2.0, 8.0));
        a.start_marquee_select_clips(None, gpui_kit::point(px(450.0), px(below)), true, cx);
        a.apply_marquee_select_clips(450.0, below, px(500.0), px(below + 5.0));
        assert_eq!(span(a), (tracks[0], tracks[1], 2.0, 50.0));
        assert_eq!(a.project.selected_clips.len(), 4, "also what is in between");
        assert_eq!(a.insert_marker_beat, 2.0);
        // Moving back takes back what it added.
        a.apply_marquee_select_clips(450.0, 5.0, px(250.0), px(10.0));
        assert_eq!(span(a), (tracks[0], tracks[0], 2.0, 45.0));
        assert_eq!(a.project.selected_clips.len(), 3);
        // Below all tracks, there is nothing to add.
        a.apply_marquee_select_clips(450.0, 590.0, px(500.0), px(595.0));
        assert_eq!(span(a), (tracks[0], tracks[0], 2.0, 8.0));
        assert_eq!(a.project.selected_clips.len(), 1);

        // From a selected clip.
        a.select_clip(tracks[0], first, cx);
        a.start_marquee_select_clips(None, gpui_kit::point(px(180.0), px(5.0)), true, cx);
        a.apply_marquee_select_clips(180.0, 5.0, px(250.0), px(10.0));
        assert_eq!(span(a), (tracks[0], tracks[0], 0.0, 25.0));
        assert_eq!(a.project.selected_clips.len(), 2);

        // The arrow keys move whole clips, so the range goes.
        a.nudge_selected_clips(1, cx);
        assert!(a.selection.time.is_none());
        assert_eq!(a.project.selected_clips.len(), 2);

        // Without Shift, a new selection.
        a.start_marquee_select_clips(None, gpui_kit::point(px(450.0), px(5.0)), false, cx);
        a.apply_marquee_select_clips(450.0, 5.0, px(500.0), px(10.0));
        assert_eq!(span(a), (tracks[0], tracks[0], 45.0, 50.0));
    });
}

#[gpui_kit::test]
fn undo_leaves_the_insert_marker_where_it_is(cx: &mut TestAppContext) {
    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        let track = a.project.tracks[0].id;
        a.add_midi_clip(track, 8.0, cx);
        a.set_insert_marker_beat(12.0, cx);
        a.undo(cx);
        assert_eq!(a.effective_insert_marker_beat(), 12.0);
        a.redo(cx);
        assert_eq!(a.effective_insert_marker_beat(), 12.0);
        // Another project starts at its beginning.
        a.reset_to_new_project_state(cx);
        assert_eq!(a.effective_insert_marker_beat(), 0.0);
    });
}

fn alt(held: bool) -> gpui_kit::Modifiers {
    gpui_kit::Modifiers { alt: held, ..Default::default() }
}

/// Cmd on macOS, Ctrl elsewhere.
pub(super) fn secondary() -> gpui_kit::Modifiers {
    let is_mac = cfg!(target_os = "macos");
    gpui_kit::Modifiers { platform: is_mac, control: !is_mac, ..Default::default() }
}

pub(super) fn drag_to(position: Point<gpui_kit::Pixels>, copy: bool) -> gpui_kit::PlatformInput {
    gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
        position,
        pressed_button: Some(gpui_kit::MouseButton::Left),
        modifiers: alt(copy),
    })
}

fn hold_alt(held: bool) -> gpui_kit::PlatformInput {
    gpui_kit::PlatformInput::ModifiersChanged(gpui_kit::ModifiersChangedEvent {
        modifiers: alt(held),
        ..Default::default()
    })
}

#[gpui_kit::test]
fn dragging_clips_with_alt_copies_them(cx: &mut TestAppContext) {
    use daw_core::{AutomationLane, AutomationTarget, AutomationValueKind, MixerParam};

    let (handle, app) = open_test_daw(cx);
    let (track, originals) = app.update(cx, |a, cx| {
        let track = a.project.tracks[0].id;
        a.add_midi_clip(track, 0.0, cx);
        a.add_midi_clip(track, 8.0, cx);
        for clip in &mut a.project.tracks[0].clips {
            clip.length_beats = 4.0;
        }
        let target = AutomationTarget::Mixer(MixerParam::Volume);
        let mut lane =
            AutomationLane::new(target, "Volume", AutomationValueKind::Continuous, 0.5);
        lane.insert_point(1.0, 0.2);
        lane.insert_point(3.0, 0.9);
        a.project.tracks[0].automation = vec![lane];
        let ids = a.project.tracks[0].clips.iter().map(|c| (track, c.id));
        a.project.selected_clips = ids.collect();
        a.arrangement.view.px_per_beat = 20.0;
        a.arrangement.view.scroll_x = 0.0;
        (track, a.project.selected_clips.clone())
    });
    cx.run_until_parked();
    cursor_after(cx, handle, [move_to(Point::default())]);
    let title = app.read_with(cx, |a, _| {
        let tracks = a.arrangement.bounds.get().origin.y;
        gpui_kit::point(a.arrangement.view.bounds.get().origin.x + px(40.0), tracks + px(8.0))
    });
    let right = |beats: f32| title + gpui_kit::point(px(beats * 20.0), px(0.0));
    let clips = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, _| {
            let clips = a.project.tracks[0].clips.iter();
            let mut clips: Vec<_> = clips.map(|c| (c.start_beat, c.length_beats)).collect();
            clips.sort_by(|a, b| a.0.total_cmp(&b.0));
            clips
        })
    };
    let volume = |cx: &mut TestAppContext, beat: f64| {
        app.read_with(cx, |a, _| {
            let target = AutomationTarget::Mixer(MixerParam::Volume);
            a.project.track(track).unwrap().automation_lane(target).unwrap().value_at(beat).unwrap()
        })
    };
    let before = [(0.0, 4.0), (8.0, 4.0)];

    // A click with Alt copies nothing, nor does a drag that ends where it started.
    cursor_after(cx, handle, [move_to(title), press_at(title), hold_alt(true), release_at(title)]);
    assert_eq!(clips(cx), before);
    let steps = [press_at(title), drag_to(right(16.0), true), drag_to(title, true)];
    assert_eq!(cursor_after(cx, handle, steps), "DragCopy");
    cursor_after(cx, handle, [release_at(title)]);
    assert_eq!(clips(cx), before);
    app.read_with(cx, |a, _| {
        assert_eq!(a.project.selected_clips, originals);
        assert_ne!(a.history.undo_label().as_deref(), Some("Copy Clips"));
    });

    // Alt counts from the moment it is pressed until it is released, without moving the mouse.
    let steps = [press_at(title), drag_to(right(16.0), false)];
    assert_eq!(cursor_after(cx, handle, steps), "ClosedHand");
    assert_eq!(clips(cx), [(16.0, 4.0), (24.0, 4.0)]);
    assert_eq!(cursor_after(cx, handle, [hold_alt(true)]), "DragCopy");
    assert_eq!(clips(cx), [(0.0, 4.0), (8.0, 4.0), (16.0, 4.0), (24.0, 4.0)]);
    assert!((volume(cx, 1.0) - 0.2).abs() < 1e-6 && (volume(cx, 17.0) - 0.2).abs() < 1e-6);
    assert_eq!(cursor_after(cx, handle, [hold_alt(false)]), "ClosedHand");
    assert_eq!(clips(cx), [(16.0, 4.0), (24.0, 4.0)]);
    app.read_with(cx, |a, _| assert_eq!(a.project.selected_clips, originals));

    // The copies cut what they are dropped on, but only then.
    cursor_after(cx, handle, [drag_to(right(2.0), true)]);
    assert_eq!(clips(cx), [(0.0, 4.0), (2.0, 4.0), (8.0, 4.0), (10.0, 4.0)]);
    cursor_after(cx, handle, [release_at(right(2.0))]);
    let copied = [(0.0, 2.0), (2.0, 4.0), (8.0, 2.0), (10.0, 4.0)];
    assert_eq!(clips(cx), copied);
    app.update(cx, |a, cx| {
        let selected = a.project.selected_clips.clone();
        assert_eq!(selected.len(), 2);
        assert!(selected.is_disjoint(&originals));
        assert!(selected.contains(&a.project.selected_clip.unwrap()));
        assert_eq!(a.history.undo_label().as_deref(), Some("Copy Clips"));
        a.undo(cx);
        assert_eq!(a.project.selected_clips, originals);
    });
    assert_eq!(clips(cx), before);
    app.update(cx, |a, cx| a.redo(cx));
    assert_eq!(clips(cx), copied);
}

/// Whatever puts a clip over others, only that one is left there. The others keep their region, so
/// that their edges can be dragged back.
#[gpui_kit::test]
fn clips_placed_over_others_crop_them(cx: &mut TestAppContext) {
    use super::DragState;
    use crate::ui::arrangement::collect_visible_paint_clips;
    use daw_core::{AudioBuffer, AudioClip, FocusTarget, TrackKind};
    use daw_ui::RegionHandle;
    use gpui_kit::{MouseButton, MouseMoveEvent, point};

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        a.project.bpm = 120.0;
        a.arrangement.view.px_per_beat = 20.0;
        a.detail.view.px_per_beat = 20.0;
        let grid = daw_ui::GridSettings {
            snap: true,
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
        };
        (a.arrangement.grid, a.detail.grid) = (grid, grid);
        // 8 beats.
        let sound = Arc::new(AudioBuffer::from_stereo(1_000, vec![0.5; 4_000], vec![0.5; 4_000]));
        let audio = ClipKind::Audio(AudioClip::new(sound, "a.wav".into(), None));
        let midi = ClipKind::Midi(MidiClip::new(vec![daw_core::MidiNote::new(60, 100, 0.0, 8.0)]));

        for (track_kind, kind) in [(TrackKind::Audio, audio), (TrackKind::Midi, midi)] {
            let track = a.project.add_track(track_kind, None);
            let mut add = |start: f64, length: f64| {
                a.project.add_clip(track, "Clip", start, length, kind.clone()).unwrap()
            };
            let (first, second) = (add(0.0, 4.0), add(8.0, 8.0));
            let spans = |a: &DawApp<TestPluginHost>| {
                let clips = &a.project.track(track).unwrap().clips;
                let mut spans: Vec<_> =
                    clips.iter().map(|c| (c.start_beat, c.length_beats, c.id == first)).collect();
                spans.sort_by(|a, b| a.0.total_cmp(&b.0));
                spans
            };
            let before = [(0.0, 4.0, true), (8.0, 8.0, false)];
            let start_x = px(500.0);
            let drag = |a: &mut DawApp<TestPluginHost>, state, beats: f32, cx: &mut _| {
                a.begin_drag_undo("Drag", FocusTarget::Global);
                a.drag.state = Some(state);
                let to = MouseMoveEvent {
                    position: point(start_x + px(beats * 20.0), px(0.0)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                };
                a.handle_mouse_move(&to, cx);
            };
            let drop = |a: &mut DawApp<TestPluginHost>, after: &[(f64, f64, bool)], cx: &mut _| {
                a.handle_mouse_up(cx);
                assert_eq!(spans(a), after);
                a.undo(cx);
                assert_eq!(spans(a), before);
                a.redo(cx);
                assert_eq!(spans(a), after);
                a.undo(cx);
            };

            // Moved into the middle of the other, which it covers during the drag.
            a.select_clip(track, first, cx);
            a.snapshot_selected_clips_for_drag();
            let state = DragState::MoveClip {
                track_id: track,
                clip_id: first,
                start_beat: 0.0,
                start_x,
                start_scroll_x: a.arrangement.view.scroll_x,
                current_x: start_x,
                has_dragged: false,
            };
            drag(a, state, 10.0, cx);
            assert_eq!(spans(a), [(8.0, 8.0, false), (10.0, 4.0, true)]);
            let painted = collect_visible_paint_clips(
                a.project.track(track).unwrap(),
                track,
                a.project.selected_clip,
                &a.project.selected_clips,
                None,
                None,
                20.0,
                0.0,
                800.0,
                true,
            );
            assert_eq!(painted.last().unwrap().start_beat, 10.0);
            drop(a, &[(8.0, 2.0, false), (10.0, 4.0, true), (14.0, 2.0, false)], cx);

            // Looped over the beginning of the other, and over all of it.
            let state = DragState::ResizeClipRight {
                track_id: track,
                clip_id: first,
                orig_start_beat: 0.0,
                orig_length_beats: 4.0,
                start_x,
            };
            a.select_clip(track, first, cx);
            drag(a, state, 8.0, cx);
            drop(a, &[(0.0, 12.0, true), (12.0, 4.0, false)], cx);
            a.select_clip(track, first, cx);
            drag(a, state, 12.0, cx);
            drop(a, &[(0.0, 16.0, true)], cx);

            // Extended to the left, by repeats.
            a.project.clip_mut(track, second).unwrap().loop_length_beats = 4.0;
            let resize_left = |clip_id, start: f64, length: f64| DragState::ResizeClipLeft {
                track_id: track,
                clip_id,
                orig_start_beat: start,
                orig_length_beats: length,
                start_x,
            };
            a.select_clip(track, second, cx);
            drag(a, resize_left(second, 8.0, 8.0), -6.0, cx);
            drop(a, &[(0.0, 2.0, true), (2.0, 14.0, false)], cx);

            // What was cut off comes back at both ends, without a change to the region.
            a.project.clip_mut(track, second).unwrap().loop_length_beats = 8.0;
            let whole = a.project.clip(track, second).unwrap().clone();
            let same_region = |a: &DawApp<TestPluginHost>, clip_id| {
                let (now, then) =
                    (a.project.clip(track, clip_id).unwrap().timeline(120.0), whole.timeline(120.0));
                assert_eq!(now.content_start, then.content_start);
                assert_eq!(now.loop_beats, then.loop_beats);
                assert_eq!(now.origin(), then.origin());
            };
            a.project.move_clip(track, first, 6.0);
            a.project.clear_under_clips(&[(track, first)]);
            assert_eq!(spans(a), [(6.0, 4.0, true), (10.0, 6.0, false)]);
            same_region(a, second);
            a.project.move_clip(track, first, 0.0);
            a.select_clip(track, second, cx);
            drag(a, resize_left(second, 10.0, 6.0), -2.0, cx);
            a.handle_mouse_up(cx);
            assert_eq!(spans(a), before);
            same_region(a, second);
            a.project.move_clip(track, first, 14.0);
            a.project.clear_under_clips(&[(track, first)]);
            assert_eq!(spans(a), [(8.0, 6.0, false), (14.0, 4.0, true)]);
            same_region(a, second);
            a.project.move_clip(track, first, 0.0);
            a.project.resize_clip(track, second, 8.0, 8.0);
            assert_eq!(spans(a), before);

            // The start of a clip that plays its whole region only hides what it passes, and adds a
            // repeat on the other side.
            let region = a.project.clip(track, second).unwrap().timeline(120.0);
            for (beats, start, cut) in [(3.0, 11.0, 3.0), (-2.0, 6.0, 6.0)] {
                a.select_clip(track, second, cx);
                drag(a, resize_left(second, 8.0, 8.0), beats, cx);
                a.handle_mouse_up(cx);
                let clip = a.project.clip(track, second).unwrap();
                assert_eq!((clip.start_beat, clip.end_beat(), clip.cut_beats), (start, 16.0, cut));
                let now = clip.timeline(120.0);
                assert_eq!(now.content_start, region.content_start);
                assert_eq!(now.loop_beats, region.loop_beats);
                assert_eq!(now.playing_at(12.0), region.playing_at(12.0));
                a.undo(cx);
            }
            assert_eq!(spans(a), before);

            // The region is changed in the Clip Detail, which leaves the clips in place.
            a.project.move_clip(track, first, 6.0);
            a.project.move_clip(track, second, 10.0);
            a.select_clip(track, first, cx);
            a.start_drag_clip_region(track, first, RegionHandle::End, start_x, cx);
            let state = a.drag.state.unwrap();
            drag(a, state, 2.0, cx);
            a.handle_mouse_up(cx);
            assert_eq!(spans(a), [(6.0, 4.0, true), (10.0, 8.0, false)]);
            assert_eq!(a.project.clip(track, first).unwrap().loop_length_beats, 6.0);
            a.undo(cx);
            assert_eq!(a.project.clip(track, first).unwrap().loop_length_beats, 4.0);

            // Moved with the arrow keys.
            a.select_clip(track, first, cx);
            a.nudge_selected_clips(1, cx);
            assert_eq!(spans(a), [(7.0, 4.0, true), (11.0, 7.0, false)]);

            if track_kind == TrackKind::Midi {
                a.add_midi_clip(track, 9.0, cx);
                assert_eq!(spans(a), [(7.0, 2.0, true), (9.0, 16.0, false)]);
            }
        }
    });
}

#[gpui_kit::test]
fn dragging_notes_with_alt_copies_them(cx: &mut TestAppContext) {
    use daw_core::MidiNote;
    use gpui_kit::{MouseButton, MouseMoveEvent, point};

    let (_handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| {
        let track = a.project.tracks[0].id;
        let mut quiet = MidiNote::new(64, 30, 1.0, 0.5);
        quiet.probability = 0.5;
        let before = vec![MidiNote::new(60, 100, 0.0, 1.0), quiet, MidiNote::new(67, 90, 2.0, 1.0)];
        let midi = ClipKind::Midi(MidiClip::new(before.clone()));
        let clip = a.project.add_clip(track, "MIDI", 0.0, 8.0, midi).unwrap();
        a.detail.view.px_per_beat = 64.0;
        a.detail.grid = daw_ui::GridSettings {
            snap: true,
            mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
        };
        let notes = |a: &DawApp<TestPluginHost>| match &a.project.clip(track, clip).unwrap().kind {
            ClipKind::Midi(midi) => midi.notes.as_slice().to_vec(),
            ClipKind::Audio(_) => unreachable!(),
        };
        let press = |a: &mut DawApp<TestPluginHost>, cx: &mut gpui_kit::Context<_>| {
            a.selection.notes = note_keys(track, clip, [0, 1]);
            let key = NoteKey { track_id: track, clip_id: clip, index: 0 };
            a.press_midi_note(key, None, point(px(100.0), px(100.0)), false, cx);
        };
        let row = daw_ui::theme().piano_roll.row_h;
        let to = |beats: f32, up: f32, copy: bool| MouseMoveEvent {
            position: point(px(100.0 + beats * 64.0), px(100.0 - up * row)),
            pressed_button: Some(MouseButton::Left),
            modifiers: alt(copy),
        };
        let moved = |note: &MidiNote| MidiNote {
            pitch: note.pitch + 2,
            start_beat: note.start_beat + 4.0,
            ..note.clone()
        };

        // Back where they were made, copies go away.
        press(a, cx);
        a.handle_mouse_move(&to(4.0, 2.0, true), cx);
        assert_eq!(notes(a).len(), 5);
        a.handle_mouse_move(&to(0.0, 0.0, true), cx);
        a.handle_mouse_up(cx);
        assert_eq!(notes(a), before);
        assert_ne!(a.history.undo_label().as_deref(), Some("Copy MIDI Notes"));

        // Letting go of Alt moves the notes after all.
        press(a, cx);
        a.handle_mouse_move(&to(4.0, 2.0, true), cx);
        a.handle_mouse_move(&to(4.0, 2.0, false), cx);
        a.handle_mouse_up(cx);
        assert_eq!(notes(a), [moved(&before[0]), moved(&before[1]), before[2].clone()]);
        assert_eq!(a.selection.notes, note_keys(track, clip, [0, 1]));
        a.undo(cx);

        press(a, cx);
        a.handle_mouse_move(&to(2.0, 0.0, false), cx);
        a.handle_mouse_move(&to(4.0, 2.0, true), cx);
        a.handle_mouse_up(cx);
        let copied = [&before[..], &[moved(&before[0]), moved(&before[1])]].concat();
        assert_eq!(notes(a), copied);
        assert_eq!(a.selection.notes, note_keys(track, clip, [3, 4]));
        assert_eq!(a.history.undo_label().as_deref(), Some("Copy MIDI Notes"));
        a.undo(cx);
        assert_eq!(notes(a), before);
        a.redo(cx);
        assert_eq!(notes(a), copied);
        assert_eq!(a.selection.notes, note_keys(track, clip, [3, 4]));
    });
}

/// The rule on insets in DESIGN.md: the gap beside a control at the end of a bar is the one above
/// and below it.
#[gpui_kit::test]
fn controls_at_the_ends_of_bars_have_even_insets(cx: &mut TestAppContext) {
    let (handle, app) = open_test_daw(cx);
    app.update(cx, |a, cx| a.open_settings_tab(super::SettingsTab::General, cx));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let bounds = |id: &'static str| {
            window.try_find(id).unwrap_or_else(|| panic!("{id} is not shown")).bounds()
        };
        // Half a line, where a bar has a border on one side only.
        let even = |what: &str, beside: gpui_kit::Pixels, above: gpui_kit::Pixels| {
            assert!((beside - above).abs() <= px(0.5), "{what}: {beside:?} beside, {above:?} above");
        };

        let browser = bounds("btn-browser");
        even("Browser", browser.left(), browser.top());
        let device = bounds("btn-transport-audio-settings");
        even("audio device", px(1360.0) - device.right(), device.top());

        let (position, follow) = (bounds("transport-position"), bounds("btn-follow"));
        even("Follow", follow.left() - position.left(), follow.top() - position.top());
        even("Follow", follow.top() - position.top(), position.bottom() - follow.bottom());

        let t = daw_ui::theme();
        let grid = bounds("arr-grid");
        even("Grid", px(1360.0) - grid.right(), grid.top() - px(t.transport.height));

        // The dialog is in the middle of the window.
        let (w, h) = t.dialogs.settings;
        let done = bounds("settings-close-btn");
        even("Done", px((1360.0 + w) * 0.5) - done.right(), done.top() - px((840.0 - h) * 0.5));
    })
    .unwrap();
}
