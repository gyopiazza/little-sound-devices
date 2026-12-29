//! The knobs and faders that automation moves.
//!
//! Where automation goes is known in advance, just like where the playhead goes, so they glide
//! from one slow tick to the next as well and do not need the clock of the live views.

use super::*;

/// Between the values a glide goes through.
const FRAME_SECS: f64 = 1.0 / 30.0;
/// Smaller changes are not visible.
const STILL: f32 = 1e-4;

pub(super) struct ControlStyle {
    lit: CFRetained<CGColor>,
    hand: CFRetained<CGColor>,
    cap: CFRetained<CGColor>,
    edge: CFRetained<CGColor>,
    knob: KnobStyle,
    fader: FaderStyle,
}

/// The values of a parameter until the next tick, and when in that time it has them.
struct Glide {
    secs: f64,
    frames: Vec<(f64, f32)>,
}

impl Glide {
    /// `steps` are in beats.
    fn new(lane: &AutomationLane, steps: &[GlideStep]) -> Self {
        let secs: f64 = steps.iter().map(|step| step.secs).sum();
        let mut frames = Vec::new();
        let mut elapsed = 0.0;
        for step in steps {
            let count = (step.secs / FRAME_SECS).ceil().max(1.0) as usize;
            // Two values at the same time make a jump.
            for frame in 0..=count {
                let share = frame as f64 / count as f64;
                let time = if secs > 0.0 { (elapsed + step.secs * share) / secs } else { 1.0 };
                let beat = step.from + (step.to - step.from) * share;
                frames.push((time.min(1.0), lane.display_value_at(beat, 0.0)));
            }
            elapsed += step.secs;
        }
        Self { secs, frames }
    }

    fn last(&self) -> f32 {
        self.frames.last().map_or(0.0, |(_, value)| *value)
    }

    fn is_still(&self) -> bool {
        let last = self.last();
        self.frames.iter().all(|(_, value)| (value - last).abs() < STILL)
    }
}

/// A number of a layer that follows from the value of the parameter.
struct Moving {
    layer: Retained<CALayer>,
    /// Path of the number, which is also the name of its animation.
    key: &'static NSString,
    number: Box<dyn Fn(f32) -> f64>,
}

impl Moving {
    fn number(&self, value: f32) -> Retained<NSNumber> {
        NSNumber::new_f64((self.number)(value))
    }

    /// Call with implicit actions disabled.
    fn set(&self, value: f32) {
        self.layer.removeAnimationForKey(self.key);
        // SAFETY: all the keys are of numbers.
        unsafe { self.layer.setValue_forKeyPath(Some(&self.number(value)), self.key) };
    }

    /// Likewise.
    fn glide(&self, glide: &Glide, linear: &CAMediaTimingFunction) {
        self.set(glide.last());
        let values: Vec<_> = glide.frames.iter().map(|(_, value)| self.number(*value)).collect();
        let times: Vec<_> = glide.frames.iter().map(|(time, _)| NSNumber::new_f64(*time)).collect();
        let anim = CAKeyframeAnimation::animationWithKeyPath(Some(self.key));
        let values = NSArray::from_retained_slice(&values);
        // SAFETY: as in `set`.
        unsafe { anim.setValues(Some(values.cast_unchecked())) };
        anim.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
        anim.setDuration(glide.secs);
        anim.setTimingFunction(Some(linear));
        self.layer.addAnimation_forKey(&anim, Some(self.key));
    }
}

/// What the layers of a control were made for.
type Made = (DeviceId, u32, AutomatedLook, f32, f32);

struct Control {
    made: Made,
    container: Layer,
    opacity: f32,
    moving: Vec<Moving>,
    /// `None` during a glide.
    value: Option<f32>,
}

impl Control {
    fn new(parent: &CALayer, made: Made, style: &ControlStyle, commit: &mut Commit) -> Self {
        let container = Layer::new(parent);
        let (_, _, look, w, h) = made;
        let scale = commit.scale;
        let mut moving = Vec::new();
        commit.at_once(|| match look {
            AutomatedLook::Knob { bipolar } => {
                moving = add_knob(&container.layer, (w, h), bipolar, style, scale);
            }
            AutomatedLook::Fader => moving.push(add_fader(&container.layer, (w, h), style, scale)),
        });
        Self { made, container, opacity: 1.0, moving, value: None }
    }

    fn place(&mut self, value: f32, commit: &mut Commit) {
        if self.value.is_some_and(|shown| (shown - value).abs() < STILL) {
            return;
        }
        commit.at_once(|| self.moving.iter().for_each(|part| part.set(value)));
        self.value = Some(value);
    }

    fn glide(&mut self, glide: &Glide, commit: &mut Commit) {
        if glide.is_still() {
            return self.place(glide.last(), commit);
        }
        let linear = commit.linear;
        commit.at_once(|| self.moving.iter().for_each(|part| part.glide(glide, linear)));
        self.value = None;
    }
}

/// All automated controls in the Devices Panel.
pub(super) struct AutomatedControls {
    clip: Layer,
    controls: Vec<Control>,
    style: ControlStyle,
}

impl AutomatedControls {
    pub(super) fn new(root: &CALayer, style: &OverlayStyle) -> Self {
        let style = ControlStyle {
            lit: cg_color(style.knob.lit),
            hand: cg_color(style.knob.hand),
            cap: cg_color(style.fader.cap),
            edge: cg_color(style.fader.edge),
            knob: style.knob,
            fader: style.fader,
        };
        Self { clip: Layer::clip(root), controls: Vec::new(), style }
    }

