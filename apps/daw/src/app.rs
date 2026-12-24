//! Root `DawApp<H>` entity: coordinates `Project` state, global `UndoHistory`,
//! persistent `DawSettings`, `.daw` save/load, lock-free `AudioEngine`,
//! generic `PluginHost` scanning/hosting, vsync-locked smooth playback animation
//! (0% idle CPU when stopped), keyboard shortcuts, and smooth drag interactions.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use daw_core::{
    ClipId, DEFAULT_SAMPLE_RATE, DawHost, DawSettings, DeviceId, DeviceStates, EngineCommand,
    MeterSnapshot, PluginDescriptor, PluginParamInfo, Project, TrackId, TransportSnapshot,
    UndoHistory,
};
use daw_engine::{AudioEngine, AudioRenderService};
use daw_host::{LiveOverlay, OverlayLayout, PluginWindowMonitor};
use daw_ui::{
    PANEL_GUTTER, PlayheadClock, StudioPalette, TimelineViewport, is_primary_mod,
    panel_divider_appearance,
};
use gpui_kit::{
    component::{
        command::CommandState,
        input::Escape as InputEscape,
        resizable::{ResizablePanel, h_resizable, resizable_panel, v_resizable},
    },
    prelude::FluentBuilder,
    *,
};

mod audio_files;
mod audio_settings;
mod automation;
mod browser;
mod clipboard;
mod clips;
mod control;
mod device_loads;
mod engine_link;
mod follow;
mod gestures;
mod metronome;
mod notes;
mod panels;
mod plugins;
mod profile;
mod project_files;
mod recording;
mod selection;
mod settings;
mod track_height;
mod tracks;
mod transport;
mod undo;
mod view;
mod warp;
#[cfg(test)]
mod test_support;
#[cfg(test)]
pub(crate) mod tests;

pub use clipboard::{AutomationSection, DawClipboard};
use clipboard::notes_span;
pub use gestures::{Drag, DragState, Scrollbar};
pub use notes::{MidiLaneKind, MidiLanes, MidiNoteResizeEdge};
use notes::{resize_midi_note_start, shift_midi_note_start};
pub use panels::{Menus, PanelView, PanelWaveforms};
use panels::{Panels, filling};
pub use project_files::PendingUnsavedAction;
pub use recording::{ActiveTrackRecording, RecordingSession};
pub use selection::{Selection, TimeSelection};
pub use settings::{AudioHardware, CommandPalette, SettingsTab, SettingsWindow};
pub use tracks::{RenameLocation, RoutingMenuKind, RoutingMenuState, TrackRenameState};
pub use transport::{TransportEditField, TransportEditState};
pub use view::{ActivePanel, Hover, MixerPanel, TimelinePanel};
pub use warp::{ClipParamDragKind, WarpModeMenuState};

pub use automation::{
    AutomationDevice, AutomationMenuKind, AutomationMenuState, AutomationPick, LaneHover,
    automation_fallback_value, automation_lane_labels,
};
pub use browser::{BrowserItem, BrowserRow, BrowserState, BrowserView, EntryKind};
use audio_files::WrittenAudio;
use device_loads::DeviceLoads;
pub use device_loads::DeviceStatus;
use plugins::PluginEdits;
use profile::ProfileState;

use crate::ui::{
    automation::render_automation_menu_overlay, command_palette::render_command_palette,
    dialogs::render_unsaved_changes_dialog, mixer::render_routing_dropdown_overlay,
    settings::render_settings_panel,
};

/// Height of the transport bar.
pub const TRANSPORT_H: f32 = 38.0;
const BROWSER_MIN_W: f32 = 200.0;
const BROWSER_MAX_W: f32 = 560.0;

