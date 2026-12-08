//! Root `DawApp<H>` entity: coordinates `Project` state, lock-free `AudioEngine`,
//! generic `PluginHost` scanning/hosting, idle-safe 20Hz playback polling,
//! keyboard shortcuts, and smooth drag interactions.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use daw_core::{
    AudioClip, ClipId, ClipKind, DeviceId, EngineCommand, MeterLevel, MeterSnapshot, MidiClip,
    MidiNote, PluginDescriptor, PluginHost, PluginInstance as _, Project, TrackId, TrackKind,
    TransportSnapshot, beats_to_samples,
};
use daw_engine::{AudioEngine, load_audio_file};
use daw_ui::StudioPalette;
use gpui_kit::{
    component::resizable::{resizable_panel, v_resizable},
    *,
};

use crate::ui::{
    arrangement::render_arrangement_panel,
    devices::render_devices_panel,
    mixer::render_mixer_panel,
    transport::render_transport_bar,
    widgets::MAX_VOLUME,
};

/// Active pointer-drag gesture tracked at the root level so dragging remains
/// smooth even when the cursor leaves the control bounds.
#[derive(Clone, Copy)]
pub enum DragState {
    Volume {
        track_id: TrackId,
        start_val: f32,
        start_x: Pixels,
        start_y: Pixels,
        vertical: bool,
        length: f32,
    },
    Pan {
        track_id: TrackId,
        start_val: f32,
        start_x: Pixels,
    },
    Send {
        track_id: TrackId,
        return_id: TrackId,
        start_val: f32,
        start_x: Pixels,
    },
    Bpm {
        start_bpm: f64,
        start_y: Pixels,
    },
    MoveClip {
        track_id: TrackId,
        clip_id: ClipId,
        start_beat: f64,
        start_x: Pixels,
    },
}

