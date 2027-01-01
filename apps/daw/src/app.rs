//! Root `DawApp<H>` entity: coordinates `Project` state, global `UndoHistory`,
//! persistent `DawSettings`, `.daw` save/load, lock-free `AudioEngine`,
//! generic `PluginHost` scanning/hosting, vsync-locked smooth playback animation
//! (0% idle CPU when stopped), keyboard shortcuts, and smooth drag interactions.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use daw_core::{
    ClipId, DEFAULT_SAMPLE_RATE, DawHost, DawSettings, DeviceId, DeviceStates, DevicesConfig, EngineCommand,
    MeterSnapshot, PluginDescriptor, PluginParamInfo, Project, TrackId, TransportSnapshot,
    UndoHistory,
};
use daw_engine::{AudioEngine, AudioRenderService, RenderFiles};
use daw_host::{LiveOverlay, OverlayLayout, PluginWindowMonitor};
use daw_ui::{
    PlayheadClock, TimelineViewport, is_copy_mod, is_primary_mod, panel_divider_appearance, panel_edge,
    theme::{PanelHeight, theme},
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
mod clip_bars;
mod clipboard;
mod clips;
mod control;
mod device_controls;
mod device_loads;
mod edited_clips;
mod engine_link;
mod expression;
mod follow;
mod gestures;
mod metronome;
mod missing_audio;
mod notes;
mod panels;
mod plugins;
mod profile;
mod project_audio;
mod project_files;
mod recording;
mod saving;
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
pub use edited_clips::EditedClip;
pub use expression::{
    EnvelopePart, EnvelopeScale, EnvelopeTarget, editable_points, envelope_label, has_envelope,
    point_size,
};
use gestures::DragCursor;
pub use gestures::{Drag, DragState, Scrollbar};
pub use notes::{MidiLane, MidiLaneKind, MidiLanes, MidiNoteResizeEdge};
use notes::{clamp_note_move, move_notes, resize_midi_note_start, shift_midi_note_start};
pub use panels::{OpenMenus, PanelView, PanelWaveforms};
use panels::{Panels, filling};
pub use project_files::PendingUnsavedAction;
pub use recording::{ActiveTrackRecording, RecordingSession};
pub use selection::{Selection, TimeSelection};
pub use settings::{
    AudioHardware, CommandPalette, SettingSelect, SettingsTab, SettingsWindow,
};
pub use tracks::{MPE_ON, RoutingMenuKind, TrackMove, TrackPanel, TrackRenameState};
pub use transport::{TransportEditField, TransportEditState};
pub use view::{ActivePanel, Hover, MixerPanel, TimelinePanel};
pub use warp::ClipParamDragKind;

pub use automation::{
    AutomationDevice, AutomationMenuKind, AutomationParamOption,
    AutomationPick, LaneHover, automation_fallback_value, automation_lane_labels,
};
pub use browser::{BrowserItem, BrowserRow, BrowserState, BrowserView, EntryKind};
use device_loads::DeviceLoads;
use missing_audio::LocatedAudio;
pub use missing_audio::{MissingAudioDialog, missing_files_title};
pub use project_audio::{AudioPlace, ProjectAudioList};
pub use device_controls::{ControlState, ShownControl};
pub use device_loads::DeviceStatus;
use plugins::PluginEdits;
pub use plugins::devices_noun;
use profile::ProfileState;

use crate::actions::is_shortcut_off_while_typing;
use crate::ui::{
    command_palette::render_command_palette, devices::devices_panel_h, dialogs::{render_missing_audio_dialog, render_unsaved_changes_dialog},
    settings::render_settings_panel,
};

/// A panel below the arrangement.
fn stacked_panel<H: DawHost>(
    height: PanelHeight,
    panel: &Entity<PanelView<H>>,
) -> ResizablePanel {
    let t = theme();
    resizable_panel()
        .pt(px(t.panels.gutter))
        .bg(rgb(t.colors.seam))
        .size(px(height.initial))
        .size_range(px(height.min)..Pixels::MAX)
        .child(filling(panel))
}

/// What is left for the Devices Panel when all others are as low as they get.
fn spare_height(window: &Window) -> f32 {
    let t = theme();
    let others = t.transport.height
        + t.panels.arrangement_min_h
        + t.panels.clip_detail.min
        + t.panels.mixer.min
        + t.panels.gutter;
    f32::from(window.viewport_size().height) - others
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
    drag_cursor: Entity<DragCursor>,
    pub hover: Hover,
    pub clipboard: Option<DawClipboard>,
    pub settings: DawSettings,
    pub settings_window: SettingsWindow,
    pub palette: CommandPalette,
    pub open_menus: OpenMenus,
    restore_focus_pending: bool,
    pub browser: BrowserState,
    pub(crate) audio_render: AudioRenderService,
    pub(crate) audio_render_gen: HashMap<(TrackId, ClipId), u64>,
    pending_join: Option<clips::PendingJoin>,
    /// Why a take could not be written to disk, until the user is told.
    recording_issue: Option<String>,
    /// Takes recorded since the project was new. They move into its folder when it is saved.
    unsaved_takes: HashSet<PathBuf>,
    located_audio: LocatedAudio,
    saving: Option<saving::Save>,
    last_save_id: u64,
    /// Per-track automation chooser selection (device + parameter).
    pub automation_picks: HashMap<TrackId, AutomationPick>,
    /// Cached automatable parameters per hosted plugin (refreshed when choosers open).
    pub plugin_param_cache: HashMap<DeviceId, Arc<[PluginParamInfo]>>,
    /// The parameters that plugins want at hand, asked for together with the above.
    pub suggested_params: HashMap<DeviceId, Vec<u32>>,
    control_values: device_controls::ControlValues,
    /// Whose devices the engine measures.
    watched_track: Option<TrackId>,
    /// How far the cards in the Devices Panel are scrolled, and where they are.
    pub devices_scroll: ScrollHandle,
    /// Rows of controls the Devices Panel has room for.
    max_device_rows: usize,
    /// Set when a click just deleted a breakpoint, so the second click of a habitual
    /// double-click does not add a new point.
    point_just_deleted: bool,
    pub pending_unsaved_action: Option<PendingUnsavedAction>,
    pub missing_audio_dialog: Option<MissingAudioDialog>,
    /// The project that the app starts with, while it is read.
    opening: Option<Task<()>>,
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
    active_panel: ActivePanel,
    pub arrangement: TimelinePanel,
    pub detail: TimelinePanel,
    shown_clips: edited_clips::ShownClips,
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
    /// While Alt is held.
    draw_inverted: bool,
    /// Of several edited clips, only the notes of the active one can be changed.
    pub focus_mode: bool,
    focus_key: Option<edited_clips::HeldFocusKey>,
    /// Height of a clip bar, once the user has resized them.
    clip_bar_h: Option<f32>,
    /// Arrangement Insert Marker beat where normal playback (`Space` / Play) starts.
    pub insert_marker_beat: f64,
    /// Exact sample position where playback last stopped (for `Shift+Space` Continue Play).
    pub last_stop_sample: Option<u64>,
    /// Active sample-accurate stop target when `PlaySelection` (`Option/Ctrl+Space`) is running.
    play_selection_stop_sample: Option<u64>,
    follow_pause: follow::FollowPause,
    pub status_message: Option<String>,
    pub last_rename_location: TrackPanel,
    pending_rename: Option<(TrackId, TrackPanel)>,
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

        let audio_load = engine.as_ref().map(AudioEngine::shared_load);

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

        let audio_render = AudioRenderService::new(
            enable_hardware.then(RenderFiles::in_system_cache).flatten(),
        );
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
            open_menus: OpenMenus::default(),
            restore_focus_pending: false,
            browser,
            audio_render,
            audio_render_gen: HashMap::new(),
            pending_join: None,
            recording_issue: None,
            unsaved_takes: HashSet::new(),
            located_audio: LocatedAudio::default(),
            saving: None,
            last_save_id: 0,
            automation_picks: HashMap::new(),
            plugin_param_cache: HashMap::new(),
            suggested_params: HashMap::new(),
            control_values: HashMap::new(),
            watched_track: None,
            devices_scroll: ScrollHandle::new(),
            max_device_rows: DevicesConfig::MAX_ROWS,
            point_just_deleted: false,
            pending_unsaved_action: None,
            missing_audio_dialog: None,
            opening: None,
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
            shown_clips: Default::default(),
            midi_lanes: MidiLanes::default(),
            mixer: MixerPanel::default(),
            detail_vscroll_bounds: Rc::new(Cell::new(Bounds::default())),
            overlay: Rc::new(RefCell::new(None)),
            overlay_layout: Rc::new(RefCell::new(OverlayLayout::default())),
            overlay_attach_attempted: false,
            panels: Panels::new(cx),
            drag_cursor: cx.new(|_| DragCursor::default()),
            waveforms: PanelWaveforms::default(),
            snap_bypass: false,
            piano_roll_draw_mode: false,
            draw_inverted: false,
            focus_mode: false,
            focus_key: None,
            clip_bar_h: None,
            insert_marker_beat: 0.0,
            last_stop_sample: None,
            play_selection_stop_sample: None,
            follow_pause: Default::default(),
            clipboard: None,
            status_message,
            last_rename_location: TrackPanel::Arrangement,
            pending_rename: None,
            renaming_track: None,
            editing_transport: None,
            next_frame_scheduled: false,
            last_playback_frame: Instant::now(),
            last_window_title: String::new(),
            _plugin_window_monitor: plugin_window_monitor,
            control_server: None,
            profile: ProfileState::from_env(audio_load),
        };

        app.watch_focus_key(window, cx);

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
        let t = theme();
        let arrangement = filling(&self.panels.arrangement);
        if !self.settings.browser.visible {
            return arrangement.into_any_element();
        }
        let app = cx.entity().downgrade();
        h_resizable("daw-h-split")
            .with_handle_appearance(panel_divider_appearance())
            .on_resize(move |state, _w, cx| {
                if let Some(width) = state.read(cx).sizes().first().copied() {
                    let _ = app.update(cx, |app, _| app.set_browser_width(width));
                }
            })
            .child(
                resizable_panel()
                    .size(px(self.settings.browser.width))
                    .size_range(px(t.panels.browser_min_w)..px(t.panels.browser_max_w))
                    .fixed()
                    .child(filling(&self.panels.browser)),
            )
            .child(
                resizable_panel()
                    .pl(px(t.panels.gutter))
                    .bg(rgb(t.colors.seam))
                    .size_range(px(t.panels.beside_browser_min_w)..Pixels::MAX)
                    .child(arrangement),
            )
            .into_any_element()
    }
}