/// A panel below the arrangement, at first `height` and at least `min_height` tall.
fn stacked_panel<H: DawHost>(
    height: f32,
    min_height: f32,
    panel: &Entity<PanelView<H>>,
) -> ResizablePanel {
    resizable_panel()
        .pt(px(PANEL_GUTTER))
        .bg(rgb(StudioPalette::DARK.seam))
        .size(px(height))
        .size_range(px(min_height)..Pixels::MAX)
        .child(filling(panel))
}

/// Outer shell view mounting `DawApp` as a cached view so GPUI's `splice_cached`
/// path splices consecutive single-panel updates without alternating full `DawApp::render` passes.
pub struct DawShell<H: DawHost> {
    pub app: Entity<DawApp<H>>,
}

impl<H: DawHost> Render for DawShell<H> {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.app
            .clone()
            .cached(StyleRefinement::default().size_full())
    }
}

pub struct DawApp<H: DawHost> {
    pub focus_handle: FocusHandle,
    pub project: Project,
    pub project_path: Option<PathBuf>,
    pub history: UndoHistory,
    pub selection: Selection,
    pub drag: Drag,
    pub hover: Hover,
    pub clipboard: Option<DawClipboard>,
    pub settings: DawSettings,
    pub settings_window: SettingsWindow,
    pub palette: CommandPalette,
    pub menus: Menus,
    restore_focus_pending: bool,
    pub browser: BrowserState,
    pub(crate) audio_render: AudioRenderService,
    pub(crate) audio_render_gen: HashMap<(TrackId, ClipId), u64>,
    written_audio: WrittenAudio,
    /// Per-track automation chooser selection (device + parameter).
    pub automation_picks: HashMap<TrackId, AutomationPick>,
    /// Cached automatable parameters per hosted plugin (refreshed when choosers open).
    pub plugin_param_cache: HashMap<DeviceId, Arc<[PluginParamInfo]>>,
    /// Set when a click just deleted a breakpoint, so the second click of a habitual
    /// double-click does not add a new point.
    automation_point_just_deleted: bool,
    pub pending_unsaved_action: Option<PendingUnsavedAction>,
    force_quit: bool,
    pub engine: Option<AudioEngine>,
    pub output_device_name: String,
    pub host: Arc<H>,
    pub scanned_plugins: Arc<[PluginDescriptor]>,
    pub scanning_plugins: bool,
    pub plugin_instances: HashMap<DeviceId, H::Instance>,
    /// Saved state blobs of project devices whose plugin is not live yet (e.g., restored
    /// before the plugin scan finished). Retried after each scan and preserved on save.
    unloaded_device_states: DeviceStates,
    device_loads: DeviceLoads,
    plugin_edits: PluginEdits,
    pub transport: TransportSnapshot,
    pub recording: Option<RecordingSession>,
    pub playhead_clock: PlayheadClock,
    pub playhead_samples: f64,
    pub meters: MeterSnapshot,
    pub active_panel: ActivePanel,
    pub arrangement: TimelinePanel,
    pub detail: TimelinePanel,
    pub midi_lanes: MidiLanes,
    pub mixer: MixerPanel,
    pub detail_vscroll_bounds: Rc<Cell<Bounds<Pixels>>>,
    overlay: Rc<RefCell<Option<LiveOverlay>>>,
    pub overlay_layout: Rc<RefCell<OverlayLayout>>,
    overlay_attach_attempted: bool,
    panels: Panels<H>,
    pub waveforms: PanelWaveforms,
    /// Snap-inversion modifier (`Cmd` on macOS, `Ctrl` elsewhere) currently held.
    pub snap_bypass: bool,
    pub piano_roll_draw_mode: bool,
    /// Arrangement Insert Marker beat where normal playback (`Space` / Play) starts.
    pub insert_marker_beat: f64,
    /// Exact sample position where playback last stopped (for `Shift+Space` Continue Play).
    pub last_stop_sample: Option<u64>,
    /// Active sample-accurate stop target when `PlaySelection` (`Option/Ctrl+Space`) is running.
    play_selection_stop_sample: Option<u64>,
    follow_pause: follow::FollowPause,
    pub status_message: Option<String>,
    pub last_rename_location: RenameLocation,
    pending_rename: Option<(TrackId, RenameLocation)>,
    pub renaming_track: Option<TrackRenameState>,
    pub editing_transport: Option<TransportEditState>,
    next_frame_scheduled: bool,
    last_playback_frame: Instant,
    last_window_title: String,
    _plugin_window_monitor: Option<PluginWindowMonitor>,
    /// Listens for agents while the user allows it.
    control_server: Option<daw_control::server::ControlServer>,
    pub profile: Option<Box<ProfileState>>,
}

