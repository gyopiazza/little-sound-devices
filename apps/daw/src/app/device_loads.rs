//! Starting plugins without holding up the user. A device is part of the project at once and
//! shows that it is loading; its plugin starts afterwards, one at a time.
//!
//! Most plugins only work if they are started on the main thread, which they then block for as
//! long as they take. All the DAW can do about that is to show why first, and to handle input
//! before the next one. The host says which ones can start in the background.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use daw_core::{
    DeviceId, PluginDescriptor, PluginHost, PluginInstance as _, Project, TrackId,
};
use gpui_kit::Context;

use super::DawApp;
use super::plugins::{DeviceStates, device_slots};

/// Time for the window to show that a plugin is loading, and to handle input between plugins.
pub(super) const BREATHER: Duration = Duration::from_millis(40);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceStatus {
    Ready,
    Loading,
    /// The plugin did not start, for this reason.
    Failed(String),
}

#[derive(Default)]
pub(super) struct DeviceLoads {
    waiting: VecDeque<DeviceId>,
    /// The device whose plugin is starting. A result for any other device is out of date.
    current: Option<DeviceId>,
    failed: HashMap<DeviceId, String>,
    is_running: bool,
}

impl DeviceLoads {
    fn is_loading(&self, id: DeviceId) -> bool {
        self.current == Some(id) || self.waiting.contains(&id)
    }

    /// Whether every plugin asked for has started or failed.
    pub(super) fn are_done(&self) -> bool {
        self.current.is_none() && self.waiting.is_empty()
    }

    /// The device is gone, or its plugin was started in another way.
    pub(super) fn forget(&mut self, id: DeviceId) {
        self.waiting.retain(|waiting| *waiting != id);
        self.current = self.current.filter(|current| *current != id);
        self.failed.remove(&id);
    }

    /// Load nothing that was asked for until now.
    pub(super) fn cancel(&mut self) {
        self.waiting.clear();
        self.current = None;
    }

    pub(super) fn fail(&mut self, id: DeviceId, reason: String) {
        self.failed.insert(id, reason);
    }

    /// Forget everything, except that the task of `previous` is there to take on what comes next.
    pub(super) fn still_running(self, previous: &Self) -> Self {
        Self {
            is_running: previous.is_running,
            ..self
        }
    }
}

struct Load {
    device_id: DeviceId,
    descriptor: PluginDescriptor,
    /// `(sample rate, maximum block size)`.
    audio_format: (f64, usize),
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    pub fn device_status(&self, id: DeviceId) -> DeviceStatus {
        if self.plugin_instances.contains_key(&id) {
            DeviceStatus::Ready
        } else if self.device_loads.is_loading(id) {
            DeviceStatus::Loading
        } else if let Some(reason) = self.device_loads.failed.get(&id) {
            DeviceStatus::Failed(reason.clone())
        } else {
            DeviceStatus::Ready
        }
    }

    /// Start the plugin of a project device soon, with its settings from
    /// `unloaded_device_states` if there are any.
    pub(super) fn queue_device(&mut self, id: DeviceId, cx: &mut Context<Self>) {
        self.device_loads.failed.remove(&id);
        if !self.device_loads.is_loading(id) {
            self.device_loads.waiting.push_back(id);
        }
        self.run_device_loads(cx);
    }

    /// Queue every project device without a live plugin, restoring its settings from
    /// `device_states` or `unloaded_device_states`, and sync bypass flags. Plugins that failed
    /// before get another chance.
    pub(super) fn load_missing_devices(
        &mut self,
        device_states: &DeviceStates,
        cx: &mut Context<Self>,
    ) {
        let slots: Vec<(TrackId, DeviceId, bool)> = device_slots(&self.project)
            .map(|(track_id, d)| (track_id, d.id, d.bypassed))
            .collect();
        for (track_id, device_id, bypassed) in slots {
            if self.plugin_instances.contains_key(&device_id) {
                self.send_device_bypass(track_id, device_id, bypassed);
                continue;
            }
            if let Some(state) = device_states.get(&device_id) {
                self.unloaded_device_states.insert(device_id, state.clone());
            }
            self.queue_device(device_id, cx);
        }
    }