impl<H: DawHost> DawApp<H> {
    /// The Devices Panel, which is as high as a whole number of rows of controls.
    fn render_devices_area(&self, cx: &mut Context<Self>) -> impl IntoElement + use<H> {
        let t = theme();
        let resizing = matches!(self.drag.state, Some(DragState::ResizeDevices { .. }));
        let start = |this: &mut Self, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
            this.begin_resize_devices(ev.position.y, cx);
        };
        div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(t.panels.gutter + devices_panel_h(self.device_rows())))
            .pt(px(t.panels.gutter))
            .bg(rgb(t.colors.seam))
            .child(filling(&self.panels.devices))
            .child(panel_edge("devices-edge", resizing).on_mouse_down(MouseButton::Left, cx.listener(start)))
    }
}

impl<H: DawHost> Render for DawApp<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme();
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
        self.schedule_drag_autoscroll(window, cx);
        self.limit_device_rows(spare_height(window));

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
            .bg(rgb(t.colors.bg_dark))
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
                this.drag.pressed_control = false;
                this.use_mouse_with_focus_key();
                // Panels handle clicks without taking focus, which would leave the keyboard
                // with the browser. A click inside the browser focuses it again.
                if this.browser.focus_handle.contains_focused(window, cx) {
                    window.focus(&this.focus_handle, cx);
                }
                // Once the press has started a drag.
                let app = cx.entity();
                cx.defer(move |cx| app.update(cx, |this, cx| this.sync_drag_cursor(cx)));
            }))
            .capture_key_up(cx.listener(|this, ev: &KeyUpEvent, _w, cx| {
                this.release_focus_key(Some(&ev.keystroke.key), cx);
            }))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _w, cx| {
                // macOS does not tell which keys are released while Cmd is held.
                if cfg!(target_os = "macos") && this.snap_bypass && !is_primary_mod(&ev.modifiers) {
                    this.end_focus_hold(cx);
                }
                this.update_snap_bypass(&ev.modifiers);
                this.update_draw_inversion(&ev.modifiers, cx);
                this.set_drag_copies(is_copy_mod(&ev.modifiers), cx);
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
                                        if ev.pressed_button.is_some() {
                                            this.handle_mouse_move(ev, cx);
                                        } else {
                                            // Released where the window did not hear of it.
                                            this.handle_mouse_up(cx);
                                        }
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
                if is_shortcut_off_while_typing(&ev.keystroke, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if this.browser.focus_handle.contains_focused(window, cx) {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        if this.cancel_move(cx) {
                            // Nothing else.
                        } else if this.editing_transport.is_some() {
                            this.cancel_edit_transport(window, cx);
                        } else if this.renaming_track.is_some() {
                            this.cancel_rename_track(window, cx);
                        } else if this.pending_unsaved_action.is_some() {
                            this.cancel_pending_unsaved_action(cx);
                        } else if this.missing_audio_dialog.is_some() {
                            this.close_missing_audio_dialog(cx);
                        } else if this.palette.open {
                            this.close_command_palette_with_window(window, cx);
                        } else if this.settings_window.open {
                            this.close_settings(cx);
                        } else if !this.selected_devices().is_empty() {
                            this.select_device(None, cx);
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
                                } else if !this.project.selected_clips.is_empty()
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
                    StyleRefinement::default().w_full().h(px(t.transport.height)).flex_none(),
                ),
            )
            // Panels resized to any height: Arrangement (beside the browser), Clip Detail, Mixer
            .child(
                div().flex_1().min_h_0().w_full().overflow_hidden().child(
                    v_resizable("daw-v-split")
                        .with_handle_appearance(panel_divider_appearance())
                        .child(
                            resizable_panel()
                                .size_range(px(t.panels.arrangement_min_h)..Pixels::MAX)
                                .child(self.render_arrangement_area(cx)),
                        )
                        .child(stacked_panel(t.panels.clip_detail, &self.panels.clip_detail))
                        .child(stacked_panel(t.panels.mixer, &self.panels.mixer)),
                ),
            )
            .child(self.render_devices_area(cx))
            // Command Palette Modal Overlay
            .when(command_palette_open, |el| {
                el.child(render_command_palette(self, cx))
            })
            // Settings Modal Overlay
            .when(settings_open, |el| {
                el.child(render_settings_panel(self, cx))
            })
            // Missing Audio Files Modal Overlay
            .when_some(self.missing_audio_dialog.as_ref(), |el, dialog| {
                el.child(render_missing_audio_dialog(dialog, cx))
            })
            // Unsaved Changes Confirmation Modal Overlay
            .when_some(pending_unsaved, |el, action| {
                el.child(render_unsaved_changes_dialog(self, action, cx))
            })
            // Above everything else.
            .child(
                self.drag_cursor
                    .clone()
                    .cached(StyleRefinement::default().absolute().inset_0()),
            )
            .child(Self::panel_sync_canvas(self, true, cx))
    }
}
