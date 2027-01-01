use daw_core::{AutomationLane, AutomationTarget, MixerParam, Project, TrackId, TrackKind};
use daw_ui::theme;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, PlatformInput, Point,
    TestAppContext, point, px, size,
    test::TestWindowExt as _,
};

use super::super::super::test_support::TestPluginHost;
use super::super::super::tests::{
    cursor_after, drag_to, move_to, open_test_daw_sized, press_at, release_at, secondary,
};
use super::super::super::{DawApp, DragState, TimeSelection, TrackMove, TrackPanel};
use crate::ui::arrangement::arrangement_track_y_range;
use crate::ui::command_palette::build_palette_model;

type TestApp = DawApp<TestPluginHost>;

const PANELS: [TrackPanel; 2] = [TrackPanel::Arrangement, TrackPanel::Mixer];

fn ids(section: &[daw_core::Track]) -> Vec<TrackId> {
    section.iter().map(|t| t.id).collect()
}

/// The ids of `tracks` tracks and `returns` returns, the only ones besides the master.
fn open(
    tracks: usize,
    returns: usize,
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<TestApp>, Vec<TrackId>, Vec<TrackId>) {
    // High enough for all of them, below which are the other panels.
    let (window, app) = open_test_daw_sized(size(px(1360.0), px(1600.0)), cx);
    let ids = app.update(cx, |a, cx| {
        a.project.tracks.clear();
        a.project.returns.clear();
        let tracks = (0..tracks).map(|_| a.project.add_track(TrackKind::Midi, None)).collect();
        let returns = (0..returns).map(|_| a.project.add_track(TrackKind::Return, None)).collect();
        a.notify_all(cx);
        (tracks, returns)
    });
    frames(1, window, cx);
    (window, app, ids.0, ids.1)
}

fn frames(count: usize, window: AnyWindowHandle, cx: &mut TestAppContext) {
    for _ in 0..count {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
    }
}

/// A point on a track, where it is not on a control as long as `part` of its size is small.
fn on_track(a: &TestApp, panel: TrackPanel, id: TrackId, part: f32) -> Point<Pixels> {
    match panel {
        TrackPanel::Arrangement => {
            let bounds = a.arrangement.bounds.get();
            let view_h = f32::from(bounds.size.height);
            let (top, _, height) = arrangement_track_y_range(&a.project, id, view_h).unwrap();
            let y = top + height * part - a.arrangement_scroll_y();
            bounds.top_right() + point(px(theme().timeline.header_w * -0.6), px(y))
        }
        TrackPanel::Mixer => {
            let layout = a.overlay_layout.borrow();
            let (section, index) = a.project.section_of(id).unwrap();
            let is_return = section[index].kind == TrackKind::Return;
            let (clip, scroll) = if is_return {
                (layout.mixer_pinned_clip, 0.0)
            } else {
                (layout.mixer_scroll_clip, a.mixer_scroll_x())
            };
            let x = clip.x + (index as f32 + part) * a.mixer_strip_step_w() - scroll;
            point(px(x), px(clip.y + theme().control.medium * 0.5))
        }
    }
}

fn drop_of(app: &Entity<TestApp>, panel: TrackPanel, cx: &mut TestAppContext) -> Option<(usize, f32)> {
    app.read_with(cx, |a, _| a.track_drop_in(panel).map(|drop| (drop.gap, drop.line)))
}

fn press(at: Point<Pixels>) -> [PlatformInput; 2] {
    [move_to(at), press_at(at)]
}

