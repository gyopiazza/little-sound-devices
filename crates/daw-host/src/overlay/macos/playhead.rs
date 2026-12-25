//! Playheads that glide between ticks.

use super::*;

pub(super) struct PlayheadTracker {
    pub(super) last_playing: bool,
    pub(super) last_sample: u64,
    pub(super) anchor_sample: u64,
    pub(super) anchor_time: Instant,
}

impl PlayheadTracker {
    pub(super) fn new() -> Self {
        Self {
            last_playing: false,
            last_sample: 0,
            anchor_sample: 0,
            anchor_time: Instant::now(),
        }
    }

    /// The engine's last report, and the sample playing at `now`.
    pub(super) fn current_state(
        &mut self,
        transport: &SharedTransport,
        now: Instant,
    ) -> (TransportSnapshot, f64) {
        let snap = transport.snapshot();
        let sr = snap.sample_rate.max(1) as f64;
        let elapsed = now.duration_since(self.anchor_time).as_secs_f64();
        let mut ahead = samples_ahead(self.anchor_sample as f64 + elapsed * sr, &snap);
        let drifted = snap.sample_position != self.last_sample && ahead.abs() > sr * 0.05;
        if !snap.is_playing || !self.last_playing || drifted {
            self.anchor_sample = snap.sample_position;
            self.anchor_time = now;
            ahead = 0.0;
        }
        self.last_playing = snap.is_playing;
        self.last_sample = snap.sample_position;
        let effective_sample = if snap.is_playing {
            snap.position_after(ahead.clamp(0.0, sr * 0.06))
        } else {
            snap.sample_position as f64
        };
        (snap, effective_sample)
    }
}

/// Part of a playhead, centred on it.
struct Mark {
    layer: Layer,
    w: f32,
    /// All of the lane if `None`.
    h: Option<f32>,
}

impl Mark {
    /// Go to the end of `path`.
    fn place(&mut self, path: &[GlideStep], h: f32, cancel: bool, commit: &mut Commit) {
        let Some(last) = path.last() else {
            return;
        };
        let frame = commit.rect(last.to as f32 - self.w * 0.5, 0.0, self.w, h);
        self.layer.snap_to(frame, &[ns_string!("position")], cancel, commit);
    }

    /// Move along `path`, in place of any glide under way.
    fn glide(&mut self, path: &[GlideStep], h: f32, ph: &PlayheadTarget, commit: &mut Commit) {
        let Some(last) = path.last() else {
            return;
        };
        let left = last.to - self.w as f64 * 0.5;
        let frame = if ph.clamped_to_stop {
            commit.rect(left as f32, 0.0, self.w, h)
        } else {
            CGRect::new(
                CGPoint::new(left, 0.0),
                CGSize::new(self.w as f64, snap_val(h, commit.scale)),
            )
        };
        let linear = commit.linear;
        self.layer
            .animate_to(frame, commit, |layer| animate_along(layer, frame, path, linear));
    }
}

/// How the playhead moves this tick.
pub(super) struct PlayheadMove<'a> {
    pub(super) target: &'a PlayheadTarget,
    /// Leave a glide that is under way alone, unless the lane itself changed.
    pub(super) keep_glide: bool,
    /// Stop a glide even if the playhead ends up where it is.
    pub(super) cancel_glide: bool,
}

/// The playhead of one timeline.
pub(super) struct PlayheadLane {
    clip: Layer,
    marks: Vec<Mark>,
    geometry: LaneGeometry,
}

impl PlayheadLane {
    /// A line `w` wide, and what is on top of it.
    pub(super) fn new(root: &CALayer, color: &CGColor, w: f32, cap: Option<(f32, f32)>) -> Self {
        let clip = Layer::clip(root);
        let mark = |w, h| Mark { layer: Layer::solid(&clip.layer, color), w, h };
        let mut marks = vec![mark(w, None)];
        if let Some((w, h)) = cap {
            marks.push(mark(w, Some(h)));
        }
        Self { clip, marks, geometry: LaneGeometry::default() }
    }

    /// `lane` is `None` while the timeline is not in view.
    pub(super) fn update(
        &mut self,
        lane: Option<LanePath>,
        playhead: &PlayheadMove,
        commit: &mut Commit,
    ) {
        let Some(lane) = lane else {
            self.clip.set_hidden(true, commit);
            return;
        };
        let was_hidden = self.is_hidden();
        self.clip.show_in(lane.rect, commit);
        let visible = shows(&lane.path, lane.rect.w);
        for mark in &mut self.marks {
            mark.layer.set_hidden(!visible, commit);
        }
        let moved = self.geometry != lane.geometry;
        self.geometry = lane.geometry;
        if !visible || (playhead.keep_glide && !moved && !was_hidden) {
            return;
        }
        for mark in &mut self.marks {
            let h = mark.h.unwrap_or(lane.rect.h);
            if playhead.target.glide_duration_secs > 0.0 {
                mark.glide(&lane.path, h, playhead.target, commit);
            } else {
                mark.place(&lane.path, h, playhead.cancel_glide, commit);
            }
        }
    }