    /// `playhead` is `None` while automation leaves the plugins alone.
    pub(super) fn update(
        &mut self,
        layout: &OverlayLayout,
        playhead: Option<&PlayheadMove>,
        commit: &mut Commit,
    ) {
        let slots = &layout.automated_controls;
        let view = if slots.is_empty() { OverlayRect::default() } else { layout.devices_clip };
        let shown = if self.clip.show_in(view, commit) { slots.len() } else { 0 };
        if self.controls.len() > shown {
            commit.at_once(|| {
                for control in self.controls.drain(shown..) {
                    control.container.layer.removeFromSuperlayer();
                }
            });
        }
        for (idx, slot) in slots[..shown].iter().enumerate() {
            let made = (slot.device_id, slot.param_id, slot.look, slot.bounds.w, slot.bounds.h);
            let is_new = self.controls.get(idx).is_none_or(|control| control.made != made);
            if is_new {
                let control = Control::new(&self.clip.layer, made, &self.style, commit);
                if idx == self.controls.len() {
                    self.controls.push(control);
                } else {
                    let old = std::mem::replace(&mut self.controls[idx], control);
                    commit.at_once(|| old.container.layer.removeFromSuperlayer());
                }
            }
            let control = &mut self.controls[idx];
            let (x, y) = (slot.bounds.x - view.x, slot.bounds.y - view.y);
            control.container.show_in(OverlayRect { x, y, ..slot.bounds }, commit);
            if control.opacity != slot.opacity {
                commit.at_once(|| control.container.layer.setOpacity(slot.opacity));
                control.opacity = slot.opacity;
            }

            match playhead {
                None => control.place(slot.resting, commit),
                // As with the playhead, changes elsewhere leave the glide alone.
                Some(playhead) if playhead.keep_glide && !is_new => {}
                Some(playhead) => {
                    let glide = Glide::new(&slot.lane, &playhead.target.steps);
                    if playhead.target.glide_duration_secs > 0.0 {
                        control.glide(&glide, commit);
                    } else {
                        control.place(glide.last(), commit);
                    }
                }
            }
        }
    }
}

/// Lines through `points`, `w` wide.
fn stroke(
    parent: &CALayer,
    size: (f32, f32),
    points: impl Iterator<Item = (f32, f32)>,
    w: f32,
    color: &CGColor,
    scale: f64,
) -> Retained<CALayer> {
    let path = CGMutablePath::new();
    for (idx, (x, y)) in points.enumerate() {
        let (x, y) = (f64::from(x), f64::from(y));
        // SAFETY: no transform is given.
        unsafe {
            if idx == 0 {
                CGMutablePath::move_to_point(Some(&path), std::ptr::null(), x, y);
            } else {
                CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), x, y);
            }
        }
    }
    let layer = CAShapeLayer::new();
    layer.setContentsScale(scale);
    layer.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(f64::from(size.0), f64::from(size.1))));
    layer.setPath(Some(&path));
    layer.setFillColor(None);
    layer.setStrokeColor(Some(color));
    layer.setLineWidth(f64::from(w));
    parent.addSublayer(&layer);
    Retained::into_super(layer)
}

fn add_knob(
    parent: &CALayer,
    size: (f32, f32),
    bipolar: bool,
    style: &ControlStyle,
    scale: f64,
) -> Vec<Moving> {
    /// Enough to look round.
    const LINES: usize = 64;
    let knob = style.knob;
    let (start, end) = knob.scale_angles;
    let center = (size.0 * 0.5, size.1 * 0.5);
    let arc = (0..=LINES).map(|i| {
        let angle = start + (end - start) * i as f32 / LINES as f32;
        (center.0 + knob.scale_radius * angle.sin(), center.1 - knob.scale_radius * angle.cos())
    });
    let lit = stroke(parent, size, arc, knob.line_w, &style.lit, scale);
    // Points up until it is turned.
    let (from, to) = knob.hand_radii;
    let line = [from, to].map(|radius| (center.0, center.1 - radius));
    let hand = stroke(parent, size, line.into_iter(), knob.line_w, &style.hand, scale);

    let origin = if bipolar { 0.5 } else { 0.0 };
    let part = |layer: &Retained<CALayer>, key, number: Box<dyn Fn(f32) -> f64>| Moving {
        layer: layer.clone(),
        key,
        number,
    };
    vec![
        part(&lit, ns_string!("strokeStart"), Box::new(move |v| f64::from(v.min(origin)))),
        part(&lit, ns_string!("strokeEnd"), Box::new(move |v| f64::from(v.max(origin)))),
        part(
            &hand,
            ns_string!("transform.rotation.z"),
            Box::new(move |v| f64::from(start + (end - start) * v)),
        ),
    ]
}

fn add_fader(parent: &CALayer, (w, h): (f32, f32), style: &ControlStyle, scale: f64) -> Moving {
    let fader = style.fader;
    let cap = CALayer::new();
    let cap_w = (w - 2.0 * fader.inset).max(0.0);
    cap.setFrame(snap_rect(fader.inset, 0.0, cap_w, fader.cap_h, scale));
    cap.setBackgroundColor(Some(&style.cap));
    cap.setCornerRadius(f64::from(fader.radius));
    cap.setBorderWidth(f64::from(fader.border));
    cap.setBorderColor(Some(&style.edge));
    let grip = CALayer::new();
    let (grip_w, grip_h) = fader.grip;
    let (x, y) = ((cap_w - grip_w) * 0.5, (fader.cap_h - grip_h) * 0.5);
    grip.setFrame(snap_rect(x, y, grip_w, grip_h, scale));
    grip.setBackgroundColor(Some(&style.edge));
    cap.addSublayer(&grip);
    parent.addSublayer(&cap);

    let travel = (h - fader.cap_h).max(0.0);
    Moving {
        layer: cap,
        key: ns_string!("position.y"),
        number: Box::new(move |v| f64::from((1.0 - v) * travel + fader.cap_h * 0.5)),
    }
}