#[gpui_kit::test]
fn a_dragged_track_lands_where_the_line_is(cx: &mut TestAppContext) {
    let (window, app, tracks, returns) = open(4, 3, cx);
    app.update(cx, |a, cx| {
        // Lanes count as part of their track.
        for id in [tracks[1], returns[1]] {
            let track = a.project.track_mut(id).unwrap();
            track.automation_expanded = true;
            for param in [MixerParam::Volume, MixerParam::Pan] {
                let target = AutomationTarget::Mixer(param);
                track.automation.push(AutomationLane::new(target, "", param.value_kind(), 0.5));
            }
        }
        for track in &mut a.project.tracks {
            track.height = Some(theme().arrangement.track_h);
        }
        a.notify_all(cx);
    });
    frames(1, window, cx);

    for panel in PANELS {
        for section in [&tracks, &returns] {
            for (from, &id) in section.iter().enumerate() {
                for (over, &other) in section.iter().enumerate() {
                    for half in 0..2 {
                        let case = format!("{panel:?}: {from} over {over}, half {half}");
                        let (start, to, edge) = app.read_with(cx, |a, _| {
                            let to = on_track(a, panel, other, 0.4 + 0.2 * half as f32);
                            (on_track(a, panel, id, 0.1), to, on_track(a, panel, other, half as f32))
                        });
                        cursor_after(cx, window, press(start));
                        assert!(drop_of(&app, panel, cx).is_none(), "{case}");
                        let cursor = cursor_after(cx, window, [drag_to(to, false)]);

                        let gap = over + half;
                        let mut moved = app.read_with(cx, |a, _| a.project.clone());
                        let moves = moved.move_track(id, gap);
                        let drop = drop_of(&app, panel, cx);
                        assert_eq!(drop.map(|(gap, _)| gap), moves.then_some(gap), "{case}");
                        if let Some((_, line)) = drop {
                            let (edge, origin) = app.read_with(cx, |a, _| match panel {
                                TrackPanel::Arrangement => (edge.y, a.arrangement.bounds.get().top()),
                                TrackPanel::Mixer => {
                                    let layout = a.overlay_layout.borrow();
                                    let is_return = section == &returns;
                                    let pinned = layout.mixer_pinned_clip;
                                    let clip = if is_return { pinned } else { layout.mixer_scroll_clip };
                                    (edge.x, px(clip.x))
                                }
                            });
                            let off = f32::from(edge - origin) - line;
                            assert!((0.0..=theme().stroke.thick).contains(&off), "{case}: {off}");
                        }
                        if start != to {
                            assert_eq!(cursor, "ClosedHand", "{case}");
                        }

                        cursor_after(cx, window, [release_at(to)]);
                        app.update(cx, |a, cx| {
                            assert!(a.drag.state.is_none());
                            assert_eq!(ids(&a.project.tracks), ids(&moved.tracks), "{case}");
                            assert_eq!(ids(&a.project.returns), ids(&moved.returns), "{case}");
                            assert_eq!(a.project.selected_track, id);
                            assert_eq!(a.history.can_undo(), moves, "{case}");
                            a.undo(cx);
                            assert_eq!(ids(&a.project.tracks), tracks, "{case}");
                            assert_eq!(ids(&a.project.returns), returns, "{case}");
                            assert!(!a.history.can_undo(), "{case}: one step");
                        });
                        frames(1, window, cx);
                    }
                }
            }
        }
    }
}

#[gpui_kit::test]
fn a_track_dropped_beyond_the_last_one_goes_to_the_end(cx: &mut TestAppContext) {
    for panel in PANELS {
        let (window, app, tracks, _) = open(2, 1, cx);
        let (start, below) = app.read_with(cx, |a, _| {
            let last = on_track(a, panel, tracks[1], 1.0);
            let beyond = match panel {
                TrackPanel::Arrangement => point(px(-300.0), px(20.0)),
                TrackPanel::Mixer => point(px(80.0), px(150.0)),
            };
            (on_track(a, panel, tracks[0], 0.1), last + beyond)
        });
        cursor_after(cx, window, press(start));
        cursor_after(cx, window, [drag_to(below, false)]);
        assert_eq!(drop_of(&app, panel, cx).map(|(gap, _)| gap), Some(2), "{panel:?}");
        cursor_after(cx, window, [release_at(below)]);
        app.read_with(cx, |a, _| assert_eq!(ids(&a.project.tracks), [tracks[1], tracks[0]]));
    }
}