impl<H: DawHost> DawApp<H> {
    pub fn new(host: Arc<H>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_inner(host, window, true, cx)
    }

    #[cfg(test)]
    pub(crate) fn new_headless_for_test(
        host: Arc<H>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(host, window, false, cx)
    }

    fn new_inner(
        host: Arc<H>,
        window: &mut Window,
        enable_hardware: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let settings = if enable_hardware {
            DawSettings::load_default()
        } else {
            DawSettings::default()
        };
        let hardware = if enable_hardware {
            AudioHardware::list()
        } else {
            AudioHardware::default()
        };

        let (mut engine, sample_rate, output_device_name, status_message) = if enable_hardware {
            match AudioEngine::start_with_configs(&settings.audio, &settings.midi)
                .or_else(|_| AudioEngine::start(settings.audio.sample_rate))
            {
                Ok(mut eng) => {
                    Self::collect_retired_resources(&mut eng, cx);
                    let sr = eng.sample_rate();
                    let name = eng.output_device_name().to_string();
                    (Some(eng), sr, name, None)
                }
                Err(err) => (
                    None,
                    DEFAULT_SAMPLE_RATE,
                    "No Audio Interface".to_string(),
                    Some(format!("Audio init failed: {err}")),
                ),
            }
        } else {
            (None, DEFAULT_SAMPLE_RATE, "Headless Test".to_string(), None)
        };

        let project = Project::new_default(sample_rate);
        if let Some(ref mut eng) = engine {
            eng.sync_project(&project);
            eng.send(EngineCommand::SetMetronome(settings.metronome));
        }

        let transport = TransportSnapshot {
            is_playing: false,
            counting_in: false,
            is_recording: false,
            sample_position: 0,
            sample_rate,
            bpm: project.bpm,
            loop_samples: None,
        };

        let plugin_window_monitor = if enable_hardware {
            // Event-driven monitor for hosted plugin editor windows (0% idle CPU).
            let (event_tx, event_rx) = async_channel::unbounded();
            let mon = Some(PluginWindowMonitor::attach(move |event| {
                let _ = event_tx.try_send(event);
            }));
            cx.spawn(async move |this, cx| {
                while let Ok(event) = event_rx.recv().await {
                    let _ = this.update(cx, |app, cx| app.on_plugin_window_event(event, cx));
                }
            })
            .detach();
            mon
        } else {
            None
        };

        let audio_render = AudioRenderService::new();
        {
            let (render_wake_tx, render_wake_rx) = async_channel::bounded::<()>(1);
            audio_render.set_on_complete(Arc::new(move || {
                let _ = render_wake_tx.try_send(());
            }));
            cx.spawn(async move |this, cx| {
                while render_wake_rx.recv().await.is_ok() {
                    let _ = this.update(cx, |app, cx| {
                        app.apply_completed_audio_renders(cx);
                    });
                }
            })
            .detach();
        }

        let browser = BrowserState::new(&settings.browser, window, cx);

        let mut app = Self {
            focus_handle,
            project,
            project_path: None,
            history: UndoHistory::new(),
            selection: Selection::default(),
            drag: Drag::default(),
            hover: Hover::default(),
            settings,
            settings_window: SettingsWindow::new(hardware, window, cx),
            palette: CommandPalette::new(window, cx),
            menus: Menus::default(),
            restore_focus_pending: false,
            browser,
            audio_render,
            audio_render_gen: HashMap::new(),
            written_audio: WrittenAudio::default(),
            automation_picks: HashMap::new(),
            plugin_param_cache: HashMap::new(),
            automation_point_just_deleted: false,
            pending_unsaved_action: None,
            force_quit: false,
            engine,
            output_device_name,
            host,
            scanned_plugins: Arc::from([]),
            scanning_plugins: false,
            plugin_instances: HashMap::new(),
            unloaded_device_states: HashMap::new(),
            device_loads: DeviceLoads::default(),
            plugin_edits: PluginEdits::default(),
            transport,
            recording: None,
            playhead_clock: PlayheadClock::new(),
            playhead_samples: 0.0,
            meters: MeterSnapshot::default(),
            active_panel: ActivePanel::Arrangement,
            arrangement: TimelinePanel::new(TimelineViewport::new(36.0, 8.0, 320.0)),
            detail: TimelinePanel::new(TimelineViewport::new(64.0, 16.0, 480.0)),
            midi_lanes: MidiLanes::default(),
            mixer: MixerPanel::default(),
            detail_vscroll_bounds: Rc::new(Cell::new(Bounds::default())),
            overlay: Rc::new(RefCell::new(None)),
            overlay_layout: Rc::new(RefCell::new(OverlayLayout::default())),
            overlay_attach_attempted: false,
            panels: Panels::new(cx),
            waveforms: PanelWaveforms::default(),
            snap_bypass: false,
            piano_roll_draw_mode: false,
            insert_marker_beat: 0.0,
            last_stop_sample: None,
            play_selection_stop_sample: None,
            follow_pause: Default::default(),
            clipboard: None,
            status_message,
            last_rename_location: RenameLocation::Arrangement,
            pending_rename: None,
            renaming_track: None,
            editing_transport: None,
            next_frame_scheduled: false,
            last_playback_frame: Instant::now(),
            last_window_title: String::new(),
            _plugin_window_monitor: plugin_window_monitor,
            control_server: None,
            profile: ProfileState::from_env(),
        };

        if enable_hardware {
            // Scan VST3/CLAP/AU plugins on a background thread so window launch is instant.
            // Started first so devices of a reopened arrangement are retried once it completes.
            app.rescan_plugins(cx);
            app.scan_all_browser_folders(cx);
            app.apply_control_setting(cx);

            let last_project = || {
                let general = &app.settings.general;
                general.last_project_path.clone().filter(|p| general.load_last_project && p.exists())
            };
            if let Some(path) = profile::env_open_path().or_else(last_project) {
                app.open_project_at_launch(path, cx);
            }
        }

        app
    }
}