    fn run_device_loads(&mut self, cx: &mut Context<Self>) {
        if self.device_loads.is_running {
            return;
        }
        self.device_loads.is_running = true;
        let host = Arc::clone(&self.host);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BREATHER).await;
                let Ok(Some(load)) = this.update(cx, |app, _| app.next_device_load()) else {
                    break;
                };
                let (rate, block) = load.audio_format;
                let descriptor = load.descriptor;
                // Never while the app is borrowed: plugins may run the event loop meanwhile.
                let result = if host.starts_in_background(&descriptor) {
                    let host = Arc::clone(&host);
                    cx.background_executor()
                        .spawn(async move {
                            host.instantiate(&descriptor, rate, block)
                                .map_err(|e| e.to_string())
                        })
                        .await
                } else {
                    host.instantiate(&descriptor, rate, block)
                        .map_err(|e| e.to_string())
                };
                let finished = this.update(cx, |app, cx| {
                    app.finish_device_load(load.device_id, result, cx);
                });
                if finished.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Whether a scan is running that may still find the plugin. Once done, it calls for all
    /// devices again.
    pub(super) fn waits_for_scan(&self, plugin: &PluginDescriptor) -> bool {
        self.scanning_plugins && !self.scanned_plugins.iter().any(|p| p.id == plugin.id)
    }

    fn next_device_load(&mut self) -> Option<Load> {
        let next = self.device_loads.waiting.iter().find_map(|&device_id| {
            let (_, slot) = device_slots(&self.project).find(|(_, d)| d.id == device_id)?;
            (!self.waits_for_scan(&slot.descriptor)).then(|| Load {
                device_id,
                descriptor: slot.descriptor.clone(),
                audio_format: self.plugin_audio_format(),
            })
        });
        if let Some(load) = &next {
            self.device_loads.waiting.retain(|id| *id != load.device_id);
            self.device_loads.current = Some(load.device_id);
        } else {
            self.device_loads.is_running = false;
        }
        next
    }

    /// Start the plugin of a waiting device right away, for what cannot be done without it.
    /// Problems are left for the next status message.
    pub(super) fn load_waiting_device(&mut self, id: DeviceId, cx: &mut Context<Self>) {
        if !self.device_loads.is_loading(id) {
            return;
        }
        let slot = device_slots(&self.project).find(|(_, d)| d.id == id);
        let Some(descriptor) = slot.map(|(_, d)| d.descriptor.clone()) else {
            return;
        };
        // A result that is still on its way is out of date from here on.
        self.device_loads.forget(id);
        let (rate, block) = self.plugin_audio_format();
        let result = self
            .host
            .instantiate(&descriptor, rate, block)
            .map_err(|e| e.to_string());
        self.settle_device(id, result, cx);
    }

    fn finish_device_load(
        &mut self,
        device_id: DeviceId,
        result: Result<H::Instance, String>,
        cx: &mut Context<Self>,
    ) {
        if self.device_loads.current != Some(device_id) {
            // Removed meanwhile, or wanted again for another project or audio device.
            return;
        }
        self.device_loads.current = None;
        self.settle_device(device_id, result, cx);
        self.add_plugin_issues_to_status();
        self.profile_mark_frame_demand();
        self.notify_all(cx);
    }

    /// Put a plugin that has started to work, or note why it has not.
    fn settle_device(
        &mut self,
        device_id: DeviceId,
        result: Result<H::Instance, String>,
        cx: &mut Context<Self>,
    ) {
        let Some((track_id, name)) = device_slots(&self.project)
            .find(|(_, d)| d.id == device_id)
            .map(|(track_id, d)| (track_id, d.name.clone()))
        else {
            return;
        };
        match result {
            Ok(mut instance) => {
                let state = self.unloaded_device_states.get(&device_id).cloned();
                self.restore_device(device_id, &name, &mut instance, state.as_deref());
                self.learn_plugin_kind(track_id, device_id, instance.descriptor(), cx);
                self.attach_device(track_id, device_id, instance);
                // Listed before, perhaps while there was nothing to list yet.
                if self.plugin_param_cache.contains_key(&device_id) {
                    self.refresh_plugin_params(device_id);
                }
            }
            Err(err) => {
                self.report_plugin_issue(format!("{name} failed to load ({err})"));
                self.device_loads.fail(device_id, err);
            }
        }
    }
}