#[gpui_kit::test]
fn a_track_stays_where_it_is_when_dropped_elsewhere_or_cancelled(cx: &mut TestAppContext) {
    let (window, app, tracks, returns) = open(3, 2, cx);
    for panel in PANELS {
        let (track, ret, master, outside) = app.read_with(cx, |a, _| {
            let next = on_track(a, panel, returns[1], 1.0);
            let master = match panel {
                TrackPanel::Arrangement => next + point(px(0.0), px(10.0)),
                TrackPanel::Mixer => next + point(px(30.0), px(0.0)),
            };
            let ruler = a.arrangement.view.bounds.get().center();
            (on_track(a, panel, tracks[0], 0.1), on_track(a, panel, returns[0], 0.1), master, ruler)
        });
        let nothing_moved = |cx: &mut TestAppContext| {
            app.read_with(cx, |a, _| {
                assert!(a.drag.state.is_none());
                assert_eq!((ids(&a.project.tracks), ids(&a.project.returns)), (tracks.clone(), returns.clone()));
                assert!(!a.history.can_undo());
            });
        };
        for (from, to) in [(track, ret), (track, master), (track, outside), (ret, track), (ret, master), (ret, outside)] {
            cursor_after(cx, window, press(from));
            assert_eq!(cursor_after(cx, window, [drag_to(to, false)]), "ClosedHand");
            assert_eq!(drop_of(&app, panel, cx), None, "{panel:?} {from:?} {to:?}");
            cursor_after(cx, window, [release_at(to)]);
            nothing_moved(cx);
        }

        let to = app.read_with(cx, |a, _| on_track(a, panel, tracks[2], 0.9));
        cursor_after(cx, window, press(track));
        cursor_after(cx, window, [drag_to(to, false)]);
        assert!(drop_of(&app, panel, cx).is_some());
        cx.update_window(window, |_, window, cx| window.press("escape", cx)).unwrap();
        assert_ne!(cursor_after(cx, window, [drag_to(to, false)]), "ClosedHand");
        cursor_after(cx, window, [release_at(to)]);
        nothing_moved(cx);

        // A click, even of a hand that is not quite still.
        let near = track + point(px(1.0), px(1.0));
        cursor_after(cx, window, press(track));
        cursor_after(cx, window, [drag_to(near, false), release_at(near)]);
        nothing_moved(cx);
        app.read_with(cx, |a, _| assert_eq!(a.project.selected_track, tracks[0]));
    }
}

#[gpui_kit::test]
fn the_master_cannot_be_dragged(cx: &mut TestAppContext) {
    let (window, app, ..) = open(2, 1, cx);
    let master = app.read_with(cx, |a, _| {
        on_track(a, TrackPanel::Arrangement, Project::MASTER_ID, 0.1)
    });
    cursor_after(cx, window, press(master));
    app.read_with(cx, |a, _| {
        assert_eq!(a.project.selected_track, Project::MASTER_ID);
        assert!(a.drag.state.is_none());
    });
}

/// Presses every spot of a header and of a strip: either it is a control, or it drags the track.
#[gpui_kit::test]
fn controls_do_not_drag_their_track(cx: &mut TestAppContext) {
    let (window, app, tracks, _) = open(3, 1, cx);
    let id = tracks[0];
    let (header, strip) = app.read_with(cx, |a, _| {
        let arrangement = a.arrangement.bounds.get();
        let header = arrangement.top_right() - point(px(theme().timeline.header_w), px(0.0));
        let mixer = a.overlay_layout.borrow().mixer_scroll_clip;
        (header, point(px(mixer.x), px(mixer.y)))
    });
    let strip_size = app.read_with(cx, |a, _| {
        (a.mixer_strip_w(false), a.overlay_layout.borrow().mixer_scroll_clip.h)
    });
    let header_size = (theme().timeline.header_w, theme().arrangement.track_h);
    for (panel, origin, (w, h)) in [
        (TrackPanel::Arrangement, header, header_size),
        (TrackPanel::Mixer, strip, strip_size),
    ] {
        let (mut drags, mut toggles, mut others) = (0, 0, 0);
        for x in (3..w as usize).step_by(13) {
            for y in (3..h as usize).step_by(13) {
                let at = origin + point(px(x as f32), px(y as f32));
                let look = |a: &TestApp| {
                    let t = a.project.track(id).unwrap();
                    (t.muted, t.soloed, t.armed, t.automation_expanded, t.routing.monitor)
                };
                let was = app.read_with(cx, |a, _| look(a));
                cursor_after(cx, window, press(at));
                let drag = app.read_with(cx, |a, _| a.drag.state);
                cursor_after(cx, window, [release_at(at)]);
                let changed = app.read_with(cx, |a, _| look(a) != was);
                let is_track = matches!(drag, Some(DragState::MoveTrack { panel: p, .. }) if p == panel);
                assert!(!(is_track && changed), "{panel:?} at {x}, {y}");
                match (is_track, changed) {
                    (true, _) => drags += 1,
                    (_, true) => toggles += 1,
                    _ => others += 1,
                }
                app.update(cx, |a, cx| {
                    let (mute, solo, arm, expanded, monitor) = was;
                    let t = a.project.track_mut(id).unwrap();
                    (t.muted, t.soloed, t.armed, t.automation_expanded) = (mute, solo, arm, expanded);
                    t.routing.monitor = monitor;
                    a.open_menus.close(cx);
                    a.notify_all(cx);
                });
                frames(1, window, cx);
            }
        }
        assert!(drags > 10 && toggles > 3 && others > 3, "{panel:?}: {drags} {toggles} {others}");
    }
}