impl<H: DawHost> Focusable for DawApp<H> {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl<H: DawHost> DawApp<H> {
    /// The arrangement, with the browser on its left while shown.
    fn render_arrangement_area(&self, cx: &mut Context<Self>) -> AnyElement {
        let arrangement = filling(&self.panels.arrangement);
        if !self.settings.browser.visible {
            return arrangement.into_any_element();
        }
        let app = cx.entity().downgrade();
        h_resizable("daw-h-split")
            .with_handle_appearance(panel_divider_appearance(StudioPalette::DARK))
            .on_resize(move |state, _w, cx| {
                if let Some(width) = state.read(cx).sizes().first().copied() {
                    let _ = app.update(cx, |app, _| app.set_browser_width(width));
                }
            })
            .child(
                resizable_panel()
                    .size(px(self.settings.browser.width))
                    .size_range(px(BROWSER_MIN_W)..px(BROWSER_MAX_W))
                    .fixed()
                    .child(filling(&self.panels.browser)),
            )
            .child(
                resizable_panel()
                    .pl(px(PANEL_GUTTER))
                    .bg(rgb(StudioPalette::DARK.seam))
                    .size_range(px(480.0)..Pixels::MAX)
                    .child(arrangement),
            )
            .into_any_element()
    }
}

impl<H: DawHost> Render for DawApp<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.profile_begin_render(true, window, cx);
        self.sync_window_title(window);
        self.attach_overlay_if_needed(window, cx);
        self.update_overlay_layout_state();

