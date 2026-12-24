//! Peak meters of the mixer.

use super::*;

/// Space between the bars of the left and right channel.
const GAP: f32 = 1.5;

/// How close to clipping a level is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Zone {
    Low,
    Mid,
    High,
}

impl Zone {
    fn of(level: f32) -> Self {
        if level > 0.95 {
            Self::High
        } else if level > 0.72 {
            Self::Mid
        } else {
            Self::Low
        }
    }
}

pub(super) struct MeterColors {
    low: CFRetained<CGColor>,
    mid: CFRetained<CGColor>,
    high: CFRetained<CGColor>,
}

impl MeterColors {
    pub(super) fn new(colors: &OverlayColors) -> Self {
        Self {
            low: cg_color(colors.meter_low),
            mid: cg_color(colors.meter_mid),
            high: cg_color(colors.meter_high),
        }
    }

    fn of(&self, zone: Zone) -> &CGColor {
        match zone {
            Zone::Low => &self.low,
            Zone::Mid => &self.mid,
            Zone::High => &self.high,
        }
    }
}

/// The meter of one channel.
struct Bar {
    layer: Layer,
    zone: Zone,
}

impl Bar {
    fn new(parent: &CALayer, colors: &MeterColors, commit: &Commit) -> Self {
        let layer = Layer::solid(parent, colors.of(Zone::Low));
        install_glides(&layer.layer, &["position", "bounds"], commit.linear);
        Self { layer, zone: Zone::Low }
    }

    /// Show `level` in `rect`: at once if `snap`, else over one tick.
    fn update(
        &mut self,
        rect: OverlayRect,
        level: f32,
        colors: &MeterColors,
        snap: bool,
        commit: &mut Commit,
    ) {
        let level = level.clamp(0.0, 1.0);
        let bottom = rect.y + rect.h;
        let fill_h = level * rect.h;
        let was_hidden = self.layer.is_hidden();
        if fill_h < 1.0 / commit.scale as f32 || rect.h <= 0.0 {
            let falls = self.layer.frame().is_some_and(|f| f.size.height > 0.0);
            if falls && !snap && !was_hidden && rect.h > 0.0 {
                self.layer.glide_to(commit.rect(rect.x, bottom, rect.w, 0.0), commit);
            } else {
                self.layer.set_hidden(true, commit);
            }
            return;
        }
        self.layer.set_hidden(false, commit);
        let zone = Zone::of(level);
        if self.zone != zone {
            let color = colors.of(zone);
            commit.at_once(|| self.layer.layer.setBackgroundColor(Some(color)));
            self.zone = zone;
        }
        let frame = commit.rect(rect.x, bottom - fill_h, rect.w, fill_h);
        if snap || was_hidden {
            let keys = [ns_string!("position"), ns_string!("bounds")];
            self.layer.snap_to(frame, &keys, false, commit);
        } else {
            self.layer.glide_to(frame, commit);
        }
    }
}

/// The meter of one track, or a spare one.
struct Meter {
    shown: Option<(TrackId, MeterSlotKind, OverlayRect)>,
    left: Bar,
    right: Bar,
}

/// Meters that are cut off together, such as those of the tracks that scroll.
pub(super) struct MeterStrip {
    clip: Layer,
    meters: Vec<Meter>,
}

impl MeterStrip {
    pub(super) fn new(root: &CALayer) -> Self {
        Self { clip: Layer::clip(root), meters: Vec::new() }
    }

    /// Show the levels of `slots` in `rect`. With `layout_only`, meters that stay in place keep
    /// their level until the next tick.
    pub(super) fn update<'a>(
        &mut self,
        rect: OverlayRect,
        slots: impl Iterator<Item = &'a MeterSlot>,
        levels: &MeterSnapshot,
        colors: &MeterColors,
        layout_only: bool,
        commit: &mut Commit,
    ) {
        let mut slots = slots.peekable();
        let rect = if slots.peek().is_some() { rect } else { OverlayRect::default() };
        if !self.clip.show_in(rect, commit) {
            for meter in &mut self.meters {
                meter.shown = None;
            }
            return;
        }
        let mut used = 0;
        for slot in slots {
            if used == self.meters.len() {
                self.meters.push(Meter {
                    shown: None,
                    left: Bar::new(&self.clip.layer, colors, commit),
                    right: Bar::new(&self.clip.layer, colors, commit),
                });
            }
            let meter = &mut self.meters[used];
            used += 1;

            let place = OverlayRect {
                x: slot.bounds.x - rect.x,
                y: slot.bounds.y - rect.y,
                ..slot.bounds
            };
            let shown = Some((slot.id, slot.kind, place));
            let changed = meter.shown != shown;
            if layout_only && !changed && meter.left.layer.frame().is_some() {
                continue;
            }
            meter.shown = shown;

            let level = lookup_meter(levels, slot.kind, slot.id);
            let w = ((place.w - GAP) * 0.5).max(1.0);
            let left = OverlayRect { w, ..place };
            let right = OverlayRect { x: place.x + place.w - w, w, ..place };
            meter.left.update(left, level.left, colors, changed, commit);
            meter.right.update(right, level.right, colors, changed, commit);
        }
        for spare in &mut self.meters[used..] {
            spare.shown = None;
            spare.left.layer.set_hidden(true, commit);
            spare.right.layer.set_hidden(true, commit);
        }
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