#[gpui_kit::test]
fn dragging_a_track_to_the_edge_scrolls(cx: &mut TestAppContext) {
    for panel in PANELS {
        let (window, app, tracks, returns) = open(24, 1, cx);
        let scroll = |a: &TestApp| match panel {
            TrackPanel::Arrangement => (a.arrangement_scroll_y(), a.max_arrangement_scroll_y()),
            TrackPanel::Mixer => (a.mixer_scroll_x(), a.max_mixer_scroll_x()),
        };
        let (start, ret, near_end) = app.read_with(cx, |a, _| {
            let near_end = match panel {
                TrackPanel::Arrangement => a.arrangement.bounds.get().bottom_right() - point(px(90.0), px(4.0)),
                TrackPanel::Mixer => {
                    let clip = a.overlay_layout.borrow().mixer_scroll_clip;
                    point(px(clip.x + clip.w - 4.0), px(clip.y + 10.0))
                }
            };
            (on_track(a, panel, tracks[1], 0.1), on_track(a, panel, returns[0], 0.1), near_end)
        });
        cursor_after(cx, window, press(start));
        cursor_after(cx, window, [drag_to(near_end, false)]);
        let first = drop_of(&app, panel, cx);
        frames(3, window, cx);
        let (after_3, max) = app.read_with(cx, |a, _| scroll(a));
        assert!(after_3 > 0.0 && after_3 < max, "{panel:?}: {after_3} of {max}");
        // Close to the end, where it stops.
        app.update(cx, |a, _| match panel {
            TrackPanel::Arrangement => a.arrangement.scroll_y = max - 30.0,
            TrackPanel::Mixer => a.mixer.scroll_x = max - 30.0,
        });
        frames(60, window, cx);
        app.read_with(cx, |a, _| assert!(scroll(a).0 >= max - 0.5, "{panel:?}: {:?}", scroll(a)));
        if panel == TrackPanel::Mixer {
            // The line went along with the tracks under the pointer, which has not moved.
            assert_ne!(drop_of(&app, panel, cx), first);
            assert_eq!(drop_of(&app, panel, cx).map(|(gap, _)| gap), Some(24));
        }
        cx.update_window(window, |_, window, cx| window.press("escape", cx)).unwrap();
        cursor_after(cx, window, [release_at(near_end)]);

        // Returns of the Mixer are always in view.
        if panel == TrackPanel::Mixer {
            app.update(cx, |a, _| a.mixer.scroll_x = 0.0);
            cursor_after(cx, window, press(ret));
            cursor_after(cx, window, [drag_to(ret + point(px(9.0), px(0.0)), false)]);
            frames(3, window, cx);
            assert_eq!(app.read_with(cx, |a, _| scroll(a).0), 0.0);
        }
    }
}