        if let Some((track_id, location)) = self.pending_rename.take() {
            self.begin_rename_track(track_id, location, window, cx);
        }

        if self.palette.focus_pending {
            self.palette.focus_pending = false;
            // Create a fresh CommandState so query, scroll offset, and default
            // first-item selection (preserve_no_selection = false) reset cleanly.
            self.palette.state = cx.new(|cx| CommandState::new(window, cx));
            self.palette.state.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        } else if self.restore_focus_pending {
            self.restore_focus_pending = false;
            window.focus(&self.focus_handle, cx);
        }
        self.focus_browser_search_if_pending(window, cx);

        if self.settings_window.open && self.settings_window.tab == SettingsTab::Audio && self.settings_window.selects_dirty
        {
            self.sync_audio_selects(window, cx);
        }

        if self.transport.is_playing {
            if !self.overlay_active() {
                let mut auto_stopped_at: Option<u64> = None;
                if let Some(ref mut eng) = self.engine {
                    eng.drain_retired();
                    let mut snap = eng.transport();
                    if let Some(stop_sample) = self.play_selection_stop_sample {
                        if !snap.is_playing && snap.sample_position >= stop_sample {
                            auto_stopped_at = Some(snap.sample_position);
                        }
                    }
                    // Keep UI playing/recording state authoritative while commands are in flight.
                    snap.is_playing = true;
                    snap.is_recording = self.recording.is_some();
                    self.transport = snap;
                    self.meters = eng.meters().clone();
                    eng.flush_midi_out();
                }
                if let Some(stop_sample) = auto_stopped_at {
                    self.handle_engine_auto_stop(stop_sample, cx);
                } else {
                    if self.recording.is_some() {
                        self.drain_recording_buffers();
                    }
                    self.playhead_samples = self.playhead_clock.sync(&self.transport, Instant::now());
                    if let Some(stop_sample) = self.play_selection_stop_sample {
                        self.playhead_samples = self.playhead_samples.min(stop_sample as f64);
                    }
                    self.follow_playhead(cx);
                    self.schedule_next_playback_frame(window, cx);
                }
            }
        } else if self.has_any_monitoring_track() && !self.overlay_active() {
            if let Some(ref mut eng) = self.engine {
                eng.drain_retired();
                self.meters = eng.meters().clone();
                eng.flush_midi_out();
            }
            self.schedule_next_playback_frame(window, cx);
        }

        if matches!(self.drag.state, Some(DragState::ScrubPlayhead { .. })) {
            self.schedule_scrub_autoscroll(window, cx);
        }
        if matches!(
            self.drag.state,
            Some(
                DragState::MoveClip {
                    has_dragged: true,
                    ..
                } | DragState::MarqueeSelectClips {
                    has_dragged: true,
                    ..
                }
            )
        ) {
            self.schedule_arrangement_drag_autoscroll(window, cx);
        }

        let settings_open = self.settings_window.open;
        let command_palette_open = self.palette.open;
        let pending_unsaved = self.pending_unsaved_action;
        let drag_entity = cx.entity().downgrade();

