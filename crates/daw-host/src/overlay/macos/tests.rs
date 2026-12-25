//! The parts of the overlay on layers that are in no window.

use daw_core::ChannelLevel;
use parking_lot::MutexGuard;

use super::*;

const SCALE: f64 = 2.0;
/// Core Animation removes a glide that is over, so glides outlast the tests.
const GLIDE_SECS: f64 = 600.0;

/// Held for the whole of a test. The app updates the overlay on the main thread only; with
/// commits on several threads at once, Core Animation drops animations of layers in no window.
pub(super) struct Turn {
    _guard: MutexGuard<'static, ()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        // Otherwise done when the thread ends, during the turn of another.
        CATransaction::flush();
    }
}

pub(super) fn one_at_a_time() -> Turn {
    static TURN: Mutex<()> = Mutex::new(());
    Turn { _guard: TURN.lock() }
}

fn linear() -> Retained<CAMediaTimingFunction> {
    CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionLinear })
}

/// Run one update. Returns whether it changed anything.
fn commit(update: impl FnOnce(&mut Commit)) -> bool {
    let linear = linear();
    let mut commit = Commit::new(&linear, SCALE);
    update(&mut commit);
    commit.finish()
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> OverlayRect {
    OverlayRect { x, y, w, h }
}

fn sublayers(layer: &CALayer) -> Vec<Retained<CALayer>> {
    unsafe { layer.sublayers() }.map(|layers| layers.to_vec()).unwrap_or_default()
}

fn frame(layer: &CALayer) -> (f64, f64, f64, f64) {
    let f = layer.frame();
    (f.origin.x, f.origin.y, f.size.width, f.size.height)
}

fn is_gliding(layer: &CALayer) -> bool {
    unsafe { layer.animationForKey(ns_string!("position")) }.is_some()
}

/// A lane 100 wide where the playhead goes from `from` to `to`.
fn lane(from: f64, to: f64, scroll_x: f32) -> Option<LanePath> {
    let rect = rect(10.0, 20.0, 100.0, 50.0);
    let geometry = LaneGeometry { px_per_beat: 10.0, scroll_x, h: rect.h, start_beat: 0.0 };
    let path = vec![GlideStep { secs: GLIDE_SECS, from, to }];
    Some(LanePath { rect, geometry, path })
}

fn target(moving: bool) -> PlayheadTarget {
    PlayheadTarget {
        current_beat: 0.0,
        current_secs: 0.0,
        steps: Vec::new(),
        glide_duration_secs: if moving { GLIDE_SECS } else { 0.0 },
        clamped_to_stop: false,
    }
}

#[test]
fn a_playhead_shows_glides_and_stops() {
    let _turn = one_at_a_time();
    let root = CALayer::new();
    let mut playhead = PlayheadLane::new(&root, &cg_color(0xFFFFFF), 1.5, Some((8.0, 6.0)));
    let clip = &sublayers(&root)[0];
    let marks = sublayers(clip);
    let (line, cap) = (&marks[0], &marks[1]);
    assert!(clip.isHidden());

    let (moving, still) = (target(true), target(false));
    let go = PlayheadMove { target: &moving, keep_glide: false, cancel_glide: false };
    let keep = PlayheadMove { keep_glide: true, ..go };
    assert!(commit(|c| playhead.update(lane(40.0, 50.0, 0.0), &go, c)));
    assert_eq!(frame(clip), (10.0, 20.0, 100.0, 50.0));
    assert!(!clip.isHidden() && !line.isHidden() && !cap.isHidden());
    assert!(is_gliding(line) && is_gliding(cap));
    assert_eq!(frame(line), (49.25, 0.0, 1.5, 50.0));
    assert_eq!(frame(cap), (46.0, 0.0, 8.0, 6.0));

    // Changes elsewhere in the window leave the glide alone; scrolling does not.
    assert!(!commit(|c| playhead.update(lane(45.0, 55.0, 0.0), &keep, c)));
    assert!(commit(|c| playhead.update(lane(35.0, 45.0, 10.0), &keep, c)));
    assert_eq!(frame(cap).0, 41.0);

    let stop = PlayheadMove { target: &still, keep_glide: false, cancel_glide: true };
    assert!(commit(|c| playhead.update(lane(45.0, 45.0, 10.0), &stop, c)));
    assert!(!is_gliding(line) && !is_gliding(cap));
}

#[test]
fn a_playhead_out_of_view_is_hidden_and_starts_again_when_back() {
    let _turn = one_at_a_time();
    let root = CALayer::new();
    let mut playhead = PlayheadLane::new(&root, &cg_color(0xFFFFFF), 1.5, None);
    let clip = &sublayers(&root)[0];
    let line = &sublayers(clip)[0];
    let moving = target(true);
    let keep = PlayheadMove { target: &moving, keep_glide: true, cancel_glide: false };

    commit(|c| playhead.update(lane(-50.0, -40.0, 0.0), &keep, c));
    assert!(line.isHidden());
    commit(|c| playhead.start_glide(lane(0.0, 10.0, 0.0), &moving, c));
    assert!(!is_gliding(line), "nothing glides before it shows");

    commit(|c| playhead.update(lane(0.0, 10.0, 0.0), &keep, c));
    assert!(!line.isHidden() && is_gliding(line));
    commit(|c| playhead.update(None, &keep, c));
    assert!(clip.isHidden());
    commit(|c| playhead.update(lane(60.0, 70.0, 0.0), &keep, c));
    assert!(!clip.isHidden());
    assert_eq!(frame(line).0, 69.25);
}

#[test]
fn a_readout_centres_its_digits_and_changes_only_with_them() {
    let _turn = one_at_a_time();
    let root = CALayer::new();
    let atlas = DigitAtlas::new(SCALE, &DigitStyle { color: 0xFFFFFF, size: 12.0, weight: 500.0 });
    let mut readout = Readout::new(&root, 4, atlas);
    let place = rect(5.0, 5.0, 80.0, 20.0);
    assert!(commit(|c| readout.update(place, &[1, 11, 2], c)));
    assert!(!commit(|c| readout.update(place, &[1, 11, 2], c)));

    let container = &sublayers(&root)[0];
    let digits = sublayers(container);
    let shown: Vec<_> = digits.iter().map(|digit| !digit.isHidden()).collect();
    assert_eq!(shown, [true, true, true, false]);
    let (first, last) = (frame(&digits[0]), frame(&digits[2]));
    assert!((first.0 + last.0 + last.2 - 80.0).abs() < 2.0, "{first:?} {last:?}");

    assert!(commit(|c| readout.update(OverlayRect::default(), &[1, 11, 2], c)));
    assert!(container.isHidden());
}

#[test]
fn meters_show_the_level_at_once_and_spare_ones_are_hidden() {
    let _turn = one_at_a_time();
    let root = CALayer::new();
    let (low, high) = (0x00FF00, 0xFF0000);
    let digits = DigitStyle { color: 0, size: 12.0, weight: 400.0 };
    let style = MeterStyle::new(&OverlayStyle {
        playhead: 0,
        preview_playhead: 0,
        playhead_w: 1.5,
        playhead_cap: (8.0, 6.0),
        time: digits,
        bars: digits,
        meter_low: low,
        meter_mid: 0xFFFF00,
        meter_high: high,
        meter_peak_opacity: 0.5,
        meter_gap: 1.5,
        meter_held_h: 1.0,
    });
    let mut strip = MeterStrip::new(&root);
    // 0 dB is 100 above the bottom, -20 dB is 50.
    let slot = |id, x| MeterSlot {
        id: TrackId(id),
        kind: MeterSlotKind::Track,
        bounds: rect(x, 10.0, 11.5, 115.0),
        clipped_to_scroll: true,
    };
    let levels = |left, right| MeterSnapshot {
        track_meters: [1, 2].map(|id| (TrackId(id), MeterLevel { left, right })).to_vec(),
        ..Default::default()
    };
    let level = |peak, held, rms| ChannelLevel { peak, held, rms };
    let place = rect(0.0, 10.0, 200.0, 115.0);
    let both = [slot(1, 20.0), slot(2, 40.0)];
    let played = levels(level(0.1, 1.0, 0.01), level(1.0, 1.0, 0.1));
    commit(|c| strip.update(place, both.iter(), &played, &style, false, c));
    let clip = &sublayers(&root)[0];
    let meters = sublayers(clip);
    assert_eq!(meters.len(), 2);
    assert_eq!(frame(&meters[1]), (40.0, 0.0, 11.5, 115.0));
    let parts = sublayers(&meters[0]);
    assert_eq!(parts.len(), 6);
    let tops = || parts.iter().map(|part| frame(part).1).collect::<Vec<_>>();
    assert_eq!(tops(), [65.0, 100.0, 15.0, 15.0, 65.0, 15.0]);
    assert_eq!(frame(&parts[3]), (6.5, 15.0, 5.0, 115.0));
    assert_eq!(frame(&parts[2]), (0.0, 15.0, 5.0, 1.0));
    assert!(parts.iter().all(|part| !is_gliding(part)));

    // A peak that clipped stays red as long as it is held.
    let color = |part: &CALayer| part.backgroundColor().unwrap();
    let is = |part, hex| CGColor::equal_to_color(Some(&color(part)), Some(&cg_color(hex)));
    assert!(is(&parts[0], low) && is(&parts[2], high) && is(&parts[3], high));

    let quiet = levels(ChannelLevel::default(), ChannelLevel::default());
    assert!(!commit(|c| strip.update(place, both.iter(), &quiet, &style, true, c)));
    commit(|c| strip.update(place, both[..1].iter(), &quiet, &style, false, c));
    assert_eq!(tops(), [115.0; 6], "below what the meter shows");
    assert!(!commit(|c| strip.update(place, both[..1].iter(), &quiet, &style, false, c)));
    assert!(!meters[0].isHidden() && meters[1].isHidden());

    commit(|c| strip.update(place, [].iter(), &quiet, &style, false, c));
    assert!(clip.isHidden());
}

#[test]
fn live_views_run_while_in_view_and_until_all_are_silent() {
    struct View {
        in_view: bool,
        active: bool,
        reads: Rc<std::cell::Cell<usize>>,
    }
    impl LiveView for View {
        fn is_in_view(&self, _: &OverlayLayout) -> bool {
            self.in_view
        }
        fn read(&mut self) -> bool {
            self.reads.set(self.reads.get() + 1);
            self.active
        }
        fn show(&mut self, _: &OverlayLayout, _: bool, _: &mut Commit) {}
    }
    let layout = OverlayLayout::default();
    for (first, second) in [(false, false), (false, true), (true, false), (true, true)] {
        let reads = Rc::default();
        let view = |on| -> Box<dyn LiveView> {
            Box::new(View { in_view: on, active: on, reads: Rc::clone(&reads) })
        };
        let mut views = LiveViews(vec![view(first), view(second)]);
        assert_eq!(views.is_in_view(&layout), first || second);
        assert_eq!(views.read(), first || second);
        assert_eq!(reads.get(), 2, "every view reads, whatever the others do");
    }
}