/// The panels show the end of what is left, without having been scrolled there.
#[gpui_kit::test]
fn a_track_lands_where_the_line_is_after_the_tracks_got_shorter(cx: &mut TestAppContext) {
    let delete: fn(&mut TestApp) = |a| {
        for id in ids(&a.project.tracks[21..]) {
            a.project.remove_track(id);
        }
    };
    let fold: fn(&mut TestApp) = |a| a.project.tracks[5].automation_expanded = false;
    for (panel, get_shorter) in
        [(TrackPanel::Arrangement, delete), (TrackPanel::Arrangement, fold), (TrackPanel::Mixer, delete)]
    {
        let (window, app, tracks, _) = open(24, 1, cx);
        app.update(cx, |a, cx| {
            let track = &mut a.project.tracks[5];
            track.automation_expanded = true;
            for param in [MixerParam::Volume, MixerParam::Pan] {
                let target = AutomationTarget::Mixer(param);
                track.automation.push(AutomationLane::new(target, "", param.value_kind(), 0.5));
            }
            a.set_arrangement_scroll_y(f32::INFINITY);
            a.set_mixer_scroll_x(f32::INFINITY);
            a.notify_all(cx);
        });
        frames(1, window, cx);
        app.update(cx, |a, cx| {
            let before = (a.arrangement_scroll_y(), a.mixer_scroll_x());
            get_shorter(a);
            a.notify_all(cx);
            let after = (a.arrangement_scroll_y(), a.mixer_scroll_x());
            match panel {
                TrackPanel::Arrangement => assert!(after.0 < before.0),
                TrackPanel::Mixer => assert!(after.1 < before.1),
            }
        });
        frames(1, window, cx);

        // What is drawn, not what the app thinks.
        let line_at = |a: &TestApp, id| {
            let at = on_track(a, panel, id, 0.0);
            match panel {
                TrackPanel::Arrangement => f32::from(at.y - a.arrangement.bounds.get().top()),
                TrackPanel::Mixer => f32::from(at.x) - a.overlay_layout.borrow().mixer_scroll_clip.x,
            }
        };
        let (from, over) = (tracks[20], tracks[18]);
        let (start, to, edge) = app.read_with(cx, |a, _| {
            (on_track(a, panel, from, 0.1), on_track(a, panel, over, 0.2), line_at(a, over))
        });
        cursor_after(cx, window, press(start));
        cursor_after(cx, window, [drag_to(to, false)]);
        let (gap, line) = drop_of(&app, panel, cx).unwrap();
        assert_eq!(gap, 18, "{panel:?}");
        assert!((edge - line).abs() <= theme().stroke.thick, "{panel:?}: {line} for {edge}");
        cursor_after(cx, window, [release_at(to)]);
        app.read_with(cx, |a, _| {
            assert_eq!(a.project.selected_track, from, "{panel:?}: pressed another track");
            assert_eq!(a.project.tracks[18].id, from, "{panel:?}");
        });
    }
}

#[gpui_kit::test]
fn shortcuts_move_the_selected_track(cx: &mut TestAppContext) {
    let (window, app, tracks, returns) = open(3, 2, cx);
    let [a, b, c] = tracks[..] else { unreachable!() };
    let mut after = |selected: TrackId, key: &str| {
        app.update(cx, |a, cx| a.select_track(selected, cx));
        cx.update_window(window, |_, window, cx| window.press(key, cx)).unwrap();
        cx.run_until_parked();
        app.read_with(cx, |a, _| {
            assert_eq!(a.project.selected_track, selected);
            (ids(&a.project.tracks), ids(&a.project.returns), a.history.undo_labels().count())
        })
    };
    assert_eq!(after(a, "alt-up"), (vec![a, b, c], returns.clone(), 0));
    assert_eq!(after(a, "alt-down"), (vec![b, a, c], returns.clone(), 1));
    assert_eq!(after(a, "alt-down"), (vec![b, c, a], returns.clone(), 2));
    assert_eq!(after(a, "alt-down"), (vec![b, c, a], returns.clone(), 2));
    assert_eq!(after(c, "alt-up"), (vec![c, b, a], returns.clone(), 3));
    let turned = vec![returns[1], returns[0]];
    assert_eq!(after(returns[1], "alt-up"), (vec![c, b, a], turned.clone(), 4));
    assert_eq!(after(Project::MASTER_ID, "alt-up"), (vec![c, b, a], turned, 4));
}

#[gpui_kit::test]
fn commands_are_there_for_moves_that_are_possible(cx: &mut TestAppContext) {
    use TrackMove::{Bottom, Down, Top, Up};

    let (_window, app, tracks, returns) = open(3, 1, cx);
    app.update(cx, |a, cx| {
        let possible = |a: &TestApp, id| {
            TrackMove::ALL.into_iter().filter(|to| to.is_possible(&a.project, id)).collect::<Vec<_>>()
        };
        assert_eq!(possible(a, tracks[0]), [Down, Bottom]);
        assert_eq!(possible(a, tracks[1]), [Up, Down, Top, Bottom]);
        assert_eq!(possible(a, tracks[2]), [Up, Top]);
        assert_eq!(possible(a, returns[0]), []);
        assert_eq!(possible(a, Project::MASTER_ID), []);
        let palette_size = |a: &mut TestApp, id| {
            a.project.select_track(id);
            build_palette_model(a).commands.iter().map(Vec::len).sum::<usize>()
        };
        let middle = palette_size(a, tracks[1]);
        assert_eq!([palette_size(a, tracks[0]), palette_size(a, tracks[2])], [middle - 2; 2]);

        // On the track clicked, whichever is selected.
        a.select_track(tracks[1], cx);
        a.move_track_to(tracks[0], Bottom, cx);
        assert_eq!(ids(&a.project.tracks), [tracks[1], tracks[2], tracks[0]]);
        a.move_track_to(tracks[0], Top, cx);
        assert_eq!(ids(&a.project.tracks), tracks);

        // Not while something is dragged.
        a.drag.state = Some(DragState::Bpm {
            start_bpm: 120.0,
            start_y: px(0.0),
        });
        a.move_track_to(tracks[0], Down, cx);
        assert_eq!(ids(&a.project.tracks), tracks);
    });
}

