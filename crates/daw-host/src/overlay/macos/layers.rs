//! Core Animation layers that are only touched when something about them changes.

use super::*;

#[derive(Debug, Default, Clone)]
pub(super) struct CachedLayerState {
    pub(super) frame: Option<CGRect>,
    pub(super) hidden: Option<bool>,
    pub(super) color_tag: u8,
    pub(super) glyph: u8,
}

pub(super) fn cg_color(hex: u32) -> CFRetained<CGColor> {
    let channel = |shift: u32| ((hex >> shift) & 0xFF) as f64 / 255.0;
    CGColor::new_srgb(channel(16), channel(8), channel(0), 1.0)
}

pub(super) struct LayerColors {
    pub(super) playhead: CFRetained<CGColor>,
    pub(super) preview: CFRetained<CGColor>,
    pub(super) meter_low: CFRetained<CGColor>,
    pub(super) meter_mid: CFRetained<CGColor>,
    pub(super) meter_high: CFRetained<CGColor>,
}

impl LayerColors {
    pub(super) fn new(colors: &OverlayColors) -> Self {
        Self {
            playhead: cg_color(colors.playhead),
            preview: cg_color(colors.preview_playhead),
            meter_low: cg_color(colors.meter_low),
            meter_mid: cg_color(colors.meter_mid),
            meter_high: cg_color(colors.meter_high),
        }
    }

    #[inline]
    pub(super) fn color_for_tag(&self, tag: u8) -> Option<&CGColor> {
        match tag {
            1 => Some(&self.meter_low),
            2 => Some(&self.meter_mid),
            3 => Some(&self.meter_high),
            4 => Some(&self.playhead),
            _ => None,
        }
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
pub(super) fn begin_tx(tx_open: &mut bool, linear: &CAMediaTimingFunction) {
    if !*tx_open {
        CATransaction::begin();
        CATransaction::setDisableActions(false);
        CATransaction::setAnimationDuration(OVERLAY_TICK_SECS);
        CATransaction::setAnimationTimingFunction(Some(linear));
        *tx_open = true;
    }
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
pub(super) fn set_hidden_cached(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    hidden: bool,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    if cache.hidden != Some(hidden) {
        begin_tx(tx_open, linear);
        CATransaction::setDisableActions(true);
        layer.setHidden(hidden);
        CATransaction::setDisableActions(false);
        cache.hidden = Some(hidden);
    }
}

#[inline]
pub(super) fn set_frame_cached(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    frame: CGRect,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    if cache.frame != Some(frame) {
        begin_tx(tx_open, linear);
        CATransaction::setDisableActions(true);
        layer.setFrame(frame);
        CATransaction::setDisableActions(false);
        cache.frame = Some(frame);
    }
}

#[inline]
pub(super) fn set_frame_snapped(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    frame: CGRect,
    remove_keys: &[&NSString],
    force_cancel: bool,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    let changed = cache.frame != Some(frame);
    if !changed && !force_cancel {
        return;
    }
    begin_tx(tx_open, linear);
    CATransaction::setDisableActions(true);
    for key in remove_keys {
        layer.removeAnimationForKey(key);
    }
    if changed {
        layer.setFrame(frame);
        cache.frame = Some(frame);
    }
    CATransaction::setDisableActions(false);
}

#[inline]
pub(super) fn rect_center(frame: CGRect) -> CGPoint {
    CGPoint::new(
        frame.origin.x + frame.size.width * 0.5,
        frame.origin.y + frame.size.height * 0.5,
    )
}

#[inline]
pub(super) fn set_frame_glided(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    frame: CGRect,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    if cache.frame != Some(frame) {
        begin_tx(tx_open, linear);
        CATransaction::setDisableActions(false);
        layer.setFrame(frame);
        cache.frame = Some(frame);
    }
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

pub(super) fn set_color_cached(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    tag: u8,
    colors: &LayerColors,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    if cache.color_tag != tag {
        if let Some(col) = colors.color_for_tag(tag) {
            begin_tx(tx_open, linear);
            CATransaction::setDisableActions(true);
            layer.setBackgroundColor(Some(col));
            CATransaction::setDisableActions(false);
            cache.color_tag = tag;
        }
    }
}

pub(super) fn make_clip_layer(masks_to_bounds: bool) -> Retained<CALayer> {
    let layer = CALayer::new();
    layer.setMasksToBounds(masks_to_bounds);
    layer.setHidden(true);
    layer
}

pub(super) fn make_solid_layer(color: Option<&CGColor>, hidden: bool) -> Retained<CALayer> {
    let layer = CALayer::new();
    layer.setBackgroundColor(color);
    layer.setHidden(hidden);
    layer
}

/// Mask showing everything in `size` but `cutout`: four opaque layers around it.
pub(super) fn make_cutout_mask(cutout: OverlayRect, size: CGSize, opaque: &CGColor) -> Retained<CALayer> {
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
        let side = make_solid_layer(Some(opaque), false);
        side.setFrame(CGRect::new(
            CGPoint::new(left, top),
            CGSize::new(w.max(0.0), h.max(0.0)),
        ));
        mask.addSublayer(&side);
    }
    mask
}
