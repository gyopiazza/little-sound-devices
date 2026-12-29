//! Per-device undo history for changes made inside a plugin's own window.
//!
//! Plugin formats report edits very differently (or not at all), so steps are found by
//! comparing a [`DeviceSnapshot`] taken after each interaction with the previous one.
//! These histories are separate from the project's [`crate::UndoHistory`]: undoing in a plugin
//! window never touches the project, and undoing in the project never steps through knob moves.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use crate::history::DEFAULT_MAX_HISTORY;
use crate::plugin::PluginInstance;

/// Above this many parameters changing at once, a step is a preset load rather than a gesture
/// and is restored through the plugin's full state.
const MAX_GESTURE_PARAMS: usize = 16;

/// Memory budget for the full-state blobs kept by one device.
const MAX_STATE_BYTES: usize = 64 * 1024 * 1024;

/// Smallest normalized difference treated as a real parameter change.
pub const PARAM_EPSILON: f64 = 1e-6;

/// One parameter moving between two normalized values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamChange {
    pub id: u32,
    pub before: f64,
    pub after: f64,
}

/// Comparable picture of a live plugin.
#[derive(Debug, Clone, Default)]
pub struct DeviceSnapshot {
    /// `(id, normalized value)`, sorted by id.
    params: Vec<(u32, f64)>,
    state: Arc<[u8]>,
}

impl DeviceSnapshot {
    pub fn capture(instance: &impl PluginInstance) -> Self {
        let mut params: Vec<(u32, f64)> = instance
            .parameters()
            .into_iter()
            .map(|p| (p.id, p.value_normalized))
            .collect();
        params.sort_unstable_by_key(|(id, _)| *id);
        Self {
            params,
            state: instance.save_state().unwrap_or_default().into(),
        }
    }

    fn value(&self, id: u32) -> Option<f64> {
        let index = self.params.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        Some(self.params[index].1)
    }

