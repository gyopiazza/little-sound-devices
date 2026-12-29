//! Meters of tracks and devices.
//!
//! The engine decides how the levels rise and fall. Here they are only drawn, so what shows is
//! what was measured.

use daw_core::{ChannelLevel, MeterZone, meter_position};

use super::*;

pub(super) struct MeterStyle {
    low: CFRetained<CGColor>,
    mid: CFRetained<CGColor>,
    high: CFRetained<CGColor>,
    peak_opacity: f32,
    /// Between the bars of the left and right channel.
    gap: f32,
    held_h: f32,
}

impl MeterStyle {
    pub(super) fn new(style: &OverlayStyle) -> Self {
        Self {
            low: cg_color(style.meter_low),
            mid: cg_color(style.meter_mid),
            high: cg_color(style.meter_high),
            peak_opacity: style.meter_peak_opacity,
            gap: style.meter_gap,
            held_h: style.meter_held_h,
        }
    }

    fn of(&self, zone: MeterZone) -> &CGColor {
        match zone {
            MeterZone::Low => &self.low,
            MeterZone::Mid => &self.mid,
            MeterZone::Clipping => &self.high,
        }
    }
}

/// Something in a meter that goes up and down as a whole, and out of the meter at the bottom. Only
/// its position changes, which costs less than changing its size.
struct Slider {
    layer: Layer,
    zone: MeterZone,
}

impl Slider {
    fn new(parent: &CALayer, style: &MeterStyle, opacity: f32, commit: &mut Commit) -> Self {
        let mut layer = Layer::solid(parent, style.of(MeterZone::Low));
        layer.layer.setOpacity(opacity);
        layer.set_hidden(false, commit);
        Self { layer, zone: MeterZone::Low }
    }

    fn update(&mut self, rect: OverlayRect, zone: MeterZone, style: &MeterStyle, commit: &mut Commit) {
        if self.zone != zone {
            commit.at_once(|| self.layer.layer.setBackgroundColor(Some(style.of(zone))));
            self.zone = zone;
        }
        self.layer.set_frame(commit.rect(rect.x, rect.y, rect.w, rect.h), commit);
    }
}

/// One channel: the peak dimmed, the average power in front of it, and a line at the held peak.
struct Channel {
    peak: Slider,
    rms: Slider,
    held: Slider,
}

impl Channel {
    fn new(parent: &CALayer, style: &MeterStyle, commit: &mut Commit) -> Self {
        Self {
            peak: Slider::new(parent, style, style.peak_opacity, commit),
            rms: Slider::new(parent, style, 1.0, commit),
            held: Slider::new(parent, style, 1.0, commit),
        }
    }

    /// Show `level` in `rect`, a part of the meter as high as the meter.
    fn update(
        &mut self,
        rect: OverlayRect,
        level: ChannelLevel,
        style: &MeterStyle,
        commit: &mut Commit,
    ) {
        let at = |level| OverlayRect { y: rect.h * (1.0 - meter_position(level)), ..rect };
        let zone = MeterZone::of(level.peak);
        self.peak.update(at(level.peak), zone, style, commit);
        self.rms.update(at(level.rms), zone, style, commit);
        let line = OverlayRect { h: style.held_h, ..at(level.held) };
        self.held.update(line, MeterZone::of(level.held), style, commit);
    }
}

/// One meter, or a spare one.
struct Meter {
    shown: Option<(MeterSource, OverlayRect)>,
    clip: Layer,
    left: Channel,
    right: Channel,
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
        style: &MeterStyle,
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
                let clip = Layer::clip(&self.clip.layer);
                let left = Channel::new(&clip.layer, style, commit);
                let right = Channel::new(&clip.layer, style, commit);
                self.meters.push(Meter { shown: None, clip, left, right });
            }
            let meter = &mut self.meters[used];
            used += 1;

            let place = OverlayRect {
                x: slot.bounds.x - rect.x,
                y: slot.bounds.y - rect.y,
                ..slot.bounds
            };
            let shown = Some((slot.source, place));
            if layout_only && meter.shown == shown {
                continue;
            }
            meter.shown = shown;
            if !meter.clip.show_in(place, commit) {
                continue;
            }

            let level = lookup_meter(levels, slot.source);
            let w = ((place.w - style.gap) * 0.5).max(1.0);
            let left = OverlayRect { x: 0.0, y: 0.0, w, h: place.h };
            let right = OverlayRect { x: place.w - w, ..left };
            meter.left.update(left, level.left, style, commit);
            meter.right.update(right, level.right, style, commit);
        }
        for spare in &mut self.meters[used..] {
            spare.shown = None;
            spare.clip.set_hidden(true, commit);
        }
    }
}

/// All meters.
pub(super) struct Meters {
    /// Tracks, which scroll.
    scrolling: MeterStrip,
    /// Returns and the master.
    pinned: MeterStrip,
    devices: MeterStrip,
    style: MeterStyle,
    source: Arc<Mutex<triple_buffer::Output<MeterSnapshot>>>,
    levels: MeterSnapshot,
}

impl Meters {
    pub(super) fn new(
        root: &CALayer,
        style: &OverlayStyle,
        source: Arc<Mutex<triple_buffer::Output<MeterSnapshot>>>,
    ) -> Self {
        Self {
            scrolling: MeterStrip::new(root),
            pinned: MeterStrip::new(root),
            devices: MeterStrip::new(root),
            style: MeterStyle::new(style),
            source,
            levels: MeterSnapshot::default(),
        }
    }
}

impl LiveView for Meters {
    fn is_in_view(&self, layout: &OverlayLayout) -> bool {
        let shows = !layout.mixer_scroll_clip.is_empty() || !layout.mixer_pinned_clip.is_empty();
        let shows_devices = !layout.devices_clip.is_empty() && !layout.device_meters.is_empty();
        shows && !layout.meter_slots.is_empty() || shows_devices
    }

    fn read(&mut self) -> bool {
        if let Some(mut source) = self.source.try_lock() {
            self.levels.clone_from(source.read());
        }
        let (tracks, returns) = (&self.levels.track_meters, &self.levels.return_meters);
        let strips = tracks.iter().chain(returns).map(|(_, level)| level);
        let devices = self.levels.device_meters.iter().map(|(_, level)| level);
        strips.chain([&self.levels.master_meter]).chain(devices).any(|level| !level.is_silent())
    }

    fn show(&mut self, layout: &OverlayLayout, layout_only: bool, commit: &mut Commit) {
        for (strip, rect, scrolls) in [
            (&mut self.scrolling, layout.mixer_scroll_clip, true),
            (&mut self.pinned, layout.mixer_pinned_clip, false),
        ] {
            let slots = layout.meter_slots.iter().filter(|s| s.clipped_to_scroll == scrolls);
            strip.update(rect, slots, &self.levels, &self.style, layout_only, commit);
        }
        let (rect, slots) = (layout.devices_clip, layout.device_meters.iter());
        self.devices.update(rect, slots, &self.levels, &self.style, layout_only, commit);
    }
}

fn lookup_meter(snap: &MeterSnapshot, source: MeterSource) -> MeterLevel {
    fn find<Id: PartialEq>(levels: &[(Id, MeterLevel)], id: Id) -> MeterLevel {
        levels.iter().find(|(of, _)| *of == id).map(|(_, level)| *level).unwrap_or_default()
    }
    match source {
        MeterSource::Master => snap.master_meter,
        MeterSource::Track(id) => find(&snap.track_meters, id),
        MeterSource::Return(id) => find(&snap.return_meters, id),
        MeterSource::Device(id) => find(&snap.device_meters, id),
    }
}
