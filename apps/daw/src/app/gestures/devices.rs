//! Dragging devices to another place in their chain, by a card in the Devices Panel.

use daw_core::{DawHost, DeviceId, TrackId};
use daw_ui::theme;
use gpui_kit::*;

use super::super::DawApp;
use super::{DRAG_THRESHOLD_PX, DragState};

/// Where dragged devices land if they are dropped now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceDrop {
    /// See [`daw_core::Project::move_devices`].
    pub gap: usize,
    /// Where the line that shows the gap starts in the visible part of the chain.
    pub line: f32,
}

impl<H: DawHost> DawApp<H> {
    /// The mouse was pressed on a card, on something that may be a control.
    pub fn press_device(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.drag.pressed_card = true;
        if self.drag.pressed_control {
            self.select_pressed_device(device_id, &Modifiers::default(), cx);
            return;
        }
        let click_selects = self.select_pressed_device(device_id, &ev.modifiers, cx);
        if ev.button == MouseButton::Left && self.selected_devices().contains(&device_id) {
            self.drag.state = Some(DragState::MoveDevice {
                track_id,
                device_id,
                start: ev.position,
                position: ev.position,
                has_dragged: false,
                click_selects,
            });
        }
    }

    pub(super) fn drag_device(
        &mut self,
        drag: DragState,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        let DragState::MoveDevice { track_id, device_id, start, has_dragged, click_selects, .. } = drag
        else {
            return;
        };
        let position = ev.position;
        if !has_dragged && (position - start).magnitude() < f64::from(DRAG_THRESHOLD_PX) {
            return;
        }
        let has_dragged = true;
        self.drag.state = Some(DragState::MoveDevice {
            track_id,
            device_id,
            start,
            position,
            has_dragged,
            click_selects,
        });
        self.sync_drag_cursor(cx);
        self.notify_devices(cx);
    }

    pub(super) fn drop_device(&mut self, drag: DragState, cx: &mut Context<Self>) {
        if let DragState::MoveDevice { track_id, device_id, has_dragged: true, .. } = drag {
            if let Some(DeviceDrop { gap, .. }) = self.drop_of_device(drag) {
                self.move_devices(track_id, &self.devices_to_change(device_id), gap, cx);
            }
            self.notify_devices(cx);
        }
    }

    pub fn device_drop(&self) -> Option<DeviceDrop> {
        self.drag.state.and_then(|drag| self.drop_of_device(drag))
    }

    /// Where the dragged devices would land: before the first card whose middle is after the
    /// pointer. `None` where they cannot go, or are already.
    fn drop_of_device(&self, drag: DragState) -> Option<DeviceDrop> {
        let DragState::MoveDevice { track_id, device_id, position, has_dragged: true, .. } = drag else {
            return None;
        };
        let view = self.devices_scroll.bounds();
        // Another track is shown if an agent has deleted this one.
        if track_id != self.project.selected_track || !view.contains(&position) {
            return None;
        }
        // The cards are where they would be without scrolling.
        let scrolled = self.devices_scroll.offset().x;
        let count = self.project.track(track_id)?.devices.len();
        let cards = (0..count).map_while(|i| self.devices_scroll.bounds_for_item(i));
        let cards: Vec<Bounds<Pixels>> = cards.collect();
        let gap = cards.iter().take_while(|card| card.center().x + scrolled <= position.x).count();
        let t = theme();
        let half_space = px(t.space.s8 * 0.5);
        let edge = match cards.get(gap) {
            Some(card) => card.left() - half_space,
            None => cards.last()?.right() + half_space,
        };
        let line = f32::from(edge + scrolled - view.left()) - t.stroke.thick * 0.5;
        let devices = self.devices_to_change(device_id);
        self.project.can_move_devices(track_id, &devices, gap).then(|| DeviceDrop {
            gap,
            line: line.clamp(0.0, (f32::from(view.size.width) - t.stroke.thick).max(0.0)),
        })
    }
}

#[cfg(test)]
mod tests;