#[gpui_kit::test]
fn undo_and_redo_show_the_moved_track(cx: &mut TestAppContext) {
    let (window, app, tracks, _) = open(24, 1, cx);
    let is_in_view = |a: &TestApp| {
        PANELS.map(|panel| {
            let at = on_track(a, panel, tracks[0], 0.5);
            match panel {
                TrackPanel::Arrangement => a.arrangement.bounds.get().contains(&at),
                TrackPanel::Mixer => {
                    let clip = a.overlay_layout.borrow().mixer_scroll_clip;
                    (clip.x..clip.x + clip.w).contains(&f32::from(at.x))
                }
            }
        })
    };
    app.update(cx, |a, cx| {
        assert_eq!(is_in_view(a), [true; 2]);
        a.move_track_to(tracks[0], TrackMove::Bottom, cx);
        assert_eq!(is_in_view(a), [true; 2]);
        for step in [DawApp::undo, DawApp::redo] {
            a.select_track(tracks[7], cx);
            step(a, cx);
            assert_eq!(a.project.selected_track, tracks[0]);
            assert_eq!(is_in_view(a), [true; 2]);
        }
        // What is in view already does not move.
        let scroll = a.mixer.scroll_x;
        a.move_track_to(tracks[0], TrackMove::Up, cx);
        assert_eq!(a.mixer.scroll_x, scroll);
    });
    frames(1, window, cx);
}

#[gpui_kit::test]
fn a_time_selection_stays_on_its_tracks_or_goes(cx: &mut TestAppContext) {
    let (_window, app, tracks, returns) = open(5, 2, cx);
    app.update(cx, |a, cx| {
        let mut after = |ends: (usize, usize), id: TrackId, gap: usize| {
            let sel = TimeSelection::range(tracks[ends.0], tracks[ends.1], 2.0, 4.0);
            a.selection.time = Some(sel);
            a.move_track(id, gap, cx);
            let left = a.selection.time.map(|sel| {
                assert_eq!((sel.anchor_beat, sel.head_beat), (2.0, 4.0));
                let mut covered = a.time_selection_track_ids(&sel);
                let is_down = covered[0] == sel.track_id;
                covered.sort();
                (covered, is_down)
            });
            a.undo(cx);
            left
        };
        let same = |range: std::ops::RangeInclusive<usize>, is_down| Some((tracks[range].to_vec(), is_down));
        // Within the selection, one end of it to the other.
        assert_eq!(after((1, 3), tracks[1], 4), same(1..=3, true));
        assert_eq!(after((3, 1), tracks[1], 4), same(1..=3, false));
        // Outside of it, and across it.
        assert_eq!(after((1, 2), tracks[4], 3), same(1..=2, true));
        assert_eq!(after((1, 2), tracks[4], 0), same(1..=2, true));
        assert_eq!(after((2, 2), tracks[2], 0), same(2..=2, true));
        assert_eq!(after((1, 3), returns[1], 0), same(1..=3, true));
        // Into it, and out of it.
        assert_eq!(after((1, 3), tracks[4], 2), None);
        assert_eq!(after((1, 3), tracks[2], 0), None);
    });
}

#[gpui_kit::test]
fn undoing_a_recording_leaves_a_track_where_it_was_moved(cx: &mut TestAppContext) {
    let (_window, app, tracks, _) = open(3, 0, cx);
    app.update(cx, |a, cx| {
        a.project.track_mut(tracks[0]).unwrap().armed = true;
        a.engine = Some(daw_engine::AudioEngine::start_offline(48_000, 512));
        a.sync_engine(cx);
        a.toggle_record(cx);
        a.move_track_to(tracks[0], TrackMove::Bottom, cx);
        let mut out = vec![0.0; 1024];
        for _ in 0..200 {
            a.engine.as_mut().unwrap().process_offline(&mut out, 2);
        }
        a.transport = a.engine.as_mut().unwrap().transport();
        a.stop_recording(cx);
        assert_eq!(a.project.tracks[2].clips.len(), 1);
        a.undo(cx);
        assert!(a.project.tracks[2].clips.is_empty());
        assert_eq!(ids(&a.project.tracks), [tracks[1], tracks[2], tracks[0]]);
        a.undo(cx);
        assert_eq!(ids(&a.project.tracks), tracks);
    });
}

