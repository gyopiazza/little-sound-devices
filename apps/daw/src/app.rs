//! Root `DawApp<H>` entity: coordinates `Project` state, lock-free `AudioEngine`,
//! generic `PluginHost` scanning/hosting, vsync-locked smooth playback animation
//! (0% idle CPU when stopped), keyboard shortcuts, and smooth drag interactions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use daw_core::{
    AudioClip, ClipId, ClipKind, DeviceId, EngineCommand, MeterLevel, MeterSnapshot, MidiClip,
    MidiNote, PluginDescriptor, PluginHost, PluginInstance as _, Project, TrackId, TrackKind,
    TransportSnapshot, beats_to_samples, samples_to_beats,
};
use daw_engine::{AudioEngine, is_audio_file, is_midi_file, load_audio_file, load_midi_file};
use daw_ui::{PanSession, PlayheadClock, ScrollResult, StudioPalette, TimelineViewport};
use gpui_kit::{
    component::resizable::{resizable_panel, v_resizable},
    *,
};

use crate::ui::{
    arrangement::render_arrangement_panel,
    clip_detail::{MAX_PITCH, MIN_PITCH, PIANO_ROW_H, render_clip_detail_panel},
    devices::render_devices_panel,
    mixer::render_mixer_panel,
    transport::render_transport_bar,
    widgets::MAX_VOLUME,
};

/// Which timeline view receives `+` / `-` keyboard zoom commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePanel {
    Arrangement,
    ClipDetail,
}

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
    ResizeClipRight {
        track_id: TrackId,
        clip_id: ClipId,
        orig_start_beat: f64,
        orig_length_beats: f64,
        start_x: Pixels,
    },
    ResizeClipLeft {
        track_id: TrackId,
        clip_id: ClipId,
        orig_start_beat: f64,
        orig_length_beats: f64,
        start_x: Pixels,
    },
    MoveMidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        orig_pitch: u8,
        orig_start_beat: f64,
        orig_duration_beats: f64,
        start_x: Pixels,
        start_y: Pixels,
    },
    ResizeMidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        orig_pitch: u8,
        orig_start_beat: f64,
        orig_duration_beats: f64,
        start_x: Pixels,
    },
    PanViewport {
        panel: ActivePanel,
        pan: PanSession,
    },
    ScrubPlayhead {
        panel: ActivePanel,
        clip_start_beat: f64,
    },
}

