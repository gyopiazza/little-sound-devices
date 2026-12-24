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

/// Whether a playhead on `path` comes into a view `w` wide.
pub(super) fn shows(path: &[GlideStep], w: f32) -> bool {
    path.iter()
        .any(|s| s.from.max(s.to) >= -4.0 && s.from.min(s.to) <= w as f64 + 4.0)
}

/// Put a playhead layer, `w` wide and centred on the playhead, at the end of `path`.
#[allow(clippy::too_many_arguments)]
pub(super) fn place_playhead(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    path: &[GlideStep],
    w: f32,
    h: f32,
    scale: f64,
    force_cancel: bool,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    let Some(last) = path.last() else {
        return;
    };
    let frame = snap_rect(last.to as f32 - w * 0.5, 0.0, w, h, scale);
    let keys = [ns_string!("position")];
    set_frame_snapped(layer, cache, frame, &keys, force_cancel, linear, tx_open);
}

/// Move a playhead layer, `w` wide and centred on the playhead, along `path`, in
/// place of any glide under way.
#[allow(clippy::too_many_arguments)]
pub(super) fn move_playhead(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    path: &[GlideStep],
    w: f32,
    h: f32,
    scale: f64,
    ph: &PlayheadTarget,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    let Some(last) = path.last() else {
        return;
    };
    let left = |x: f64| x - w as f64 * 0.5;
    let frame = if ph.clamped_to_stop {
        snap_rect(left(last.to) as f32, 0.0, w, h, scale)
    } else {
        CGRect::new(
            CGPoint::new(left(last.to), 0.0),
            CGSize::new(w as f64, snap_val(h, scale)),
        )
    };
    begin_tx(tx_open, linear);
    CATransaction::setDisableActions(true);
    animate_along(layer, frame, path, linear);
    CATransaction::setDisableActions(false);
    cache.frame = Some(frame);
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