    fn changes_to(&self, after: &Self) -> Vec<ParamChange> {
        after
            .params
            .iter()
            .filter_map(|&(id, after)| {
                let before = self.value(id)?;
                ((before - after).abs() > PARAM_EPSILON).then_some(ParamChange {
                    id,
                    before,
                    after,
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
enum DeviceStep {
    Params(Vec<ParamChange>),
    State { before: Arc<[u8]>, after: Arc<[u8]> },
}

impl DeviceStep {
    fn state_bytes(&self) -> usize {
        match self {
            Self::Params(_) => 0,
            Self::State { before, after } => before.len() + after.len(),
        }
    }
}

/// What to apply to the plugin to reach the state before/after a step.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceRestore {
    Params(Vec<(u32, f64)>),
    State(Arc<[u8]>),
}

/// Undo/redo steps of one plugin instance.
#[derive(Debug, Clone)]
pub struct DeviceHistory {
    baseline: DeviceSnapshot,
    /// `false` when the plugin saves different bytes without being touched, which makes
    /// state-only changes undetectable.
    state_is_stable: bool,
    /// The DAW changed the plugin moments ago and its saved state may not show that yet, so
    /// state alone says nothing about what the user did.
    settling: bool,
    /// Parameters that automation moves.
    automated: HashSet<u32>,
    undo: VecDeque<DeviceStep>,
    redo: Vec<DeviceStep>,
}

impl DeviceHistory {
    pub fn new(instance: &impl PluginInstance) -> Self {
        let baseline = DeviceSnapshot::capture(instance);
        let state_is_stable =
            !baseline.state.is_empty() && DeviceSnapshot::capture(instance).state == baseline.state;
        Self {
            baseline,
            state_is_stable,
            settling: false,
            automated: HashSet::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    /// Automation moves exactly `params` from now on. Parameters it has let go of stay where it
    /// left them, which is accepted as not the user's doing; `now` is only called if there are any.
    pub fn set_automated(&mut self, params: HashSet<u32>, now: impl FnOnce() -> DeviceSnapshot) {
        let before = std::mem::replace(&mut self.automated, params);
        if before.is_subset(&self.automated) {
            return;
        }
        let now = now();
        for (id, value) in &mut self.baseline.params {
            if before.contains(id) && !self.automated.contains(id) {
                *value = now.value(*id).unwrap_or(*value);
            }
        }
        self.baseline.state = now.state;
    }

    /// Compare the plugin with the last known snapshot and record one step if the user changed
    /// something. Automated parameters move on their own and are ignored.
    pub fn observe(&mut self, now: DeviceSnapshot) -> bool {
        let before = std::mem::replace(&mut self.baseline, now);
        let now = &self.baseline;
        let mut changes = before.changes_to(now);
        changes.retain(|c| !self.automated.contains(&c.id));

        // Automation also moves the saved state, so state alone proves nothing then.
        let state_changed = self.state_is_stable
            && !self.settling
            && self.automated.is_empty()
            && before.state != now.state;
        let is_gesture = (1..=MAX_GESTURE_PARAMS).contains(&changes.len());
        let step = if state_changed && !is_gesture {
            DeviceStep::State {
                before: before.state,
                after: Arc::clone(&now.state),
            }
        } else if !changes.is_empty() {
            DeviceStep::Params(changes)
        } else {
            return false;
        };

        self.redo.clear();
        self.undo.push_back(step);
        self.trim();
        true
    }

    /// The parameter that the last step moved, if it moved only one.
    pub fn last_param(&self) -> Option<u32> {
        match self.undo.back()? {
            DeviceStep::Params(changes) => match changes[..] {
                [change] => Some(change.id),
                _ => None,
            },
            DeviceStep::State { .. } => None,
        }
    }

    /// Accept the plugin's present state without recording a step (after changes that did not
    /// come from its window).
    pub fn rebase(&mut self, now: DeviceSnapshot) {
        self.baseline = now;
    }

    /// [`Self::rebase`] right after the DAW changed the plugin. Some plugins update their saved
    /// state only with the next audio block; call [`Self::settle`] once that has passed.
    pub fn rebase_unsettled(&mut self, now: DeviceSnapshot) {
        self.rebase(now);
        self.settling = true;
    }

    /// The saved state has caught up with the DAW's last change. Parameters the user moved in
    /// the meantime are left for [`Self::observe`] to find.
    pub fn settle(&mut self, now: DeviceSnapshot) {
        self.baseline.state = now.state;
        self.settling = false;
    }

    pub fn undo(&mut self) -> Option<DeviceRestore> {
        let step = self.undo.pop_back()?;
        let restore = match &step {
            DeviceStep::Params(changes) => {
                DeviceRestore::Params(changes.iter().map(|c| (c.id, c.before)).collect())
            }
            DeviceStep::State { before, .. } => DeviceRestore::State(Arc::clone(before)),
        };
        self.redo.push(step);
        Some(restore)
    }

    pub fn redo(&mut self) -> Option<DeviceRestore> {
        let step = self.redo.pop()?;
        let restore = match &step {
            DeviceStep::Params(changes) => {
                DeviceRestore::Params(changes.iter().map(|c| (c.id, c.after)).collect())
            }
            DeviceStep::State { after, .. } => DeviceRestore::State(Arc::clone(after)),
        };
        self.undo.push_back(step);
        Some(restore)
    }

    fn trim(&mut self) {
        let mut bytes: usize = self.undo.iter().map(DeviceStep::state_bytes).sum();
        while self.undo.len() > DEFAULT_MAX_HISTORY
            || (bytes > MAX_STATE_BYTES && self.undo.len() > 1)
        {
            let Some(oldest) = self.undo.pop_front() else {
                break;
            };
            bytes -= oldest.state_bytes();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(params: &[(u32, f64)], state: &[u8]) -> DeviceSnapshot {
        DeviceSnapshot {
            params: params.to_vec(),
            state: state.into(),
        }
    }

    fn history(params: &[(u32, f64)], state: &[u8]) -> DeviceHistory {
        DeviceHistory {
            baseline: snapshot(params, state),
            state_is_stable: true,
            settling: false,
            automated: HashSet::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    #[test]
    fn knob_gesture_is_one_param_step_that_undoes_and_redoes() {
        let mut h = history(&[(1, 0.2), (2, 0.5)], b"a");
        assert!(h.observe(snapshot(&[(1, 0.8), (2, 0.5)], b"b")));
        assert!(!h.observe(snapshot(&[(1, 0.8), (2, 0.5)], b"b")));
        assert_eq!(h.undo(), Some(DeviceRestore::Params(vec![(1, 0.2)])));
        assert_eq!(h.undo(), None);
        assert_eq!(h.redo(), Some(DeviceRestore::Params(vec![(1, 0.8)])));
    }

    #[test]
    fn preset_and_hidden_changes_restore_the_full_state() {
        let before: Vec<(u32, f64)> = (0..40).map(|id| (id, 0.0)).collect();
        let after: Vec<(u32, f64)> = (0..40).map(|id| (id, 1.0)).collect();
        let mut h = history(&before, b"init");
        assert!(h.observe(snapshot(&after, b"preset")));
        assert!(h.observe(snapshot(&after, b"wavetable")));
        assert_eq!(h.undo(), Some(DeviceRestore::State(b"preset"[..].into())));
        assert_eq!(h.undo(), Some(DeviceRestore::State(b"init"[..].into())));
    }

    #[test]
    fn automation_and_unstable_states_do_not_create_steps() {
        let mut h = history(&[(1, 0.2)], b"a");
        h.set_automated(HashSet::from([1]), || unreachable!());
        assert!(!h.observe(snapshot(&[(1, 0.9)], b"b")));
        h.set_automated(HashSet::new(), || snapshot(&[(1, 0.9)], b"b"));
        h.state_is_stable = false;
        assert!(!h.observe(snapshot(&[(1, 0.9)], b"c")));
        assert!(h.observe(snapshot(&[(1, 0.1)], b"d")));
    }

    #[test]
    fn a_value_automation_left_behind_is_not_the_users() {
        let mut h = history(&[(1, 0.2), (2, 0.5)], b"a");
        h.set_automated(HashSet::from([1]), || unreachable!());
        // The user has already moved the second one when the automation is removed.
        h.set_automated(HashSet::new(), || snapshot(&[(1, 0.9), (2, 0.7)], b"b"));
        assert!(h.observe(snapshot(&[(1, 0.9), (2, 0.7)], b"b")));
        assert_eq!(h.undo(), Some(DeviceRestore::Params(vec![(2, 0.5)])));
        // From here on it is the user's again.
        assert!(h.observe(snapshot(&[(1, 0.4), (2, 0.7)], b"c")));
        assert_eq!(h.undo(), Some(DeviceRestore::Params(vec![(1, 0.9)])));
    }

    #[test]
    fn a_late_state_after_an_undo_is_not_a_step() {
        let mut h = history(&[(1, 0.2)], b"low");
        h.observe(snapshot(&[(1, 0.8)], b"high"));
        h.undo();
        h.rebase_unsettled(snapshot(&[(1, 0.2)], b"high"));
        assert!(!h.observe(snapshot(&[(1, 0.2)], b"low")));
        h.settle(snapshot(&[(1, 0.2)], b"low"));
        assert!(!h.observe(snapshot(&[(1, 0.2)], b"low")));
        assert_eq!(h.redo(), Some(DeviceRestore::Params(vec![(1, 0.8)])));

        // The user is faster than the plugin: the gesture still counts.
        h.rebase_unsettled(snapshot(&[(1, 0.8)], b"low"));
        h.settle(snapshot(&[(1, 0.5)], b"mid"));
        assert!(h.observe(snapshot(&[(1, 0.5)], b"mid")));
        assert_eq!(h.undo(), Some(DeviceRestore::Params(vec![(1, 0.8)])));
    }

    #[test]
    fn a_new_step_clears_redo() {
        let mut h = history(&[(1, 0.0)], b"a");
        h.observe(snapshot(&[(1, 0.5)], b"b"));
        h.undo();
        h.rebase(snapshot(&[(1, 0.0)], b"a"));
        h.observe(snapshot(&[(1, 0.7)], b"c"));
        assert_eq!(h.redo(), None);
    }
}
