//! The devices of a track, in the order they are heard.

use super::*;

pub(super) struct DeviceNode {
    pub(super) id: DeviceId,
    pub(super) bypassed: bool,
    pub(super) processor: Box<dyn AudioProcessor>,
    /// Of what it puts out, while its track is watched.
    meter: Meter,
}

impl DeviceNode {
    pub(super) fn new(id: DeviceId, processor: Box<dyn AudioProcessor>) -> Self {
        Self { id, bypassed: false, processor, meter: Meter::default() }
    }
}

/// Fixed-capacity inline device chain (zero heap allocations on insert/remove/move).
pub(super) struct DeviceChain {
    pub(super) slots: [Option<DeviceNode>; MAX_DEVICES_PER_TRACK],
    pub(super) len: usize,
    /// Since [`Self::meter_levels`] was last called.
    is_measured: bool,
}

impl DeviceChain {
    pub(super) const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_DEVICES_PER_TRACK],
            len: 0,
            is_measured: false,
        }
    }

    /// The levels after a block. They fall if the track had nothing for the devices to do.
    pub(super) fn meter_levels(
        &mut self,
        ballistics: &Ballistics,
    ) -> impl Iterator<Item = (DeviceId, MeterLevel)> {
        let is_measured = std::mem::take(&mut self.is_measured);
        self.slots[..self.len].iter_mut().flatten().map(move |node| {
            if !is_measured {
                node.meter.fall(ballistics);
            }
            (node.id, node.meter.level())
        })
    }

    pub(super) fn are_silent(&self) -> bool {
        self.slots[..self.len].iter().flatten().all(|node| node.meter.level().is_silent())
    }

    /// Nobody looks at the meters any more.
    pub(super) fn reset_meters(&mut self) {
        for node in self.slots[..self.len].iter_mut().flatten() {
            node.meter = Meter::default();
        }
    }

    #[inline]
    pub(super) fn has_active(&self) -> bool {
        self.slots[..self.len]
            .iter()
            .flatten()
            .any(|d| !d.bypassed)
    }

    pub(super) fn insert(&mut self, node: DeviceNode) -> Option<Box<dyn AudioProcessor>> {
        if self.len < MAX_DEVICES_PER_TRACK {
            self.slots[self.len] = Some(node);
            self.len += 1;
            None
        } else {
            Some(node.processor)
        }
    }

    pub(super) fn remove(&mut self, device_id: DeviceId) -> Option<DeviceNode> {
        let pos = self.slots[..self.len]
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|d| d.id == device_id))?;
        let removed = self.slots[pos].take();
        for i in pos..self.len - 1 {
            self.slots[i] = self.slots[i + 1].take();
        }
        self.len -= 1;
        removed
    }

    pub(super) fn move_to(&mut self, device_id: DeviceId, index: usize) {
        let devices = &mut self.slots[..self.len];
        let is_wanted = |slot: &Option<DeviceNode>| slot.as_ref().is_some_and(|d| d.id == device_id);
        let Some(from) = devices.iter().position(is_wanted) else {
            return;
        };
        let to = index.min(devices.len() - 1);
        if from < to {
            devices[from..=to].rotate_left(1);
        } else {
            devices[to..=from].rotate_right(1);
        }
    }

    pub(super) fn set_bypass(&mut self, device_id: DeviceId, bypassed: bool) -> bool {
        for node in self.slots[..self.len].iter_mut().flatten() {
            if node.id == device_id {
                node.bypassed = bypassed;
                return true;
            }
        }
        false
    }

    /// Queue a value for a parameter on a device's processor. Returns `false` if not found.
    pub(super) fn set_parameter(&mut self, device_id: DeviceId, param_id: u32, normalized: f64) -> bool {
        for node in self.slots[..self.len].iter_mut().flatten() {
            if node.id == device_id {
                node.processor.set_parameter(param_id, normalized);
                return true;
            }
        }
        false
    }

    pub(super) fn prepare_all(&mut self, sample_rate: f64, max_block_size: usize) {
        for node in self.slots[..self.len].iter_mut().flatten() {
            node.processor.prepare(sample_rate, max_block_size);
        }
    }

    pub(super) fn process_in_place(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        midi_buf: &mut Vec<MidiEvent>,
        midi_out_buf: &mut MidiBuffer,
        context: &ProcessContext,
        flushing_all_notes_off: bool,
        watch: Option<Watch<'_>>,
    ) -> bool {
        let mut midi_replaced = false;
        self.is_measured |= watch.is_some();
        for (index, node) in self.slots[..self.len].iter_mut().flatten().enumerate() {
            if !node.bypassed {
                midi_out_buf.clear();
                node.processor.process(
                    left,
                    right,
                    midi_buf,
                    midi_out_buf,
                    context,
                );
                if midi_out_buf.is_replaced() {
                    midi_replaced = true;
                    // On a Stop/Seek All-Notes-Off flush, ensure downstream synths
                    // still receive CC 123 (All Notes Off) even if an upstream MIDI FX
                    // replaced this block's MIDI stream.
                    if flushing_all_notes_off
                        && !midi_out_buf.as_slice().iter().any(|e| {
                            matches!(
                                e.kind,
                                MidiEventKind::ControlChange {
                                    controller: 123,
                                    ..
                                }
                            )
                        })
                    {
                        midi_out_buf.push(MidiEvent {
                            sample_offset: 0,
                            kind: MidiEventKind::ControlChange {
                                channel: 0,
                                controller: 123,
                                value: 0,
                            },
                        });
                    }
                    midi_out_buf.sort_by_offset();
                    midi_out_buf.swap_events(midi_buf);
                }
            }
            match watch {
                Some(watch) if node.bypassed => node.meter.fall(watch.ballistics),
                Some(watch) => {
                    node.meter.measure(left, right, watch.ballistics);
                    watch.scopes.write(index, node.id, left, right);
                }
                None => {}
            }
        }
        midi_replaced
    }

    pub(super) fn retire_all(&mut self, drop_tx: &mut RetireQueue) {
        for slot in &mut self.slots[..self.len] {
            if let Some(node) = slot.take() {
                drop_tx.retire(RetiredResource::Processor(node.processor));
            }
        }
        self.len = 0;
    }
}