pub struct DawApp<H: PluginHost + Send + Sync + 'static> {
    pub focus_handle: FocusHandle,
    pub project: Project,
    pub engine: Option<AudioEngine>,
    pub device_name: String,
    pub host: Arc<H>,
    pub scanned_plugins: Vec<PluginDescriptor>,
    pub scanning_plugins: bool,
    pub plugin_instances: HashMap<DeviceId, H::Instance>,
    pub transport: TransportSnapshot,
    pub meters: MeterSnapshot,
    pub px_per_beat: f32,
    pub timeline_scroll_x: f32,
    pub status_message: Option<String>,
    pub drag_state: Option<DragState>,
    poll_task: Option<Task<()>>,
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
    pub fn new(host: Arc<H>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let (mut engine, sample_rate, device_name, status_message) = match AudioEngine::start(None)
        {
            Ok(eng) => {
                let sr = eng.sample_rate();
                let name = eng.device_name().to_string();
                (Some(eng), sr, name, None)
            }
            Err(err) => (
                None,
                48_000,
                "No Audio Device".to_string(),
                Some(format!("Audio init failed: {err}")),
            ),
        };

        let project = Project::new_default(sample_rate);
        if let Some(ref mut eng) = engine {
            eng.sync_project(&project);
        }

        let transport = TransportSnapshot {
            is_playing: false,
            sample_position: 0,
            sample_rate,
            bpm: project.bpm,
        };

        let mut app = Self {
            focus_handle,
            project,
            engine,
            device_name,
            host,
            scanned_plugins: Vec::new(),
            scanning_plugins: false,
            plugin_instances: HashMap::new(),
            transport,
            meters: MeterSnapshot::default(),
            px_per_beat: 36.0,
            timeline_scroll_x: 0.0,
            status_message,
            drag_state: None,
            poll_task: None,
        };

        // Scan VST3/CLAP/AU plugins on a background thread so window launch is instant.
        app.rescan_plugins(cx);
        app
    }

    // -------------------------------------------------------------------------
    // Transport & Idle-Safe Polling (0% CPU when stopped)
    // -------------------------------------------------------------------------

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_playing {
            self.transport.is_playing = false;
            self.poll_task = None; // Immediately cancel poll timer -> 0% idle CPU
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::Stop);
                self.transport = eng.transport();
                self.transport.is_playing = false;
                eng.drain_retired();
            }
            self.meters = MeterSnapshot::default();
            cx.notify();
        } else {
            self.transport.is_playing = true;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::Play);
            }
            self.start_poll_loop(cx);
            cx.notify();
        }
    }

    pub fn stop_and_rewind(&mut self, cx: &mut Context<Self>) {
        self.transport.is_playing = false;
        self.transport.sample_position = 0;
        self.poll_task = None;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::Stop);
            eng.send(EngineCommand::SeekSamples(0));
            eng.drain_retired();
        }
        self.meters = MeterSnapshot::default();
        cx.notify();
    }

    pub fn seek_to_beat(&mut self, beat: f64, cx: &mut Context<Self>) {
        let samples = beats_to_samples(
            beat.max(0.0),
            self.transport.sample_rate.max(1) as f64,
            self.project.bpm,
        );
        self.transport.sample_position = samples;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SeekSamples(samples));
        }
        cx.notify();
    }

    pub fn set_bpm(&mut self, bpm: f64, cx: &mut Context<Self>) {
        let clamped = bpm.clamp(30.0, 300.0);
        self.project.bpm = clamped;
        self.transport.bpm = clamped;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetBpm(clamped));
        }
        cx.notify();
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.px_per_beat = (self.px_per_beat * 1.25).clamp(12.0, 140.0);
        cx.notify();
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.px_per_beat = (self.px_per_beat / 1.25).clamp(12.0, 140.0);
        cx.notify();
    }

    /// Starts a lightweight 20 Hz UI poll loop ONLY while playback is running.
    /// Exits immediately when stopped so GPUI sleeps at ~0% CPU.
    fn start_poll_loop(&mut self, cx: &mut Context<Self>) {
        if self.poll_task.is_some() {
            return;
        }
        let task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;

            let keep_running = this
                .update(cx, |app, cx| {
                    if !app.transport.is_playing {
                        app.poll_task = None;
                        return false;
                    }
                    if let Some(ref mut eng) = app.engine {
                        eng.drain_retired();
                        app.transport = eng.transport();
                        app.meters = eng.meters().clone();
                    }
                    cx.notify();
                    app.transport.is_playing
                })
                .unwrap_or(false);

            if !keep_running {
                break;
            }
        });
        self.poll_task = Some(task);
    }

    // -------------------------------------------------------------------------
    // Track, Mixer & Clip Operations
    // -------------------------------------------------------------------------

    pub fn select_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if self.project.selected_track != track_id {
            self.project.selected_track = track_id;
            cx.notify();
        }
    }

    pub fn add_track(&mut self, kind: TrackKind, cx: &mut Context<Self>) {
        self.project.add_track(kind, None);
        self.sync_engine();
        cx.notify();
    }

    pub fn delete_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if track_id == Project::MASTER_ID {
            return;
        }
        if let Some(track) = self.project.track(track_id) {
            let device_ids: Vec<DeviceId> = track.devices.iter().map(|d| d.id).collect();
            for dev_id in device_ids {
                if let Some(ref mut eng) = self.engine {
                    eng.send(EngineCommand::RemoveDevice {
                        track_id,
                        device_id: dev_id,
                    });
                }
                if let Some(mut inst) = self.plugin_instances.remove(&dev_id) {
                    inst.close_editor();
                }
            }
        }
        if self.project.remove_track(track_id) {
            self.sync_engine();
            cx.notify();
        }
    }

    pub fn reorder_track_by_id(
        &mut self,
        dragged_id: TrackId,
        target_id: TrackId,
        cx: &mut Context<Self>,
    ) {
        let Some(from_idx) = self.project.tracks.iter().position(|t| t.id == dragged_id) else {
            return;
        };
        let Some(to_idx) = self.project.tracks.iter().position(|t| t.id == target_id) else {
            return;
        };
        if self.project.reorder_track(from_idx, to_idx) {
            self.sync_engine();
            cx.notify();
        }
    }

    pub fn set_track_volume(&mut self, track_id: TrackId, volume: f32, cx: &mut Context<Self>) {
        let clamped = volume.clamp(0.0, MAX_VOLUME);
        if let Some(track) = self.project.track_mut(track_id) {
            track.volume = clamped;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetVolume {
                    track_id,
                    volume: clamped,
                });
            }
            cx.notify();
        }
    }

    pub fn set_track_pan(&mut self, track_id: TrackId, pan: f32, cx: &mut Context<Self>) {
        let clamped = pan.clamp(-1.0, 1.0);
        if let Some(track) = self.project.track_mut(track_id) {
            track.pan = clamped;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetPan {
                    track_id,
                    pan: clamped,
                });
            }
            cx.notify();
        }
    }

    pub fn toggle_mute(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if let Some(track) = self.project.track_mut(track_id) {
            track.muted = !track.muted;
            let muted = track.muted;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetMute { track_id, muted });
            }
            cx.notify();
        }
    }

    pub fn toggle_solo(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if let Some(track) = self.project.track_mut(track_id) {
            track.soloed = !track.soloed;
            let soloed = track.soloed;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetSolo { track_id, soloed });
            }
            cx.notify();
        }
    }

    pub fn set_send(
        &mut self,
        track_id: TrackId,
        return_id: TrackId,
        amount: f32,
        cx: &mut Context<Self>,
    ) {
        let clamped = amount.clamp(0.0, 1.0);
        if let Some(track) = self.project.track_mut(track_id) {
            if let Some(send) = track.sends.iter_mut().find(|s| s.return_id == return_id) {
                send.amount = clamped;
            }
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetSend {
                    track_id,
                    return_id,
                    amount: clamped,
                });
            }
            cx.notify();
        }
    }

    /// Open native file dialog and decode an audio file on a background thread.
    pub fn add_audio_clip_dialog(
        &mut self,
        track_id: TrackId,
        start_beat: f64,
        cx: &mut Context<Self>,
    ) {
        let bpm = self.project.bpm;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let path = rfd::FileDialog::new()
                        .add_filter("Audio", &["wav", "aiff", "aif", "flac", "mp3", "ogg", "m4a"])
                        .pick_file()?;
                    let file_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "Audio Clip".to_string());
                    Some((file_name, load_audio_file(&path)))
                })
                .await;

            if let Some((file_name, load_res)) = result {
                let _ = this.update(cx, |app, cx| match load_res {
                    Ok(buffer) => {
                        let length_beats = (buffer.duration_secs() * bpm / 60.0).max(0.25);
                        app.project.add_clip(
                            track_id,
                            file_name.clone(),
                            start_beat,
                            length_beats,
                            ClipKind::Audio(AudioClip {
                                buffer: Arc::new(buffer),
                                file_name,
                                offset_secs: 0.0,
                            }),
                        );
                        app.status_message = None;
                        app.sync_engine();
                        cx.notify();
                    }
                    Err(err) => {
                        app.status_message = Some(format!("Load failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Create a 4-bar MIDI clip with a musical Cmaj7 -> Am7 -> Fmaj7 -> G7 pattern
    /// so users can immediately audition MIDI instruments.
    pub fn add_midi_clip(&mut self, track_id: TrackId, start_beat: f64, cx: &mut Context<Self>) {
        let chords: [(f64, [u8; 4]); 4] = [
            (0.0, [60, 64, 67, 71]),  // Cmaj7
            (4.0, [57, 60, 64, 67]),  // Am7
            (8.0, [53, 57, 60, 64]),  // Fmaj7
            (12.0, [55, 59, 62, 65]), // G7
        ];
        let mut notes = Vec::with_capacity(16);
        for (bar_beat, pitches) in chords {
            for (i, pitch) in pitches.into_iter().enumerate() {
                notes.push(MidiNote {
                    pitch,
                    velocity: 96,
                    start_beat: bar_beat + (i as f64) * 0.25,
                    duration_beats: 3.5 - (i as f64) * 0.25,
                });
            }
        }
        self.project.add_clip(
            track_id,
            "MIDI Clip (4 Bars)",
            start_beat,
            16.0,
            ClipKind::Midi(MidiClip { notes }),
        );
        self.sync_engine();
        cx.notify();
    }

    pub fn remove_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        if self.project.remove_clip(track_id, clip_id) {
            self.sync_engine();
            cx.notify();
        }
    }

    // -------------------------------------------------------------------------
    // Plugin Hosting (generic over `PluginHost`)
    // -------------------------------------------------------------------------

    pub fn rescan_plugins(&mut self, cx: &mut Context<Self>) {
        if self.scanning_plugins {
            return;
        }
        self.scanning_plugins = true;
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let mut found = cx
                .background_executor()
                .spawn(async move { host.scan_plugins() })
                .await;
            found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            let _ = this.update(cx, |app, cx| {
                app.scanned_plugins = found;
                app.scanning_plugins = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn insert_plugin(
        &mut self,
        track_id: TrackId,
        descriptor: PluginDescriptor,
        cx: &mut Context<Self>,
    ) {
        let sr = self
            .engine
            .as_ref()
            .map(|e| e.sample_rate() as f64)
            .unwrap_or(self.project.sample_rate as f64);
        let max_block = self
            .engine
            .as_ref()
            .map(|e| e.max_block_size())
            .unwrap_or(512);

        match self.host.instantiate(&descriptor, sr, max_block) {
            Ok(mut instance) => {
                let processor = instance.take_processor();
                if let Some(device_id) = self.project.add_device(track_id, descriptor) {
                    if let (Some(eng), Some(proc)) = (self.engine.as_mut(), processor) {
                        eng.send(EngineCommand::InsertDevice {
                            track_id,
                            device_id,
                            processor: proc,
                        });
                    }
                    self.plugin_instances.insert(device_id, instance);
                    self.status_message = None;
                }
            }
            Err(err) => {
                self.status_message = Some(format!("Plugin load failed: {err}"));
            }
        }
        cx.notify();
    }

    pub fn remove_device(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        if self.project.remove_device(track_id, device_id) {
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::RemoveDevice {
                    track_id,
                    device_id,
                });
                eng.drain_retired();
            }
            if let Some(mut inst) = self.plugin_instances.remove(&device_id) {
                inst.close_editor();
            }
            cx.notify();
        }
    }

    pub fn toggle_device_bypass(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        if let Some(track) = self.project.track_mut(track_id) {
            if let Some(dev) = track.devices.iter_mut().find(|d| d.id == device_id) {
                dev.bypassed = !dev.bypassed;
                let bypassed = dev.bypassed;
                if let Some(ref mut eng) = self.engine {
                    eng.send(EngineCommand::SetDeviceBypass {
                        track_id,
                        device_id,
                        bypassed,
                    });
                }
                cx.notify();
            }
        }
    }

    pub fn open_device_editor(
        &mut self,
        _track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        if let Some(instance) = self.plugin_instances.get_mut(&device_id) {
            if let Err(err) = instance.open_editor() {
                self.status_message = Some(format!("Editor error: {err}"));
                cx.notify();
            }
        }
    }

    pub fn meter_for(&self, track_id: TrackId) -> MeterLevel {
        if track_id == Project::MASTER_ID {
            return self.meters.master_meter;
        }
        self.meters
            .track_meters
            .iter()
            .chain(self.meters.return_meters.iter())
            .find(|(id, _)| *id == track_id)
            .map(|(_, m)| *m)
            .unwrap_or_default()
    }

    fn sync_engine(&mut self) {
        if let Some(ref mut eng) = self.engine {
            eng.sync_project(&self.project);
            eng.drain_retired();
        }
    }

    // -------------------------------------------------------------------------
    // Root Pointer Drag Handling
    // -------------------------------------------------------------------------

    fn handle_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag_state else {
            return;
        };
        match drag {
            DragState::Volume {
                track_id,
                start_val,
                start_x,
                start_y,
                vertical,
                length,
            } => {
                let delta: f32 = if vertical {
                    f32::from(start_y - ev.position.y)
                } else {
                    f32::from(ev.position.x - start_x)
                };
                let new_val = (start_val + (delta / length.max(1.0)) * MAX_VOLUME)
                    .clamp(0.0, MAX_VOLUME);
                self.set_track_volume(track_id, new_val, cx);
            }
            DragState::Pan {
                track_id,
                start_val,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let new_pan = (start_val + dx / 50.0).clamp(-1.0, 1.0);
                self.set_track_pan(track_id, new_pan, cx);
            }
            DragState::Send {
                track_id,
                return_id,
                start_val,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let new_amt = (start_val + dx / 68.0).clamp(0.0, 1.0);
                self.set_send(track_id, return_id, new_amt, cx);
            }
            DragState::Bpm { start_bpm, start_y } => {
                let dy: f32 = (start_y - ev.position.y).into();
                let new_bpm = (start_bpm + (dy as f64) * 0.4).round();
                self.set_bpm(new_bpm, cx);
            }
            DragState::MoveClip {
                track_id,
                clip_id,
                start_beat,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let delta_beats = (dx / self.px_per_beat.max(1.0)) as f64;
                // Snap lightly to 0.25-beat (16th note) grid
                let snapped = ((start_beat + delta_beats) * 4.0).round() / 4.0;
                if self.project.move_clip(track_id, clip_id, snapped.max(0.0)) {
                    cx.notify();
                }
            }
        }
    }

    fn handle_mouse_up(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag_state.take() {
            if matches!(drag, DragState::MoveClip { .. }) {
                self.sync_engine();
                cx.notify();
            }
        }
    }
}

impl<H: PluginHost + Send + Sync + 'static> Focusable for DawApp<H> {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl<H: PluginHost + Send + Sync + 'static> Render for DawApp<H> {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("daw-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(StudioPalette::DARK.bg_dark))
            .flex()
            .flex_col()
            .overflow_hidden()
            // Spacebar toggles Play / Stop
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _window, cx| {
                if ev.keystroke.key == "space" {
                    this.toggle_play(cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                this.handle_mouse_move(ev, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    this.handle_mouse_up(cx);
                }),
            )
            // Fixed 38px Top Transport Bar
            .child(render_transport_bar(self, cx))
            // 3 Vertically Resizable Panels: Arrangement, Mixer, Devices
            .child(
                div().flex_1().w_full().overflow_hidden().child(
                    v_resizable("daw-v-split")
                        .child(
                            resizable_panel()
                                .size_range(px(160.0)..Pixels::MAX)
                                .child(render_arrangement_panel(self, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size(px(210.0))
                                .size_range(px(130.0)..Pixels::MAX)
                                .child(render_mixer_panel(self, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size(px(130.0))
                                .size_range(px(100.0)..Pixels::MAX)
                                .child(render_devices_panel(self, cx)),
                        ),
                ),
            )
    }
}