    /// Start gliding from where the playhead was just put.
    pub(super) fn start_glide(
        &mut self,
        lane: Option<LanePath>,
        target: &PlayheadTarget,
        commit: &mut Commit,
    ) {
        let Some(lane) = lane.filter(|lane| shows(&lane.path, lane.rect.w)) else {
            return;
        };
        if self.is_hidden() {
            return;
        }
        for mark in &mut self.marks {
            mark.glide(&lane.path, mark.h.unwrap_or(lane.rect.h), target, commit);
        }
    }

    fn is_hidden(&self) -> bool {
        self.clip.is_hidden() || self.marks[0].layer.is_hidden()
    }
}

/// The playhead of a sample preview: one animation to the end of the sample, so that a preview
/// needs no ticks while it plays.
pub(super) struct PreviewLane {
    clip: Layer,
    line: Layer,
    line_w: f32,
    /// What `line` was last animated for.
    shown: (OverlayRect, Option<PreviewPlayhead>),
}

impl PreviewLane {
    pub(super) fn new(root: &CALayer, color: &CGColor, line_w: f32) -> Self {
        let clip = Layer::clip(root);
        let line = Layer::solid(&clip.layer, color);
        Self { clip, line, line_w, shown: (OverlayRect::default(), None) }
    }

    pub(super) fn update(
        &mut self,
        rect: OverlayRect,
        playhead: Option<PreviewPlayhead>,
        now: Instant,
        commit: &mut Commit,
    ) {
        if self.shown == (rect, playhead) {
            return;
        }
        self.shown = (rect, playhead);
        let Some(playhead) = playhead.filter(|_| !rect.is_empty()) else {
            self.clip.set_hidden(true, commit);
            return;
        };
        self.clip.show_in(rect, commit);
        self.line.set_hidden(false, commit);
        let w = self.line_w;
        let line_at = |x: f32| snap_rect(x - w * 0.5, 0.0, w, rect.h, commit.scale);
        let (from, to) = (line_at(playhead.position(now) * rect.w), line_at(rect.w));
        let (secs, linear) = (playhead.remaining(now).as_secs_f64(), commit.linear);
        self.line
            .animate_to(to, commit, |layer| animate_frame(layer, from, to, secs, linear));
    }
}

/// Whether a playhead on `path` comes into a view `w` wide.
pub(super) fn shows(path: &[GlideStep], w: f32) -> bool {
    path.iter()
        .any(|s| s.from.max(s.to) >= -4.0 && s.from.min(s.to) <= w as f64 + 4.0)
}

/// Move `layer` along `path`, which gives the x of its centre, to end up at `to`, in place of
/// any move under way. Call with implicit actions disabled.
pub(super) fn animate_along(
    layer: &CALayer,
    to: CGRect,
    path: &[GlideStep],
    linear: &CAMediaTimingFunction,
) {
    let pos_key = ns_string!("position");
    layer.removeAnimationForKey(pos_key);
    layer.setFrame(to);
    let total: f64 = path.iter().map(|s| s.secs).sum();
    if total <= 0.0 {
        return;
    }
    let y = rect_center(to).y;
    let mut values = Vec::with_capacity(path.len() * 2);
    let mut times = Vec::with_capacity(path.len() * 2);
    let mut elapsed = 0.0;
    let point = |x: f64| unsafe { NSValue::valueWithPoint(CGPoint::new(x, y)) };
    // Two values at the same time make a jump.
    for step in path {
        values.push(point(step.from));
        times.push(NSNumber::new_f64(elapsed / total));
        elapsed += step.secs;
        values.push(point(step.to));
        times.push(NSNumber::new_f64((elapsed / total).min(1.0)));
    }
    let anim = CAKeyframeAnimation::animationWithKeyPath(Some(pos_key));
    let values = NSArray::from_retained_slice(&values);
    // SAFETY: `position` takes points.
    unsafe { anim.setValues(Some(values.cast_unchecked())) };
    anim.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
    anim.setDuration(total);
    anim.setTimingFunction(Some(linear));
    // Never show the end of the path before the glide has begun.
    anim.setFillMode(unsafe { kCAFillModeBackwards });
    layer.addAnimation_forKey(&anim, Some(pos_key));
}
