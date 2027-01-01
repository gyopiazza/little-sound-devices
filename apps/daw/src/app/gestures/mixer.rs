//! Dragging the mixer controls of one track or of several selected ones.

use daw_core::{DawHost, MixerParam, Project, TrackId};
use gpui_kit::Context;

use super::super::DawApp;

/// The value of a control that can be dragged, or `None` if the track does not have it.
pub(super) fn mixer_value(project: &Project, track_id: TrackId, param: MixerParam) -> Option<f32> {
    let track = project.track(track_id)?;
    match param {
        MixerParam::Volume => Some(track.volume),
        MixerParam::Pan => Some(track.pan),
        MixerParam::Send(return_id) => project.send_amount(track_id, return_id),
        MixerParam::Mute => None,
    }
}

/// Where a control goes that was at `start` when another one is dragged `from` one value `to`
/// another. What is between them stays the same: decibels for volumes, unless the dragged one was
/// silent, and the difference for all others.
fn moved_along(param: MixerParam, start: f32, from: f32, to: f32) -> f32 {
    if param == MixerParam::Volume && from > 0.0 {
        start * (to / from)
    } else {
        start + (to - from)
    }
}

impl<H: DawHost> DawApp<H> {
    /// Set a control of the dragged track, and move that of the tracks selected together with it
    /// along. It starts from the values before the drag, so that those that reach an end keep their
    /// distance when it goes back.
    pub(super) fn drag_mixer_param(
        &mut self,
        track_id: TrackId,
        param: MixerParam,
        value: f32,
        cx: &mut Context<Self>,
    ) {
        let start = |id| mixer_value(&self.drag.undo.as_ref()?.before, id, param);
        let from = start(track_id).unwrap_or(value);
        let others = self.project.tracks_to_change(track_id).into_iter().filter(|id| *id != track_id);
        let mut changes: Vec<(TrackId, f32)> = others
            .filter_map(|id| Some((id, moved_along(param, start(id)?, from, value))))
            .collect();
        changes.push((track_id, value));
        for (id, value) in changes {
            match param {
                MixerParam::Volume => self.set_track_volume(id, value, cx),
                MixerParam::Pan => self.set_track_pan(id, value, cx),
                MixerParam::Send(return_id) => self.set_send(id, return_id, value, cx),
                MixerParam::Mute => {}
            }
        }
    }

    /// Whether any of the dragged controls is not where it was before.
    pub(super) fn mixer_param_changed(
        &self,
        track_id: TrackId,
        param: MixerParam,
        before: &Project,
    ) -> bool {
        self.project.tracks_to_change(track_id).into_iter().any(|id| {
            let values = mixer_value(before, id, param).zip(mixer_value(&self.project, id, param));
            values.is_some_and(|(old, new)| (old - new).abs() > 1e-4)
        })
    }
}

#[cfg(test)]
mod tests;
