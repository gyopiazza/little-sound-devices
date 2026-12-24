//! Core Animation layers that are only touched when something about them changes.

use super::*;

/// One update of the overlay. Its transaction starts with the first layer that changes, so that
/// an update that changes nothing costs nothing.
pub(super) struct Commit<'a> {
    pub(super) linear: &'a CAMediaTimingFunction,
    /// Pixels per point.
    pub(super) scale: f64,
    open: bool,
}

impl<'a> Commit<'a> {
    pub(super) fn new(linear: &'a CAMediaTimingFunction, scale: f64) -> Self {
        Self { linear, scale, open: false }
    }

    fn begin(&mut self) {
        if !self.open {
            CATransaction::begin();
            CATransaction::setDisableActions(false);
            CATransaction::setAnimationDuration(OVERLAY_TICK_SECS);
            CATransaction::setAnimationTimingFunction(Some(self.linear));
            self.open = true;
        }
    }

    /// Change layers at once, without the animation Core Animation would add.
    pub(super) fn at_once(&mut self, change: impl FnOnce()) {
        self.begin();
        CATransaction::setDisableActions(true);
        change();
        CATransaction::setDisableActions(false);
    }

    /// Change layers over one tick.
    fn over_a_tick(&mut self, change: impl FnOnce()) {
        self.begin();
        change();
    }

    pub(super) fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> CGRect {
        snap_rect(x, y, w, h, self.scale)
    }

    /// Whether anything changed.
    pub(super) fn finish(self) -> bool {
        if self.open {
            CATransaction::commit();
        }
        self.open
    }
}

/// A layer and what it shows now. Starts hidden.
pub(super) struct Layer {
    pub(super) layer: Retained<CALayer>,
    frame: Option<CGRect>,
    hidden: bool,
}

impl Layer {
    fn add_to(parent: &CALayer, layer: Retained<CALayer>) -> Self {
        layer.setHidden(true);
        parent.addSublayer(&layer);
        Self { layer, frame: None, hidden: true }
    }

    pub(super) fn new(parent: &CALayer) -> Self {
        Self::add_to(parent, CALayer::new())
    }

    /// A layer that cuts off what is outside of it.
    pub(super) fn clip(parent: &CALayer) -> Self {
        let layer = CALayer::new();
        layer.setMasksToBounds(true);
        Self::add_to(parent, layer)
    }

    pub(super) fn solid(parent: &CALayer, color: &CGColor) -> Self {
        let layer = CALayer::new();
        layer.setBackgroundColor(Some(color));
        Self::add_to(parent, layer)
    }

    pub(super) fn frame(&self) -> Option<CGRect> {
        self.frame
    }

    pub(super) fn is_hidden(&self) -> bool {
        self.hidden
    }

    pub(super) fn set_hidden(&mut self, hidden: bool, commit: &mut Commit) {
        if self.hidden != hidden {
            commit.at_once(|| self.layer.setHidden(hidden));
            self.hidden = hidden;
        }
    }

    pub(super) fn set_frame(&mut self, frame: CGRect, commit: &mut Commit) {
        if self.frame != Some(frame) {
            commit.at_once(|| self.layer.setFrame(frame));
            self.frame = Some(frame);
        }
    }

    /// Show the layer in `rect`, or hide it if that is empty. Returns whether it shows.
    pub(super) fn show_in(&mut self, rect: OverlayRect, commit: &mut Commit) -> bool {
        self.set_hidden(rect.is_empty(), commit);
        if !rect.is_empty() {
            self.set_frame(commit.rect(rect.x, rect.y, rect.w, rect.h), commit);
        }
        !rect.is_empty()
    }

    /// Put the layer in `frame` in place of its animations for `keys`, which are left alone if it
    /// is there already unless `cancel`.
    pub(super) fn snap_to(
        &mut self,
        frame: CGRect,
        keys: &[&NSString],
        cancel: bool,
        commit: &mut Commit,
    ) {
        let changed = self.frame != Some(frame);
        if !changed && !cancel {
            return;
        }
        commit.at_once(|| {
            for key in keys {
                self.layer.removeAnimationForKey(key);
            }
            if changed {
                self.layer.setFrame(frame);
            }
        });
        self.frame = Some(frame);
    }

    /// Move the layer to `frame` over one tick. Needs [`install_glides`].
    pub(super) fn glide_to(&mut self, frame: CGRect, commit: &mut Commit) {
        if self.frame != Some(frame) {
            commit.over_a_tick(|| self.layer.setFrame(frame));
            self.frame = Some(frame);
        }
    }