pub struct DawApp<H: PluginHost + Send + Sync + 'static> {
    pub focus_handle: FocusHandle,
    pub project: Project,
    pub engine: Option<AudioEngine>,
    pub device_name: String,
    pub host: Arc<H>,
    pub scanned_plugins: Arc<[PluginDescriptor]>,
    pub scanning_plugins: bool,
    pub plugin_instances: HashMap<DeviceId, H::Instance>,
    pub transport: TransportSnapshot,
    pub playhead_clock: PlayheadClock,
    pub playhead_samples: f64,
    pub meters: MeterSnapshot,
    pub active_panel: ActivePanel,
    pub arrangement_view: TimelineViewport,
    pub detail_view: TimelineViewport,
    pub detail_snap_beats: f64,
    pub selected_note_idx: Option<usize>,
    pub status_message: Option<String>,
    pub drag_state: Option<DragState>,
    next_frame_scheduled: bool,
    last_playback_frame: Instant,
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
            scanned_plugins: Arc::from([]),
            scanning_plugins: false,
            plugin_instances: HashMap::new(),
            transport,
            playhead_clock: PlayheadClock::new(),
            playhead_samples: 0.0,
            meters: MeterSnapshot::default(),
            active_panel: ActivePanel::Arrangement,
            arrangement_view: TimelineViewport::new(36.0, 8.0, 320.0),
            detail_view: TimelineViewport::new(64.0, 16.0, 480.0),
            detail_snap_beats: 0.25,
            selected_note_idx: None,
            status_message,
            drag_state: None,
            next_frame_scheduled: false,
            last_playback_frame: Instant::now(),
        };

        // Scan VST3/CLAP/AU plugins on a background thread so window launch is instant.
        app.rescan_plugins(cx);
        app
    }

    // -------------------------------------------------------------------------
    // Transport & Vsync-Locked Smooth Playback (0% CPU when stopped)
    // -------------------------------------------------------------------------

    /// Smooth, sub-pixel playhead position in musical beats.
    #[inline]
    pub fn current_playhead_beat(&self) -> f64 {
        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);
        (self.playhead_samples / sr) * (bpm / 60.0)
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.transport.is_playing {
            self.transport.is_playing = false;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::Stop);
                self.transport = eng.transport();
                self.transport.is_playing = false;
                eng.drain_retired();
            }
            self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
            self.meters = MeterSnapshot::default();
            cx.notify();
        } else {
            self.transport.is_playing = true;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::Play);
            }
            self.playhead_clock
                .snap_to(self.transport.sample_position, now);
            self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
            cx.notify();
        }
    }

    pub fn stop_and_rewind(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.transport.is_playing = false;
        self.transport.sample_position = 0;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::Stop);
            eng.send(EngineCommand::SeekSamples(0));
            eng.drain_retired();
        }
        self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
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
        self.playhead_clock.snap_to(samples, Instant::now());
        self.playhead_samples = samples as f64;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SeekSamples(samples));
        }
        cx.notify();
    }

    /// Begin a press-and-drag playhead scrub gesture on the Arrangement or Clip Detail ruler.
    pub fn start_scrub(
        &mut self,
        panel: ActivePanel,
        clip_start_beat: f64,
        window_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = panel;
        self.drag_state = Some(DragState::ScrubPlayhead {
            panel,
            clip_start_beat,
        });
        self.scrub_to_window_x(panel, clip_start_beat, window_x, cx);
    }

    fn scrub_to_window_x(
        &mut self,
        panel: ActivePanel,
        clip_start_beat: f64,
        window_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let beat = match panel {
            ActivePanel::Arrangement => {
                let lx = self.arrangement_view.local_x(window_x);
                self.arrangement_view.beat_at_local_x(lx)
            }
            ActivePanel::ClipDetail => {
                let lx = self.detail_view.local_x(window_x);
                clip_start_beat + self.detail_view.beat_at_local_x(lx)
            }
        };
        self.seek_to_beat(beat, cx);
    }

    /// Auto-scroll the Clip Detail panel horizontally to follow the playhead
    /// during playback whenever the selected clip is wider than the viewport.
    fn follow_clip_detail_playhead(&mut self) {
        if !self.transport.is_playing {
            return;
        }
        if matches!(
            self.drag_state,
            Some(DragState::PanViewport {
                panel: ActivePanel::ClipDetail,
                ..
            })
        ) {
            return;
        }
        let Some((tid, cid)) = self.project.selected_clip else {
            return;
        };
        let Some(clip) = self.project.clip(tid, cid) else {
            return;
        };
        let current_beat = self.current_playhead_beat();
        if current_beat >= clip.start_beat && current_beat <= clip.start_beat + clip.length_beats {
            let rel_beat = current_beat - clip.start_beat;
            let px_per_beat = self.detail_view.px_per_beat;
            let content_x = (rel_beat as f32) * px_per_beat;
            let total_content_w = (clip.length_beats as f32) * px_per_beat;
            self.detail_view.follow_x(content_x, total_content_w);
        }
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
        self.zoom_panel_selection(ActivePanel::Arrangement, 1.25, cx);
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.zoom_panel_selection(ActivePanel::Arrangement, 1.0 / 1.25, cx);
    }

    pub fn detail_zoom_in(&mut self, cx: &mut Context<Self>) {
        self.zoom_panel_selection(ActivePanel::ClipDetail, 1.25, cx);
    }

    pub fn detail_zoom_out(&mut self, cx: &mut Context<Self>) {
        self.zoom_panel_selection(ActivePanel::ClipDetail, 1.0 / 1.25, cx);
    }

    /// Progressively zoom `panel` around its current selection (selected clip or
    /// playhead in Arrangement; selected MIDI note, playhead inside clip, or
    /// viewport center in Clip Detail).
    pub fn zoom_panel_selection(
        &mut self,
        panel: ActivePanel,
        factor: f32,
        cx: &mut Context<Self>,
    ) {
        let anchor_beat = self.selection_anchor_beat(panel);
        let changed = self.viewport_mut(panel).zoom_around_beat(factor, anchor_beat);
        if changed {
            cx.notify();
        }
    }

    fn selection_anchor_beat(&self, panel: ActivePanel) -> f32 {
        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);
        let playhead_beat = samples_to_beats(self.transport.sample_position, sr, bpm);

        match panel {
            ActivePanel::Arrangement => self
                .project
                .selected_clip
                .and_then(|(tid, cid)| self.project.clip(tid, cid))
                .map(|c| (c.start_beat + c.length_beats * 0.5) as f32)
                .unwrap_or(playhead_beat as f32),
            ActivePanel::ClipDetail => self
                .project
                .selected_clip
                .and_then(|(tid, cid)| self.project.clip(tid, cid))
                .and_then(|clip| {
                    if let (ClipKind::Midi(midi), Some(idx)) = (&clip.kind, self.selected_note_idx)
                    {
                        if let Some(note) = midi.notes.get(idx) {
                            return Some((note.start_beat + note.duration_beats * 0.5) as f32);
                        }
                    }
                    if playhead_beat >= clip.start_beat
                        && playhead_beat <= clip.start_beat + clip.length_beats
                    {
                        Some((playhead_beat - clip.start_beat) as f32)
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| self.detail_view.center_beat()),
        }
    }

    #[inline]
    fn viewport_mut(&mut self, panel: ActivePanel) -> &mut TimelineViewport {
        match panel {
            ActivePanel::Arrangement => &mut self.arrangement_view,
            ActivePanel::ClipDetail => &mut self.detail_view,
        }
    }

    /// Unified wheel/trackpad zoom (`Ctrl/Cmd + scroll`) and horizontal scroll handler
    /// shared by Arrangement, Waveform, and Piano Roll views.
    pub fn handle_viewport_scroll(
        &mut self,
        panel: ActivePanel,
        ev: &ScrollEvent,
        cx: &mut Context<Self>,
    ) {
        match self.viewport_mut(panel).handle_scroll(ev) {
            ScrollResult::Zoomed => {
                cx.stop_propagation();
                self.active_panel = panel;
                cx.notify();
            }
            ScrollResult::Scrolled => {
                cx.notify();
            }
            ScrollResult::Ignored => {}
        }
    }

    /// Begin a unified modifier click-drag pan session on `panel`.
    pub fn start_pan(
        &mut self,
        panel: ActivePanel,
        pos: Point<Pixels>,
        vertical: bool,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = panel;
        let pan = match panel {
            ActivePanel::Arrangement => self.arrangement_view.begin_pan(pos, vertical),
            ActivePanel::ClipDetail => self.detail_view.begin_pan(pos, vertical),
        };
        self.drag_state = Some(DragState::PanViewport { panel, pan });
        cx.notify();
    }

    pub fn set_detail_snap(&mut self, snap_beats: f64, cx: &mut Context<Self>) {
        self.detail_snap_beats = snap_beats.clamp(0.125, 4.0);
        cx.notify();
    }

    pub fn select_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        self.project.selected_track = track_id;
        let changed = self.project.selected_clip != Some((track_id, clip_id));
        if changed {
            self.project.selected_clip = Some((track_id, clip_id));
            self.selected_note_idx = None;
            self.detail_view.scroll_x = 0.0;
            self.center_piano_roll_on_clip(track_id, clip_id);
        }
        cx.notify();
    }

    fn center_piano_roll_on_clip(&self, track_id: TrackId, clip_id: ClipId) {
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let ClipKind::Midi(midi) = &clip.kind else {
            return;
        };
        let center_pitch = if midi.notes.is_empty() {
            64u8 // E4
        } else {
            let (lo, hi) = midi
                .notes
                .iter()
                .fold((MAX_PITCH, MIN_PITCH), |(a, b), n| (a.min(n.pitch), b.max(n.pitch)));
            ((lo as u16 + hi as u16) / 2) as u8
        };
        let row = (MAX_PITCH.saturating_sub(center_pitch)) as f32;
        let target_y = (row * PIANO_ROW_H - 65.0).max(0.0);
        self.detail_view
            .vscroll
            .set_offset(point(px(0.0), px(-target_y)));
    }

    pub fn add_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note: MidiNote,
        cx: &mut Context<Self>,
    ) {
        if let Some(idx) = self.project.add_midi_note(track_id, clip_id, note) {
            self.selected_note_idx = Some(idx);
            self.sync_engine();
            cx.notify();
        }
    }

    pub fn delete_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        cx: &mut Context<Self>,
    ) {
        if self.project.remove_midi_note(track_id, clip_id, note_idx) {
            self.selected_note_idx = None;
            self.sync_engine();
            cx.notify();
        }
    }

    pub fn delete_selected_midi_note(&mut self, cx: &mut Context<Self>) {
        if let (Some((track_id, clip_id)), Some(note_idx)) =
            (self.project.selected_clip, self.selected_note_idx)
        {
            self.delete_midi_note(track_id, clip_id, note_idx, cx);
        }
    }

    /// Schedule the next vsync-locked playback frame, capped to ~60 FPS on
    /// 120 Hz ProMotion displays (every vsync on 60 Hz displays).
    fn schedule_next_playback_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.next_frame_scheduled || !self.transport.is_playing {
            return;
        }
        self.next_frame_scheduled = true;
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.next_frame_scheduled = false;
                if !this.transport.is_playing {
                    return;
                }
                if this.last_playback_frame.elapsed() >= Duration::from_millis(14) {
                    this.last_playback_frame = Instant::now();
                    cx.notify();
                } else {
                    this.schedule_next_playback_frame(window, cx);
                }
            });
        });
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
        if let Some(cid) = self.project.add_clip(
            track_id,
            "MIDI Clip (4 Bars)",
            start_beat,
            16.0,
            ClipKind::Midi(MidiClip { notes }),
        ) {
            self.center_piano_roll_on_clip(track_id, cid);
        }
        self.sync_engine();
        cx.notify();
    }

    pub fn remove_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        if self.project.remove_clip(track_id, clip_id) {
            self.selected_note_idx = None;
            self.sync_engine();
            cx.notify();
        }
    }

    /// Open native file dialog and import a `.mid`/`.midi` file on a background thread.
    pub fn add_midi_clip_dialog(
        &mut self,
        track_id: TrackId,
        start_beat: f64,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let path = rfd::FileDialog::new()
                        .add_filter("MIDI", &["mid", "midi"])
                        .pick_file()?;
                    let file_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "MIDI Clip".to_string());
                    Some((file_name, load_midi_file(&path)))
                })
                .await;

            if let Some((file_name, load_res)) = result {
                let _ = this.update(cx, |app, cx| match load_res {
                    Ok(loaded) => {
                        if let Some(cid) = app.project.add_clip(
                            track_id,
                            file_name,
                            start_beat,
                            loaded.length_beats,
                            ClipKind::Midi(loaded.clip),
                        ) {
                            app.center_piano_roll_on_clip(track_id, cid);
                        }
                        app.selected_note_idx = None;
                        app.status_message = None;
                        app.sync_engine();
                        cx.notify();
                    }
                    Err(err) => {
                        app.status_message = Some(format!("MIDI load failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Import audio or MIDI files dropped from the OS onto `track_id` at `drop_beat`.
    /// Validates that dropped files match the target track type (Audio vs MIDI).
    pub fn import_dropped_files(
        &mut self,
        track_id: TrackId,
        paths: Vec<PathBuf>,
        drop_beat: f64,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let Some(track_kind) = self.project.track(track_id).map(|t| t.kind) else {
            return;
        };

        let matching: Vec<PathBuf> = match track_kind {
            TrackKind::Audio => paths.iter().filter(|p| is_audio_file(p)).cloned().collect(),
            TrackKind::Midi => paths.iter().filter(|p| is_midi_file(p)).cloned().collect(),
            TrackKind::Return | TrackKind::Master => Vec::new(),
        };

        if matching.is_empty() {
            let has_audio = paths.iter().any(|p| is_audio_file(p));
            let has_midi = paths.iter().any(|p| is_midi_file(p));
            self.status_message = Some(if has_audio && track_kind == TrackKind::Midi {
                "Drop audio files onto an Audio track".to_string()
            } else if has_midi && track_kind == TrackKind::Audio {
                "Drop MIDI files onto a MIDI track".to_string()
            } else {
                "Unsupported file type (drop WAV/MP3/FLAC/AIFF/OGG or MID)".to_string()
            });
            cx.notify();
            return;
        }

        let bpm = self.project.bpm.max(1.0);
        cx.spawn(async move |this, cx| {
            enum DecodedDrop {
                Audio {
                    name: String,
                    buffer: daw_core::AudioBuffer,
                },
                Midi {
                    name: String,
                    loaded: daw_engine::LoadedMidi,
                },
            }

            let decoded: Vec<Result<DecodedDrop, String>> = cx
                .background_executor()
                .spawn(async move {
                    matching
                        .into_iter()
                        .map(|path| {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| "Imported Clip".to_string());
                            match track_kind {
                                TrackKind::Audio => load_audio_file(&path)
                                    .map(|buffer| DecodedDrop::Audio { name, buffer }),
                                TrackKind::Midi => load_midi_file(&path)
                                    .map(|loaded| DecodedDrop::Midi { name, loaded }),
                                _ => Err("cannot drop clips on bus tracks".into()),
                            }
                        })
                        .collect()
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let mut cursor_beat = drop_beat.max(0.0);
                let mut imported = 0usize;
                let mut last_err: Option<String> = None;

                for res in decoded {
                    match res {
                        Ok(DecodedDrop::Audio { name, buffer }) => {
                            let len_beats = (buffer.duration_secs() * bpm / 60.0).max(0.25);
                            app.project.add_clip(
                                track_id,
                                name.clone(),
                                cursor_beat,
                                len_beats,
                                ClipKind::Audio(AudioClip {
                                    buffer: Arc::new(buffer),
                                    file_name: name,
                                    offset_secs: 0.0,
                                }),
                            );
                            cursor_beat += len_beats;
                            imported += 1;
                        }
                        Ok(DecodedDrop::Midi { name, loaded }) => {
                            let len_beats = loaded.length_beats.max(0.25);
                            if let Some(cid) = app.project.add_clip(
                                track_id,
                                name,
                                cursor_beat,
                                len_beats,
                                ClipKind::Midi(loaded.clip),
                            ) {
                                app.center_piano_roll_on_clip(track_id, cid);
                            }
                            cursor_beat += len_beats;
                            imported += 1;
                        }
                        Err(err) => {
                            last_err = Some(err);
                        }
                    }
                }

                if imported > 0 {
                    app.selected_note_idx = None;
                    app.status_message = last_err;
                    app.sync_engine();
                } else if let Some(err) = last_err {
                    app.status_message = Some(format!("Import failed: {err}"));
                }
                cx.notify();
            });
        })
        .detach();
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
                app.scanned_plugins = Arc::from(found);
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
                let delta_beats = (dx / self.arrangement_view.px_per_beat.max(1.0)) as f64;
                // Snap lightly to 0.25-beat (16th note) grid
                let snapped = ((start_beat + delta_beats) * 4.0).round() / 4.0;
                if self.project.move_clip(track_id, clip_id, snapped.max(0.0)) {
                    cx.notify();
                }
            }
            DragState::ResizeClipRight {
                track_id,
                clip_id,
                orig_start_beat,
                orig_length_beats,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let delta_beats = (dx / self.arrangement_view.px_per_beat.max(1.0)) as f64;
                let snapped_len = (((orig_length_beats + delta_beats) * 4.0).round() / 4.0).max(0.25);
                if self
                    .project
                    .resize_clip(track_id, clip_id, orig_start_beat, snapped_len)
                {
                    cx.notify();
                }
            }
            DragState::ResizeClipLeft {
                track_id,
                clip_id,
                orig_start_beat,
                orig_length_beats,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let delta_beats = (dx / self.arrangement_view.px_per_beat.max(1.0)) as f64;
                let orig_end = orig_start_beat + orig_length_beats;
                let max_start = (orig_end - 0.25).max(0.0);
                let new_start =
                    (((orig_start_beat + delta_beats) * 4.0).round() / 4.0).clamp(0.0, max_start);
                let new_len = (orig_end - new_start).max(0.25);
                if self
                    .project
                    .resize_clip(track_id, clip_id, new_start, new_len)
                {
                    cx.notify();
                }
            }
            DragState::MoveMidiNote {
                track_id,
                clip_id,
                note_idx,
                orig_pitch,
                orig_start_beat,
                orig_duration_beats,
                start_x,
                start_y,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let dy: f32 = (ev.position.y - start_y).into();
                let snap = self.detail_snap_beats.max(0.125);
                let delta_beats = (dx / self.detail_view.px_per_beat.max(1.0)) as f64;
                let new_start = (((orig_start_beat + delta_beats) / snap).round() * snap).max(0.0);
                let delta_rows = (dy / PIANO_ROW_H).round() as i32;
                let new_pitch =
                    (orig_pitch as i32 - delta_rows).clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
                if self.project.update_midi_note(
                    track_id,
                    clip_id,
                    note_idx,
                    new_pitch,
                    new_start,
                    orig_duration_beats,
                ) {
                    cx.notify();
                }
            }
            DragState::ResizeMidiNote {
                track_id,
                clip_id,
                note_idx,
                orig_pitch,
                orig_start_beat,
                orig_duration_beats,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let snap = self.detail_snap_beats.max(0.125);
                let delta_beats = (dx / self.detail_view.px_per_beat.max(1.0)) as f64;
                let new_dur =
                    (((orig_duration_beats + delta_beats) / snap).round() * snap).max(snap);
                if self.project.update_midi_note(
                    track_id,
                    clip_id,
                    note_idx,
                    orig_pitch,
                    orig_start_beat,
                    new_dur,
                ) {
                    cx.notify();
                }
            }
            DragState::PanViewport { panel, pan } => {
                self.viewport_mut(panel).update_pan(pan, ev.position);
                cx.notify();
            }
            DragState::ScrubPlayhead {
                panel,
                clip_start_beat,
            } => {
                self.scrub_to_window_x(panel, clip_start_beat, ev.position.x, cx);
            }
        }
    }

    fn handle_mouse_up(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag_state.take() {
            if matches!(
                drag,
                DragState::MoveClip { .. }
                    | DragState::ResizeClipRight { .. }
                    | DragState::ResizeClipLeft { .. }
                    | DragState::MoveMidiNote { .. }
                    | DragState::ResizeMidiNote { .. }
            ) {
                self.sync_engine();
                cx.notify();
            } else if matches!(
                drag,
                DragState::PanViewport { .. } | DragState::ScrubPlayhead { .. }
            ) {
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.transport.is_playing {
            if let Some(ref mut eng) = self.engine {
                eng.drain_retired();
                let mut snap = eng.transport();
                // Keep UI playing state authoritative while `EngineCommand::Play` is in flight.
                snap.is_playing = true;
                self.transport = snap;
                self.meters = eng.meters().clone();
            }
            self.playhead_samples = self.playhead_clock.sync(&self.transport, Instant::now());
            self.follow_clip_detail_playhead();
            self.schedule_next_playback_frame(window, cx);
        }
        div()
            .id("daw-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(StudioPalette::DARK.bg_dark))
            .flex()
            .flex_col()
            .overflow_hidden()
            // Spacebar: Play/Stop; +/= and -: zoom active panel around selection;
            // Delete/Backspace: delete selected piano roll note
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _window, cx| {
                match ev.keystroke.key.as_str() {
                    "space" => this.toggle_play(cx),
                    "backspace" | "delete" => this.delete_selected_midi_note(cx),
                    "+" | "=" => this.zoom_panel_selection(this.active_panel, 1.25, cx),
                    "-" | "_" => this.zoom_panel_selection(this.active_panel, 1.0 / 1.25, cx),
                    _ => {}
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
            // 4 Vertically Resizable Panels: Arrangement, Clip Detail, Mixer, Devices
            .child(
                div().flex_1().w_full().overflow_hidden().child(
                    v_resizable("daw-v-split")
                        .child(
                            resizable_panel()
                                .size_range(px(140.0)..Pixels::MAX)
                                .child(render_arrangement_panel(self, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size(px(190.0))
                                .size_range(px(110.0)..Pixels::MAX)
                                .child(render_clip_detail_panel(self, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size(px(195.0))
                                .size_range(px(120.0)..Pixels::MAX)
                                .child(render_mixer_panel(self, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size(px(120.0))
                                .size_range(px(96.0)..Pixels::MAX)
                                .child(render_devices_panel(self, cx)),
                        ),
                ),
            )
    }
}
