//! Peak meters of the mixer.

use super::*;

pub(super) struct MeterPairLayers {
    pub(super) bound_slot: Option<(TrackId, MeterSlotKind, OverlayRect)>,
    pub(super) left: Retained<CALayer>,
    pub(super) left_cache: CachedLayerState,
    pub(super) right: Retained<CALayer>,
    pub(super) right_cache: CachedLayerState,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sync_meter_pool<'a>(
    clip_layer: &CALayer,
    pool: &mut Vec<MeterPairLayers>,
    slots: impl Iterator<Item = &'a MeterSlot>,
    clip_rect: OverlayRect,
    meter_snapshot: &MeterSnapshot,
    colors: &LayerColors,
    scale: f64,
    from_layout: bool,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    let mut idx = 0usize;
    for slot in slots {
        if idx >= pool.len() {
            let left = make_solid_layer(Some(&colors.meter_low), true);
            let right = make_solid_layer(Some(&colors.meter_low), true);
            install_glides(&left, &["position", "bounds"], linear);
            install_glides(&right, &["position", "bounds"], linear);
            clip_layer.addSublayer(&left);
            clip_layer.addSublayer(&right);
            pool.push(MeterPairLayers {
                bound_slot: None,
                left,
                left_cache: CachedLayerState {
                    hidden: Some(true),
                    color_tag: 1,
                    ..Default::default()
                },
                right,
                right_cache: CachedLayerState {
                    hidden: Some(true),
                    color_tag: 1,
                    ..Default::default()
                },
            });
        }

        let pair = &mut pool[idx];
        idx += 1;

        let lx = slot.bounds.x - clip_rect.x;
        let ly = slot.bounds.y - clip_rect.y;
        let sw = slot.bounds.w;
        let sh = slot.bounds.h;
        let local_rect = OverlayRect {
            x: lx,
            y: ly,
            w: sw,
            h: sh,
        };
        let key = (slot.id, slot.kind, local_rect);
        let slot_changed = pair.bound_slot != Some(key);
        if from_layout && !slot_changed && pair.left_cache.frame.is_some() {
            continue;
        }
        pair.bound_slot = Some(key);

        let level = lookup_meter(meter_snapshot, slot.kind, slot.id);
        let gap = 1.5f32;
        let bar_w = ((sw - gap) * 0.5).max(1.0);

        update_single_meter_bar(
            &pair.left,
            &mut pair.left_cache,
            lx,
            ly,
            bar_w,
            sh,
            level.left,
            colors,
            scale,
            slot_changed,
            linear,
            tx_open,
        );
        update_single_meter_bar(
            &pair.right,
            &mut pair.right_cache,
            lx + sw - bar_w,
            ly,
            bar_w,
            sh,
            level.right,
            colors,
            scale,
            slot_changed,
            linear,
            tx_open,
        );
    }

    for unused in &mut pool[idx..] {
        unused.bound_slot = None;
        set_hidden_cached(&unused.left, &mut unused.left_cache, true, linear, tx_open);
        set_hidden_cached(
            &unused.right,
            &mut unused.right_cache,
            true,
            linear,
            tx_open,
        );
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
pub(super) fn update_single_meter_bar(
    layer: &CALayer,
    cache: &mut CachedLayerState,
    x: f32,
    y: f32,
    w: f32,
    total_h: f32,
    level: f32,
    colors: &LayerColors,
    scale: f64,
    snap: bool,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    let clamped = level.clamp(0.0, 1.0);
    let fill_h = clamped * total_h;
    if fill_h < (1.0 / scale as f32) || total_h <= 0.0 {
        if !snap
            && cache.hidden == Some(false)
            && total_h > 0.0
            && cache.frame.is_some_and(|f| f.size.height > 0.0)
        {
            let zero_r = snap_rect(x, y + total_h, w, 0.0, scale);
            set_frame_glided(layer, cache, zero_r, linear, tx_open);
        } else {
            set_hidden_cached(layer, cache, true, linear, tx_open);
        }
        return;
    }
    let was_hidden = cache.hidden != Some(false);
    set_hidden_cached(layer, cache, false, linear, tx_open);
    let tag = if clamped > 0.95 {
        3u8
    } else if clamped > 0.72 {
        2u8
    } else {
        1u8
    };
    set_color_cached(layer, cache, tag, colors, linear, tx_open);
    let r = snap_rect(x, y + (total_h - fill_h), w, fill_h, scale);
    if snap || was_hidden {
        let keys: [&NSString; 2] = [ns_string!("position"), ns_string!("bounds")];
        set_frame_snapped(layer, cache, r, &keys, false, linear, tx_open);
    } else {
        set_frame_glided(layer, cache, r, linear, tx_open);
    }
}

#[inline]
pub(super) fn lookup_meter(snap: &MeterSnapshot, kind: MeterSlotKind, id: TrackId) -> MeterLevel {
    match kind {
        MeterSlotKind::Master => snap.master_meter,
        MeterSlotKind::Track => snap
            .track_meters
            .iter()
            .find(|(tid, _)| *tid == id)
            .map(|(_, m)| *m)
            .unwrap_or_default(),
        MeterSlotKind::Return => snap
            .return_meters
            .iter()
            .find(|(tid, _)| *tid == id)
            .map(|(_, m)| *m)
            .unwrap_or_default(),
    }
}