    /// Run an animation of the layer that ends in `frame`.
    pub(super) fn animate_to(
        &mut self,
        frame: CGRect,
        commit: &mut Commit,
        animate: impl FnOnce(&CALayer),
    ) {
        commit.at_once(|| animate(&self.layer));
        self.frame = Some(frame);
    }
}

pub(super) fn install_glides(layer: &CALayer, paths: &[&str], linear: &CAMediaTimingFunction) {
    let animations: Vec<Retained<CABasicAnimation>> = paths
        .iter()
        .map(|path| {
            let anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(path)));
            anim.setDuration(OVERLAY_TICK_SECS);
            anim.setTimingFunction(Some(linear));
            anim
        })
        .collect();
    let keys: Vec<Retained<NSString>> = paths.iter().map(|p| NSString::from_str(p)).collect();
    let key_refs: Vec<&NSString> = keys.iter().map(|k| k.as_ref()).collect();
    let action_refs: Vec<&ProtocolObject<dyn CAAction>> = animations
        .iter()
        .map(|a| ProtocolObject::from_ref(&**a))
        .collect();
    let actions = NSDictionary::from_slices::<NSString>(&key_refs, &action_refs);
    layer.setActions(Some(&actions));
}

#[inline]
pub(super) fn snap_val(v: f32, scale: f64) -> f64 {
    ((v as f64) * scale).round() / scale
}

#[inline]
pub(super) fn snap_rect(x: f32, y: f32, w: f32, h: f32, scale: f64) -> CGRect {
    let sx = snap_val(x, scale);
    let sy = snap_val(y, scale);
    let sw = snap_val(w.max(0.0), scale);
    let sh = snap_val(h.max(0.0), scale);
    CGRect::new(CGPoint::new(sx, sy), CGSize::new(sw, sh))
}

#[inline]
pub(super) fn rect_center(frame: CGRect) -> CGPoint {
    CGPoint::new(
        frame.origin.x + frame.size.width * 0.5,
        frame.origin.y + frame.size.height * 0.5,
    )
}

/// Move `layer` to `to`, starting at `from` and taking `secs`, in place of any move under
/// way. Call with implicit actions disabled.
pub(super) fn animate_frame(
    layer: &CALayer,
    from: CGRect,
    to: CGRect,
    secs: f64,
    linear: &CAMediaTimingFunction,
) {
    let pos_key = ns_string!("position");
    layer.removeAnimationForKey(pos_key);
    layer.setFrame(to);
    let anim = CABasicAnimation::animationWithKeyPath(Some(pos_key));
    let from_val = unsafe { NSValue::valueWithPoint(rect_center(from)) };
    let to_val = unsafe { NSValue::valueWithPoint(rect_center(to)) };
    unsafe {
        anim.setFromValue(Some(from_val.as_ref()));
        anim.setToValue(Some(to_val.as_ref()));
    }
    anim.setDuration(secs);
    anim.setTimingFunction(Some(linear));
    layer.addAnimation_forKey(&anim, Some(pos_key));
}

pub(super) fn cg_color(hex: u32) -> CFRetained<CGColor> {
    let channel = |shift: u32| ((hex >> shift) & 0xFF) as f64 / 255.0;
    CGColor::new_srgb(channel(16), channel(8), channel(0), 1.0)
}

/// Mask showing everything in `size` but `cutout`: four opaque layers around it.
pub(super) fn make_cutout_mask(
    cutout: OverlayRect,
    size: CGSize,
    opaque: &CGColor,
) -> Retained<CALayer> {
    let (x, y) = (cutout.x as f64, cutout.y as f64);
    let (right, bottom) = (x + cutout.w as f64, y + cutout.h as f64);
    let mask = CALayer::new();
    mask.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), size));
    for (left, top, w, h) in [
        (0.0, 0.0, size.width, y),
        (0.0, bottom, size.width, size.height - bottom),
        (0.0, y, x, bottom - y),
        (right, y, size.width - right, bottom - y),
    ] {
        let side = CALayer::new();
        side.setBackgroundColor(Some(opaque));
        side.setFrame(CGRect::new(
            CGPoint::new(left, top),
            CGSize::new(w.max(0.0), h.max(0.0)),
        ));
        mask.addSublayer(&side);
    }
    mask
}
