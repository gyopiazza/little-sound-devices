//! The parts of the overlay on layers that are in no window.

use daw_core::{
    AutomationPoint, AutomationTarget, AutomationValueKind, ChannelLevel, TrackId,
};
use parking_lot::MutexGuard;

use super::super::{AutomatedControl, ScopeSlot};
use super::*;
use objc2_core_graphics::CGPath;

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

fn style() -> OverlayStyle {
    let digits = DigitStyle { color: 0, size: 12.0, weight: 400.0 };
    OverlayStyle {
        playhead: 0,
        preview_playhead: 0,
        playhead_w: 1.5,
        playhead_cap: (8.0, 6.0),
        time: digits,
        bars: digits,
        meter_low: 0x00FF00,
        meter_mid: 0xFFFF00,
        meter_high: 0xFF0000,
        meter_peak_opacity: 0.5,
        meter_gap: 1.5,
        meter_held_h: 1.0,
        scope: 0xFFFFFF,
        scope_w: 1.0,
        knob: KnobStyle {
            lit: 0x00FF00,
            hand: 0xFFFFFF,
            line_w: 2.0,
            scale_radius: 13.0,
            scale_angles: (-2.0, 2.0),
            hand_radii: (4.0, 10.0),
        },
        fader: FaderStyle {
            cap: 0xFFFFFF,
            edge: 0,
            cap_h: 10.0,
            inset: 1.0,
            radius: 2.0,
            border: 1.0,
            grip: (8.0, 2.0),
        },
    }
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
    let (low, high) = (style().meter_low, style().meter_high);
    let style = MeterStyle::new(&style());
    let mut strip = MeterStrip::new(&root);
    // 0 dB is 100 above the bottom, -20 dB is 50.
    let slot = |id, x| MeterSlot {
        source: MeterSource::Track(TrackId(id)),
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

fn number(layer: &CALayer, key: &'static NSString) -> f64 {
    let value = layer.valueForKeyPath(key).unwrap();
    value.downcast::<NSNumber>().unwrap().as_f64()
}

fn glides(layer: &CALayer, key: &'static NSString) -> bool {
    unsafe { layer.animationForKey(key) }.is_some()
}

/// Controls of a parameter that goes from 0 to 1 in four beats and is left at 0.25.
fn automated(looks: &[AutomatedLook]) -> OverlayLayout {
    let (device_id, param_id) = (DeviceId(1), 7);
    let target = AutomationTarget::Device { device_id, param_id };
    let mut lane = AutomationLane::new(target, "Param", AutomationValueKind::Continuous, 0.0);
    lane.points = [(0.0, 0.0), (4.0, 1.0)]
        .map(|(beat, value)| AutomationPoint { beat, value, curve: 0.0 })
        .to_vec();
    let lane = Arc::new(lane);
    let control = |(idx, look): (usize, &AutomatedLook)| AutomatedControl {
        device_id,
        param_id,
        look: *look,
        bounds: rect(20.0 + 40.0 * idx as f32, 110.0, 28.0, 110.0),
        opacity: 1.0,
        lane: Arc::clone(&lane),
        resting: 0.25,
    };
    OverlayLayout {
        devices_clip: rect(10.0, 100.0, 300.0, 150.0),
        automated_controls: looks.iter().enumerate().map(control).collect(),
        ..OverlayLayout::default()
    }
}

#[test]
fn automated_controls_glide_with_the_playhead_and_rest_where_the_plugin_is() {
    let _turn = one_at_a_time();
    let root = CALayer::new();
    let mut controls = AutomatedControls::new(&root, &style());
    let knob = |bipolar| AutomatedLook::Knob { bipolar };
    let mut layout = automated(&[knob(false), knob(true), AutomatedLook::Fader]);
    let mut playing = target(true);
    playing.steps = vec![GlideStep { secs: GLIDE_SECS, from: 2.0, to: 3.0 }];
    let go = PlayheadMove { target: &playing, keep_glide: false, cancel_glide: false };
    let keep = PlayheadMove { keep_glide: true, ..go };

    assert!(commit(|c| controls.update(&layout, None, c)));
    let clip = &sublayers(&root)[0];
    let shown = sublayers(clip);
    assert_eq!(frame(&shown[1]), (50.0, 10.0, 28.0, 110.0));
    let (plain, bipolar) = (sublayers(&shown[0]), sublayers(&shown[1]));
    let cap = &sublayers(&shown[2])[0];
    let (start, end) = (ns_string!("strokeStart"), ns_string!("strokeEnd"));
    let turn = ns_string!("transform.rotation.z");
    let lit = |part: &CALayer| (number(part, start), number(part, end));
    assert_eq!((lit(&plain[0]), lit(&bipolar[0])), ((0.0, 0.25), (0.25, 0.5)));
    assert!((number(&plain[1], turn) + 1.0).abs() < 1e-6);
    assert_eq!(frame(cap), (1.0, 75.0, 26.0, 10.0));
    assert!(!commit(|c| controls.update(&layout, None, c)));

    assert!(commit(|c| controls.update(&layout, Some(&go), c)));
    assert_eq!((lit(&plain[0]), lit(&bipolar[0])), ((0.0, 0.75), (0.5, 0.75)));
    assert!((number(&plain[1], turn) - 1.0).abs() < 1e-6);
    assert!(glides(&plain[0], end) && glides(&plain[1], turn) && glides(cap, ns_string!("position.y")));

    // Scrolling moves them along without starting the glide again.
    assert!(!commit(|c| controls.update(&layout, Some(&keep), c)));
    layout.automated_controls.iter_mut().for_each(|control| control.bounds.x -= 5.0);
    assert!(commit(|c| controls.update(&layout, Some(&keep), c)));
    assert_eq!(frame(&shown[1]).0, 45.0);
    assert!(glides(&plain[0], end));

    layout.automated_controls.iter_mut().for_each(|control| control.resting = 0.6);
    assert!(commit(|c| controls.update(&layout, None, c)));
    assert!((number(&plain[0], end) - 0.6).abs() < 1e-6);
    assert!(!glides(&plain[0], end) && !glides(cap, ns_string!("position.y")));

    // Where the lane is flat, nothing has to be done.
    playing.steps = vec![GlideStep { secs: GLIDE_SECS, from: 5.0, to: 6.0 }];
    let go = PlayheadMove { target: &playing, keep_glide: false, cancel_glide: false };
    assert!(commit(|c| controls.update(&layout, Some(&go), c)));
    assert!(!commit(|c| controls.update(&layout, Some(&go), c)));
    assert!(!glides(&plain[0], end));

    layout.automated_controls.truncate(1);
    commit(|c| controls.update(&layout, None, c));
    assert_eq!(sublayers(clip).len(), 1);
    layout.automated_controls.clear();
    commit(|c| controls.update(&layout, None, c));
    assert!(clip.isHidden());
}

#[test]
fn a_scope_draws_what_a_device_puts_out_until_it_stops() {
    let _turn = one_at_a_time();
    let root = CALayer::new();
    let source = Arc::new(Scopes::new(1));
    let mut scopes = DeviceScopes::new(&root, &style(), Arc::clone(&source));
    let slot = ScopeSlot { device_id: DeviceId(3), bounds: rect(20.0, 110.0, 100.0, 40.0) };
    let mut layout = OverlayLayout {
        devices_clip: rect(10.0, 100.0, 300.0, 150.0),
        ..OverlayLayout::default()
    };
    assert!(!scopes.is_in_view(&layout));
    layout.device_scopes.push(slot);
    assert!(scopes.is_in_view(&layout));
    assert!(commit(|c| scopes.show(&layout, true, c)));
    let trace = &sublayers(&sublayers(&root)[0])[0];
    assert_eq!(frame(trace), (10.0, 10.0, 100.0, 40.0));
    let line = sublayers(trace)[0].clone().downcast::<CAShapeLayer>().unwrap();
    let height = || CGPath::bounding_box(line.path().as_deref()).size.height;
    assert_eq!(height(), 0.0);
    assert!(!scopes.read() && !commit(|c| scopes.show(&layout, false, c)));

    // Quiet, but it is the shape that counts.
    let wave: Vec<f32> = (0..4096).map(|i| 0.1 * (i as f32 * 0.05).sin()).collect();
    source.write(0, DeviceId(3), &wave, &wave);
    assert!(scopes.read());
    assert!(commit(|c| scopes.show(&layout, false, c)));
    assert!((height() - 36.0).abs() < 0.5, "{}", height());
    assert!(!commit(|c| scopes.show(&layout, false, c)), "nothing new");

    let reads = (0..100).take_while(|_| scopes.read()).count();
    assert!((3..20).contains(&reads), "{reads}");
    assert!(commit(|c| scopes.show(&layout, false, c)));
    assert_eq!(height(), 0.0);

    layout.device_scopes.clear();
    commit(|c| scopes.show(&layout, false, c));
    assert!(sublayers(&root)[0].isHidden());
}