        div()
            .id("daw-root")
            .key_context("Daw")
            .relative()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(StudioPalette::DARK.bg_dark))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &InputEscape, window, cx| {
                if this.renaming_track.is_some() {
                    this.cancel_rename_track(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            // Track the snap-inversion modifier before any child mouse-down handler runs.
            .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.update_snap_bypass(&ev.modifiers);
                // Panels handle clicks without taking focus, which would leave the keyboard
                // with the browser. A click inside the browser focuses it again.
                if this.browser.focus_handle.contains_focused(window, cx) {
                    window.focus(&this.focus_handle, cx);
                }
            }))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _w, _cx| {
                this.update_snap_bypass(&ev.modifiers);
            }))
            // Window-level pointer capture while any drag is active (mounted unconditionally so
            // drags started inside cached panel sub-views always work across spliced frames).
            .child(
                canvas(
                    |_bounds, _w, _cx| {},
                    move |_bounds, _, window, _cx| {
                        let move_entity = drag_entity.clone();
                        window.on_mouse_event(
                            move |ev: &MouseMoveEvent, phase, _window, cx| {
                                if phase == DispatchPhase::Bubble
                                    && move_entity
                                        .upgrade()
                                        .is_some_and(|ent| ent.read(cx).drag.state.is_some())
                                {
                                    let _ = move_entity.update(cx, |this, cx| {
                                        this.handle_mouse_move(ev, cx);
                                    });
                                }
                            },
                        );
                        let up_entity = drag_entity.clone();
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
                            if phase == DispatchPhase::Bubble
                                && ev.button == MouseButton::Left
                                && up_entity
                                    .upgrade()
                                    .is_some_and(|ent| ent.read(cx).drag.state.is_some())
                            {
                                let _ = up_entity.update(cx, |this, cx| {
                                    this.handle_mouse_up(cx);
                                });
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            // Escape cancels rename / closes modals / hides time selection; +/= and -: zoom active panel
            // (Space, Backspace/Delete, Cmd/Ctrl+C/V/E/J/R/Z/Y/Q/N/O/S/, are handled via actions.rs)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.browser.focus_handle.contains_focused(window, cx) {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        if this.editing_transport.is_some() {
                            this.cancel_edit_transport(window, cx);
                        } else if this.renaming_track.is_some() {
                            this.cancel_rename_track(window, cx);
                        } else if this.menus.warp_mode.is_some() {
                            this.menus.warp_mode = None;
                            cx.notify();
                        } else if this.menus.automation.is_some() {
                            this.close_automation_chooser(cx);
                        } else if this.menus.routing.is_some() {
                            this.close_routing_dropdown(cx);
                        } else if this.pending_unsaved_action.is_some() {
                            this.cancel_pending_unsaved_action(cx);
                        } else if this.palette.open {
                            this.close_command_palette_with_window(window, cx);
                        } else if this.settings_window.open {
                            this.close_settings(cx);
                        } else if this.selection.time.is_some() {
                            this.clear_time_selection(cx);
                        } else if this.selection.loop_region {
                            this.selection.loop_region = false;
                            this.notify_arrangement(cx);
                        }
                    }
                    "enter"
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.palette.open
                            && !this.settings_window.open
                            && this.pending_unsaved_action.is_none() =>
                    {
                        this.toggle_midi_timespan_selection(cx);
                    }
                    "+" | "="
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.palette.open
                            && !this.settings_window.open
                            && this.pending_unsaved_action.is_none() =>
                    {
                        this.zoom_panel_selection(this.active_panel, 1.25, cx);
                    }
                    "-" | "_"
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.palette.open
                            && !this.settings_window.open
                            && this.pending_unsaved_action.is_none() =>
                    {
                        this.zoom_panel_selection(this.active_panel, 1.0 / 1.25, cx);
                    }
                    "left" | "right"
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.palette.open
                            && !this.settings_window.open
                            && this.pending_unsaved_action.is_none()
                            && this.menus.routing.is_none()
                            && !ev.keystroke.modifiers.alt =>
                    {
                        let dir = if ev.keystroke.key == "left" { -1 } else { 1 };
                        let primary = is_primary_mod(&ev.keystroke.modifiers);
                        match this.active_panel {
                            ActivePanel::Arrangement => {
                                if primary {
                                    this.resize_loop_region_by_grid(dir, cx);
                                } else if this.selection.loop_region {
                                    this.nudge_loop_region(dir, cx);
                                } else if !this.selection.clips.is_empty()
                                    || this.project.selected_clip.is_some()
                                {
                                    this.nudge_selected_clips(dir, cx);
                                } else if this.project.loop_enabled {
                                    this.nudge_loop_region(dir, cx);
                                }
                            }
                            ActivePanel::ClipDetail if !primary => {
                                this.nudge_selected_midi_notes(dir, 0, cx);
                            }
                            _ => {}
                        }
                    }
                    "up" | "down"
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.palette.open
                            && !this.settings_window.open
                            && this.pending_unsaved_action.is_none()
                            && this.menus.routing.is_none()
                            && !ev.keystroke.modifiers.alt =>
                    {
                        let primary = is_primary_mod(&ev.keystroke.modifiers);
                        match this.active_panel {
                            ActivePanel::Arrangement => {
                                if primary {
                                    this.scale_loop_region_length(ev.keystroke.key == "up", cx);
                                } else if this.selection.loop_region || this.project.loop_enabled {
                                    let dir = if ev.keystroke.key == "up" { -1 } else { 1 };
                                    this.shift_loop_region_by_length(dir, cx);
                                }
                            }
                            ActivePanel::ClipDetail if !primary => {
                                let mag = if ev.keystroke.modifiers.shift { 12 } else { 1 };
                                let delta_pitch =
                                    if ev.keystroke.key == "up" { mag } else { -mag };
                                this.nudge_selected_midi_notes(0, delta_pitch, cx);
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }))
            // Transport bar
            .child(
                self.panels.transport.clone().cached(
                    StyleRefinement::default().w_full().h(px(TRANSPORT_H)).flex_none(),
                ),
            )
            // 4 Vertically Resizable Panels: Arrangement (beside the browser), Clip Detail,
            // Mixer, Devices
            .child(
                div().flex_1().w_full().overflow_hidden().child(
                    v_resizable("daw-v-split")
                        .with_handle_appearance(panel_divider_appearance(StudioPalette::DARK))
                        .child(
                            resizable_panel()
                                .size_range(px(140.0)..Pixels::MAX)
                                .child(self.render_arrangement_area(cx)),
                        )
                        .child(stacked_panel(190.0, 110.0, &self.panels.clip_detail))
                        .child(stacked_panel(310.0, 120.0, &self.panels.mixer))
                        .child(stacked_panel(120.0, 96.0, &self.panels.devices)),
                ),
            )
            // Routing Dropdown Overlay (anchored at root so it never clips)
            .when_some(self.menus.routing, |el, menu| {
                el.child(render_routing_dropdown_overlay(self, menu, cx))
            })
            // Automation device/parameter chooser overlay
            .when_some(self.menus.automation, |el, menu| {
                el.child(render_automation_menu_overlay(
                    self,
                    menu,
                    window.viewport_size(),
                    cx,
                ))
            })
            // Warp Mode dropdown overlay (anchored at root so it never clips)
            .when_some(self.menus.warp_mode, |el, menu| {
                el.child(crate::ui::clip_detail::render_warp_mode_dropdown_overlay(
                    self,
                    menu,
                    window.viewport_size(),
                    cx,
                ))
            })
            // Command Palette Modal Overlay
            .when(command_palette_open, |el| {
                el.child(render_command_palette(self, cx))
            })
            // Settings Modal Overlay
            .when(settings_open, |el| {
                el.child(render_settings_panel(self, cx))
            })
            // Unsaved Changes Confirmation Modal Overlay
            .when_some(pending_unsaved, |el, action| {
                el.child(render_unsaved_changes_dialog(self, action, cx))
            })
            .child(Self::panel_sync_canvas(self, true, cx))
    }
}