/// Where a device belongs among those of its track that `is_live`, or `None` if it is last.
pub(super) fn live_index(
    project: &Project,
    id: DeviceId,
    is_live: impl Fn(DeviceId) -> bool,
) -> Option<usize> {
    let mut live = project.track_of_device(id)?.devices.iter().map(|d| d.id);
    let index = live
        .by_ref()
        .take_while(|d| *d != id)
        .filter(|d| is_live(*d))
        .count();
    live.any(is_live).then_some(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AutomationDevice;
    use crate::app::test_support::{
        TestPluginHost, background_synth_descriptor, finish_device_loads, synth_descriptor,
        unlabelled_synth_descriptor,
    };
    use crate::app::tests::open_test_daw;
    use daw_core::{
        DeviceParamChange, FocusTarget, ParamChange, PluginKind, TrackKind,
    };
    use gpui_kit::{Entity, TestAppContext};

    type TestApp = Entity<DawApp<TestPluginHost>>;

    fn add(app: &TestApp, plugin: PluginDescriptor, cx: &mut TestAppContext) -> DeviceId {
        app.update(cx, |a, cx| {
            let track_id = a.project.tracks[0].id;
            a.insert_plugin(track_id, plugin, cx);
            a.project.tracks[0].devices.last().unwrap().id
        })
    }

    fn broken_plugin() -> PluginDescriptor {
        PluginDescriptor {
            id: "test:broken".into(),
            ..synth_descriptor()
        }
    }

    fn status(app: &TestApp, id: DeviceId, cx: &mut TestAppContext) -> DeviceStatus {
        app.read_with(cx, |a, _| a.device_status(id))
    }

    #[gpui_kit::test]
    fn devices_are_there_before_their_plugins(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let first = add(&app, synth_descriptor(), cx);
        let second = add(&app, background_synth_descriptor(), cx);
        for id in [first, second] {
            assert_eq!(status(&app, id, cx), DeviceStatus::Loading);
        }
        app.update(cx, |a, cx| {
            assert!(a.plugin_instances.is_empty());
            let track_id = a.project.tracks[0].id;
            a.open_device_editor(track_id, first, cx);
            assert_eq!(
                a.status_message.as_deref(),
                Some("Test Synth is still loading")
            );
        });
        finish_device_loads(cx);
        app.read_with(cx, |a, _| {
            assert_eq!(a.plugin_instances.len(), 2);
            for id in [first, second] {
                assert_eq!(a.device_status(id), DeviceStatus::Ready);
                assert!(a.plugin_instances.contains_key(&id));
            }
            assert!(!a.device_loads.is_running);
        });
    }

    #[gpui_kit::test]
    fn a_plugin_that_fails_stays_with_its_reason(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let broken = add(&app, broken_plugin(), cx);
        let working = add(&app, synth_descriptor(), cx);
        finish_device_loads(cx);
        assert_eq!(
            status(&app, broken, cx),
            DeviceStatus::Failed("unsupported".into())
        );
        assert_eq!(status(&app, working, cx), DeviceStatus::Ready);
        app.update(cx, |a, cx| {
            let message = a.status_message.clone().unwrap();
            assert!(
                message.contains("failed to load (unsupported)"),
                "{message}"
            );
            // Another chance, for example after a scan.
            a.load_missing_devices(&DeviceStates::new(), cx);
            assert_eq!(a.device_status(broken), DeviceStatus::Loading);
        });
    }

    #[gpui_kit::test]
    fn a_device_removed_while_loading_is_gone(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let id = add(&app, background_synth_descriptor(), cx);
        app.update(cx, |a, cx| {
            // Its plugin is starting right now.
            assert_eq!(a.next_device_load().unwrap().device_id, id);
            a.undo(cx);
            assert!(a.project.tracks[0].devices.is_empty());
            let host = Arc::clone(&a.host);
            let late = host.instantiate(&synth_descriptor(), 48_000.0, 512);
            a.finish_device_load(id, late, cx);
            assert!(a.plugin_instances.is_empty());
            a.redo(cx);
        });
        finish_device_loads(cx);
        app.read_with(cx, |a, _| {
            assert!(a.plugin_instances.contains_key(&id));
        });
    }

    #[gpui_kit::test]
    fn settings_survive_saving_while_the_plugin_loads(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let id = add(&app, synth_descriptor(), cx);
        finish_device_loads(cx);
        app.update(cx, |a, cx| {
            a.plugin_instances[&id].patch.lock().wavetable = 5;
            let states = a.capture_device_states(&[id]);
            a.close_all_plugins();
            a.load_missing_devices(&states, cx);
            assert_eq!(a.device_status(id), DeviceStatus::Loading);
            assert_eq!(a.capture_device_states(&[id]), states);
        });
        finish_device_loads(cx);
        app.read_with(cx, |a, _| {
            assert_eq!(a.plugin_instances[&id].patch.lock().wavetable, 5);
            assert!(a.unloaded_device_states.is_empty());
        });
    }

    #[gpui_kit::test]
    fn plugins_wait_for_the_first_scan(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        app.update(cx, |a, _| {
            a.scanning_plugins = true;
            a.scanned_plugins = Arc::from([]);
        });
        let id = add(&app, synth_descriptor(), cx);
        finish_device_loads(cx);
        assert_eq!(status(&app, id, cx), DeviceStatus::Loading);
        app.update(cx, |a, cx| {
            a.scanning_plugins = false;
            a.load_missing_devices(&DeviceStates::new(), cx);
        });
        finish_device_loads(cx);
        app.read_with(cx, |a, _| assert!(a.plugin_instances.contains_key(&id)));
    }

    #[gpui_kit::test]
    fn plugins_found_during_a_scan_do_not_wait_for_it(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        app.update(cx, |a, _| {
            a.scanning_plugins = true;
            a.scanned_plugins = Arc::from([]);
        });
        let waiting = add(&app, broken_plugin(), cx);
        finish_device_loads(cx);
        // The user drops the bundle of another plugin on the window.
        app.update(cx, |a, _| a.scanned_plugins = Arc::from([synth_descriptor()]));
        let dropped = add(&app, synth_descriptor(), cx);
        finish_device_loads(cx);
        assert_eq!(status(&app, dropped, cx), DeviceStatus::Ready);
        assert_eq!(status(&app, waiting, cx), DeviceStatus::Loading);
        app.update(cx, |a, cx| {
            assert!(!a.device_loads.are_done());
            a.scanning_plugins = false;
            a.load_missing_devices(&DeviceStates::new(), cx);
        });
        finish_device_loads(cx);
        assert_eq!(
            status(&app, waiting, cx),
            DeviceStatus::Failed("unsupported".into())
        );
        app.read_with(cx, |a, _| assert!(a.device_loads.are_done()));
    }

    #[gpui_kit::test]
    fn no_problem_hides_another(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let refuses = add(&app, synth_descriptor(), cx);
        add(&app, broken_plugin(), cx);
        app.update(cx, |a, _| {
            a.unloaded_device_states.insert(refuses, Vec::new());
            a.status_message = Some("Opened Song (1 warning(s): no kick.wav)".into());
        });
        finish_device_loads(cx);
        let expected = "Opened Song (1 warning(s): no kick.wav) \
                        · Test Synth could not restore its settings (empty state) \
                        · Test Synth failed to load (unsupported)";
        app.update(cx, |a, cx| {
            assert_eq!(a.status_message.as_deref(), Some(expected));
            // It fails again.
            a.load_missing_devices(&DeviceStates::new(), cx);
        });
        finish_device_loads(cx);
        app.read_with(cx, |a, _| {
            assert_eq!(a.status_message.as_deref(), Some(expected));
        });
    }

    #[gpui_kit::test]
    fn undoing_a_parameter_does_not_wait_for_the_queue(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let ids = [0; 2].map(|_| add(&app, synth_descriptor(), cx));
        let id = ids[1];
        finish_device_loads(cx);
        app.update(cx, |a, cx| {
            let track_id = a.project.tracks[0].id;
            let change = ParamChange {
                id: 3,
                before: 0.5,
                after: 0.9,
            };
            let changes = vec![DeviceParamChange {
                device_id: id,
                change,
            }];
            let focus = FocusTarget::Device {
                track_id,
                device_id: id,
            };
            a.history
                .push_param_changes("Set", a.project.clone(), focus, changes);
            a.plugin_instances[&id].patch.lock().params[3] = 0.9;

            // The buffer size changes, and the user undoes before the plugins are back.
            let states = a.capture_all_device_states();
            a.close_all_plugins();
            a.load_missing_devices(&states, cx);
            a.undo(cx);
            let saved = a.capture_device_states(&[id]);
            assert_eq!(a.plugin_instances[&id].patch.lock().params[3], 0.5);
            assert_ne!(saved[&id], states[&id]);
            assert_eq!(a.device_status(ids[0]), DeviceStatus::Loading);

            // Removing the device and bringing it back keeps the value too.
            a.undo(cx);
            a.redo(cx);
        });
        finish_device_loads(cx);
        app.read_with(cx, |a, _| {
            assert_eq!(a.plugin_instances.len(), 2);
            assert_eq!(a.plugin_instances[&id].patch.lock().params[3], 0.5);
        });
    }

    #[gpui_kit::test]
    fn plugins_come_back_if_the_audio_device_fails(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let id = add(&app, synth_descriptor(), cx);
        finish_device_loads(cx);
        app.update(cx, |a, cx| {
            a.plugin_instances[&id].patch.lock().wavetable = 5;
            a.set_audio_device(Some("no such device".into()), cx);
            let message = a.status_message.as_deref().unwrap();
            assert!(message.starts_with("Audio config failed"), "{message}");
            assert_eq!(a.device_status(id), DeviceStatus::Loading);
        });
        finish_device_loads(cx);
        app.read_with(cx, |a, _| {
            assert_eq!(a.plugin_instances[&id].patch.lock().wavetable, 5);
        });
    }

    #[gpui_kit::test]
    fn a_chosen_parameter_survives_reloading(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let id = add(&app, synth_descriptor(), cx);
        finish_device_loads(cx);
        app.update(cx, |a, cx| {
            let track_id = a.project.tracks[0].id;
            a.set_automation_pick_device(track_id, AutomationDevice::Device(id), cx);
            let states = a.capture_all_device_states();
            a.close_all_plugins();
            a.load_missing_devices(&states, cx);
        });
        finish_device_loads(cx);
        app.update(cx, |a, cx| {
            let track_id = a.project.tracks[0].id;
            a.add_automation_lane_from_pick(track_id, cx);
            assert_eq!(a.project.tracks[0].automation.len(), 1);
        });
    }

    #[gpui_kit::test]
    fn plugins_show_what_they_are_once_started(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let plugin = unlabelled_synth_descriptor();
        app.update(cx, |a, cx| {
            a.scanned_plugins = Arc::from([plugin.clone()]);
            let track_id = a.project.add_track(TrackKind::Audio, None);
            a.insert_plugin(track_id, plugin.clone(), cx);
        });
        finish_device_loads(cx);
        app.update(cx, |a, cx| {
            let track = a.project.tracks.last().unwrap();
            let track_id = track.id;
            assert_eq!(track.devices[0].descriptor.kind, PluginKind::Instrument);
            let message = a.status_message.clone().unwrap();
            assert!(message.contains("needs notes"), "{message}");
            let found = a.scanned_plugins[0].clone();
            assert_eq!(found.kind, PluginKind::Instrument);
            a.insert_plugin(track_id, found, cx);
            assert_eq!(a.project.track(track_id).unwrap().devices.len(), 1);
        });
    }

    #[gpui_kit::test]
    fn plugins_take_their_place_in_the_chain(cx: &mut TestAppContext) {
        let (_, app) = open_test_daw(cx);
        let ids = [0; 3].map(|_| add(&app, synth_descriptor(), cx));
        app.read_with(cx, |a, _| {
            let index = |id, live: &[DeviceId]| live_index(&a.project, id, |d| live.contains(&d));
            assert_eq!(index(ids[0], &[]), None);
            assert_eq!(index(ids[2], &[ids[0], ids[1]]), None);
            assert_eq!(index(ids[0], &[ids[1], ids[2]]), Some(0));
            assert_eq!(index(ids[1], &[ids[0], ids[2]]), Some(1));
            assert_eq!(index(ids[1], &[ids[2]]), Some(0));
        });
    }
}
