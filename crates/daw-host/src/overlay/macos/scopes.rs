//! The waveforms on the cards of devices.

use super::*;

/// Reads without anything new after which a device is silent. Even large blocks come more often.
const STALE_READS: u32 = 8;
/// Below this, there is only noise.
const SILENCE: f32 = 1e-4;
/// Most a quiet wave is enlarged.
const MAX_GAIN: f32 = 16.0;
/// What is left of the peak that decides the size, from one read to the next.
const PEAK_FALL: f32 = 0.98;

struct Trace {
    shown: Option<(DeviceId, OverlayRect)>,
    container: Layer,
    line: Retained<CAShapeLayer>,
    wave: [f32; SCOPE_FRAMES],
    written: u64,
    stale: u32,
    /// The wave is as high as the scope at this level.
    peak: f32,
    is_flat: bool,
    /// The wave changed since it was drawn.
    is_new: bool,
}

impl Trace {
    fn new(parent: &CALayer, color: &CGColor, line_w: f32, commit: &mut Commit) -> Self {
        let container = Layer::clip(parent);
        let line = CAShapeLayer::new();
        let scale = commit.scale;
        commit.at_once(|| {
            line.setContentsScale(scale);
            line.setFillColor(None);
            line.setStrokeColor(Some(color));
            line.setLineWidth(f64::from(line_w));
            container.layer.addSublayer(&line);
        });
        Self {
            shown: None,
            container,
            line,
            wave: [0.0; SCOPE_FRAMES],
            written: 0,
            stale: 0,
            peak: 0.0,
            is_flat: true,
            is_new: true,
        }
    }

    fn clear(&mut self) {
        self.wave = [0.0; SCOPE_FRAMES];
        self.peak = 0.0;
        self.is_new |= !self.is_flat;
        self.is_flat = true;
    }

    /// Returns whether there is something to see.
    fn read(&mut self, scopes: &Scopes) -> bool {
        let Some((device, _)) = self.shown else {
            return false;
        };
        match scopes.read(device, &mut self.wave) {
            Some(written) if written != self.written => {
                (self.written, self.stale) = (written, 0);
                let peak = self.wave.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
                if peak < SILENCE {
                    self.clear();
                } else {
                    self.peak = peak.max(self.peak * PEAK_FALL);
                    (self.is_flat, self.is_new) = (false, true);
                }
            }
            _ => {
                self.stale += 1;
                if self.stale >= STALE_READS {
                    self.clear();
                }
            }
        }
        !self.is_flat
    }

    fn draw(&mut self, w: f32, h: f32, commit: &mut Commit) {
        self.is_new = false;
        let gain = (1.0 / self.peak.max(1e-6)).min(MAX_GAIN);
        let y = |sample: f32| f64::from(h * 0.5 * (1.0 - (sample * gain).clamp(-1.0, 1.0) * 0.9));
        let path = CGMutablePath::new();
        let columns = (w as usize).clamp(1, SCOPE_FRAMES);
        let mut is_first = true;
        let mut point = |x: f64, y: f64| {
            // SAFETY: no transform is given.
            unsafe {
                if std::mem::take(&mut is_first) {
                    CGMutablePath::move_to_point(Some(&path), std::ptr::null(), x, y);
                } else {
                    CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), x, y);
                }
            }
        };
        if self.is_flat {
            point(0.0, y(0.0));
            point(f64::from(w), y(0.0));
        } else {
            for column in 0..columns {
                let range = column * SCOPE_FRAMES / columns..(column + 1) * SCOPE_FRAMES / columns;
                let samples = &self.wave[range];
                let (low, high) = samples
                    .iter()
                    .fold((f32::MAX, f32::MIN), |(low, high), s| (low.min(*s), high.max(*s)));
                let x = (column as f64 + 0.5) * f64::from(w) / columns as f64;
                // In the order in which they come, or a steep wave gets teeth.
                let rises = samples.first() < samples.last();
                let (from, to) = if rises { (low, high) } else { (high, low) };
                point(x, y(from));
                point(x, y(to));
            }
        }
        commit.at_once(|| self.line.setPath(Some(&path)));
    }
}

/// The scopes of all devices that have one.
pub(super) struct DeviceScopes {
    clip: Layer,
    traces: Vec<Trace>,
    color: CFRetained<CGColor>,
    line_w: f32,
    source: Arc<Scopes>,
}

impl DeviceScopes {
    pub(super) fn new(root: &CALayer, style: &OverlayStyle, source: Arc<Scopes>) -> Self {
        Self {
            clip: Layer::clip(root),
            traces: Vec::new(),
            color: cg_color(style.scope),
            line_w: style.scope_w,
            source,
        }
    }
}

impl LiveView for DeviceScopes {
    fn is_in_view(&self, layout: &OverlayLayout) -> bool {
        !layout.devices_clip.is_empty() && !layout.device_scopes.is_empty()
    }

    fn read(&mut self) -> bool {
        self.traces.iter_mut().fold(false, |active, trace| trace.read(&self.source) || active)
    }

    fn show(&mut self, layout: &OverlayLayout, _layout_only: bool, commit: &mut Commit) {
        let slots = &layout.device_scopes;
        let view = if slots.is_empty() { OverlayRect::default() } else { layout.devices_clip };
        let shown = if self.clip.show_in(view, commit) { slots.len() } else { 0 };
        while self.traces.len() < shown {
            self.traces.push(Trace::new(&self.clip.layer, &self.color, self.line_w, commit));
        }
        for spare in &mut self.traces[shown..] {
            spare.shown = None;
            spare.container.set_hidden(true, commit);
        }
        for (trace, slot) in self.traces.iter_mut().zip(&slots[..shown]) {
            let now = Some((slot.device_id, slot.bounds));
            if trace.shown != now {
                if trace.shown.map(|(device, _)| device) != Some(slot.device_id) {
                    trace.clear();
                }
                trace.shown = now;
                trace.is_new = true;
                let (x, y) = (slot.bounds.x - view.x, slot.bounds.y - view.y);
                trace.container.show_in(OverlayRect { x, y, ..slot.bounds }, commit);
            }
            if trace.is_new {
                trace.draw(slot.bounds.w, slot.bounds.h, commit);
            }
        }
    }
}