#[gpui_kit::test]
fn moving_a_track_keeps_following_the_playhead(cx: &mut TestAppContext) {
    let (_window, app, tracks, _) = open(3, 0, cx);
    app.update(cx, |a, cx| {
        a.settings.follow_playback = true;
        a.play_from_insert_marker(cx);
        a.add_midi_clip(tracks[0], 0.0, cx);
        a.resume_follow();
        a.move_track_to(tracks[0], TrackMove::Bottom, cx);
        a.undo(cx);
        assert!(!a.follow_is_paused());
    });
}

fn press_with(at: Point<Pixels>, modifiers: Modifiers) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 1,
        modifiers,
        ..Default::default()
    })
}

#[gpui_kit::test]
fn clicks_select_several_tracks(cx: &mut TestAppContext) {
    let (window, app, tracks, returns) = open(4, 1, cx);
    let all = [&tracks[..], &returns[..]].concat();
    let shift = Modifiers { shift: true, ..Default::default() };
    let (plain, cmd) = (Modifiers::default(), secondary());
    for panel in PANELS {
        let mut after = |place: usize, modifiers: Modifiers| -> (usize, Vec<usize>) {
            let at = app.read_with(cx, |a, _| on_track(a, panel, all[place], 0.1));
            cursor_after(cx, window, [move_to(at), press_with(at, modifiers), release_at(at)]);
            app.read_with(cx, |a, _| {
                let shown = all.iter().position(|id| *id == a.project.selected_track).unwrap();
                (shown, (0..5).filter(|i| a.project.is_track_selected(all[*i])).collect())
            })
        };
        assert_eq!(after(1, plain), (1, vec![1]), "{panel:?}");
        assert_eq!(after(3, shift), (1, vec![1, 2, 3]));
        assert_eq!(after(0, shift), (1, vec![0, 1]), "from the same one again");
        assert_eq!(after(4, cmd), (4, vec![0, 1, 4]));
        assert_eq!(after(0, cmd), (4, vec![1, 4]));
        assert_eq!(after(4, cmd), (1, vec![1]), "another one is shown");
        assert_eq!(after(1, cmd), (1, vec![1]), "never none");
        assert_eq!(after(2, cmd), (2, vec![1, 2]));
        assert_eq!(after(1, plain), (1, vec![1]), "a click leaves one of several");
    }
}

#[gpui_kit::test]
fn selected_tracks_are_dragged_together(cx: &mut TestAppContext) {
    let (window, app, tracks, returns) = open(4, 2, cx);
    let [a, b, c, d] = tracks[..] else { unreachable!() };
    for panel in PANELS {
        app.update(cx, |app, cx| app.select_tracks(a, [c, returns[0]].into(), cx));
        frames(1, window, cx);
        let (start, to) =
            app.read_with(cx, |app, _| (on_track(app, panel, c, 0.1), on_track(app, panel, d, 0.7)));
        cursor_after(cx, window, press(start));
        cursor_after(cx, window, [drag_to(to, false)]);
        assert_eq!(drop_of(&app, panel, cx).map(|(gap, _)| gap), Some(4), "{panel:?}");
        cursor_after(cx, window, [release_at(to)]);
        app.update(cx, |app, cx| {
            assert_eq!(ids(&app.project.tracks), [b, d, a, c], "{panel:?}");
            assert_eq!(ids(&app.project.returns), returns);
            assert_eq!(app.project.selected_tracks(), [a, c, returns[0]]);
            app.undo(cx);
            assert_eq!(ids(&app.project.tracks), tracks);
            assert_eq!(app.project.selected_tracks(), [a, c, returns[0]]);
        });
    }
    // By key, they stay apart.
    app.update(cx, |app, cx| app.select_tracks(a, [c].into(), cx));
    cx.update_window(window, |_, window, cx| window.press("alt-down", cx)).unwrap();
    app.read_with(cx, |app, _| assert_eq!(ids(&app.project.tracks), [b, a, d, c]));
}
