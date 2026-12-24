//! Root `DawApp<H>` entity: coordinates `Project` state, global `UndoHistory`,
//! persistent `DawSettings`, `.daw` save/load, lock-free `AudioEngine`,
//! generic `PluginHost` scanning/hosting, vsync-locked smooth playback animation
//! (0% idle CPU when stopped), keyboard shortcuts, and smooth drag interactions.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use daw_core::{
    AudioDeviceInfo, AutomationTarget, ClipId, DEFAULT_SAMPLE_RATE, DawHost, DawSettings, DeviceId,
    DeviceStates, Edit, EngineCommand, MeterSnapshot, MidiNote, PluginDescriptor, PluginParamInfo,
    Project, ProjectFile, TrackId, TransportSnapshot, UndoHistory,
};
use daw_engine::{AudioEngine, AudioRenderService, load_audio_file};
use daw_host::{LiveOverlay, OverlayLayout, PluginWindowMonitor};
use daw_ui::{
    GridSettings, PANEL_GUTTER, PlayheadClock, StudioPalette, TimelineViewport, is_primary_mod,
    panel_divider_appearance,
};
use gpui_kit::{
    component::{
        command::CommandState,
        input::Escape as InputEscape,
        resizable::{h_resizable, resizable_panel, v_resizable},
        select::{SearchableVec, SelectEvent, SelectState},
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
pub use gestures::DragState;
pub use notes::{MidiLaneKind, MidiNoteResizeEdge};
use notes::{resize_midi_note_start, shift_midi_note_start};
pub use panels::{
    ArrangementPanelView, BrowserPanelView, ClipDetailPanelView, DevicesPanelView, MixerPanelView,
    PanelWaveforms, TransportPanelView,
};
pub use project_files::PendingUnsavedAction;
pub use recording::{ActiveTrackRecording, RecordingSession};
pub use selection::TimeSelection;
pub use settings::{AudioSelectOption, AudioSettingsSelects, SettingsTab};
pub use tracks::{RenameLocation, RoutingMenuKind, RoutingMenuState, TrackRenameState};
pub use transport::{TransportEditField, TransportEditState};
pub use view::ActivePanel;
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
    arrangement::ArrHoverZone, automation::render_automation_menu_overlay,
    clip_detail::PianoNoteHoverZone, command_palette::render_command_palette,
    dialogs::render_unsaved_changes_dialog, mixer::render_routing_dropdown_overlay,
    settings::render_settings_panel,
};

const BROWSER_MIN_W: f32 = 200.0;
const BROWSER_MAX_W: f32 = 560.0;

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
    pending_drag_undo: Option<Edit>,
    pub settings: DawSettings,
    pub audio_devices: Vec<AudioDeviceInfo>,
    pub audio_input_devices: Vec<AudioDeviceInfo>,
    pub midi_input_ports: Vec<String>,
    pub midi_output_ports: Vec<String>,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub command_palette_open: bool,
    command_palette_focus_pending: bool,
    restore_focus_pending: bool,
    pub command_palette_state: Entity<CommandState>,
    pub browser: BrowserState,
    pub audio_selects: AudioSettingsSelects,
    audio_selects_dirty: bool,
    pub show_mixer_io: bool,
    pub show_mixer_devices: bool,
    pub open_routing_menu: Option<RoutingMenuState>,
    pub open_automation_menu: Option<AutomationMenuState>,
    pub open_warp_mode_menu: Option<WarpModeMenuState>,
    pub(crate) audio_render: AudioRenderService,
    pub(crate) audio_render_gen: HashMap<(TrackId, ClipId), u64>,
    written_audio: WrittenAudio,
    pub selected_warp_marker: Option<(TrackId, ClipId, usize)>,
    pub hovered_warp_marker: Option<(TrackId, ClipId, usize)>,
    pub(crate) drag_orig_warp: Option<daw_core::WarpSettings>,
    pub(crate) drag_orig_warp_map: Option<daw_core::WarpMap>,
    /// Per-track automation chooser selection (device + parameter).
    pub automation_picks: HashMap<TrackId, AutomationPick>,
    /// Cached automatable parameters per hosted plugin (refreshed when choosers open).
    pub plugin_param_cache: HashMap<DeviceId, Arc<[PluginParamInfo]>>,
    /// What the pointer is over in an automation lane (drives the lane cursor).
    pub automation_hover: Option<(TrackId, AutomationTarget, LaneHover)>,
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
    pub arrangement_view: TimelineViewport,
    pub arrangement_tracks_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub arrangement_scroll_y_managed: f32,
    pub arrangement_grid: GridSettings,
    pub detail_view: TimelineViewport,
    pub detail_vscroll_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub detail_grid_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub velocity_lane_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub probability_lane_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub show_velocity_lane: bool,
    pub show_probability_lane: bool,
    pub velocity_randomize_amount: u8,
    pub probability_randomize_amount: f32,
    midi_randomize_seed: u64,
    pub piano_roll_scroll_y: f32,
    pub mixer_scroll_x: f32,
    pub mixer_viewport_w: Rc<Cell<f32>>,
    pub detail_grid: GridSettings,
    pub hovered_arrangement_clip: Option<(TrackId, ClipId, ArrHoverZone)>,
    pub hovered_piano_note: Option<(TrackId, ClipId, usize, PianoNoteHoverZone)>,
    pub hovered_midi_lane_note: Option<(TrackId, ClipId, MidiLaneKind, usize)>,
    overlay: Rc<RefCell<Option<LiveOverlay>>>,
    pub overlay_layout: Rc<RefCell<OverlayLayout>>,
    overlay_attach_attempted: bool,
    panel_transport: Entity<TransportPanelView<H>>,
    panel_arrangement: Entity<ArrangementPanelView<H>>,
    panel_clip_detail: Entity<ClipDetailPanelView<H>>,
    panel_mixer: Entity<MixerPanelView<H>>,
    panel_devices: Entity<DevicesPanelView<H>>,
    panel_browser: Entity<BrowserPanelView<H>>,
    pub waveforms: PanelWaveforms,
    /// Snap-inversion modifier (`Cmd` on macOS, `Ctrl` elsewhere) currently held.
    pub snap_bypass: bool,
    pub piano_roll_draw_mode: bool,
    pub selected_clips: BTreeSet<(TrackId, ClipId)>,
    pub track_selection_active: bool,
    pub drag_orig_clips: Vec<(TrackId, ClipId, f64)>,
    pub drag_marquee_orig_clips: BTreeSet<(TrackId, ClipId)>,
    pub time_selection: Option<TimeSelection>,
    /// Most recent Piano Roll timespan `(track_id, clip_id, start_beat, end_beat)` in Arrangement
    /// beats so pressing `Enter` can toggle between timespan+notes and notes-only selection.
    pub last_midi_timespan: Option<(TrackId, ClipId, f64, f64)>,
    /// Arrangement Insert Marker beat where normal playback (`Space` / Play) starts.
    pub insert_marker_beat: f64,
    /// Exact sample position where playback last stopped (for `Shift+Space` Continue Play).
    pub last_stop_sample: Option<u64>,
    /// Active sample-accurate stop target when `PlaySelection` (`Option/Ctrl+Space`) is running.
    play_selection_stop_sample: Option<u64>,
    follow_pause: follow::FollowPause,
    /// True when the Arrangement loop brace is focused/selected for keyboard editing.
    pub loop_region_selected: bool,
    pub clipboard: Option<DawClipboard>,
    pub selected_note_indices: BTreeSet<usize>,
    pub drag_orig_notes: Vec<(usize, MidiNote)>,
    pub drag_marquee_orig_notes: BTreeSet<usize>,
    pub status_message: Option<String>,
    pub drag_state: Option<DragState>,
    pub last_rename_location: RenameLocation,
    pending_rename: Option<(TrackId, RenameLocation)>,
    pub renaming_track: Option<TrackRenameState>,
    pub editing_transport: Option<TransportEditState>,
    next_frame_scheduled: bool,
    scrub_autoscroll_scheduled: bool,
    drag_autoscroll_scheduled: bool,
    pub last_drag_autoscroll: Instant,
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
        let (audio_devices, audio_input_devices, midi_input_ports, midi_output_ports) =
            if enable_hardware {
                (
                    AudioEngine::list_output_devices(),
                    AudioEngine::list_input_devices(),
                    AudioEngine::list_midi_input_ports(),
                    AudioEngine::list_midi_output_ports(),
                )
            } else {
                (Vec::new(), Vec::new(), Vec::new(), Vec::new())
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

        let output_device_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<AudioSelectOption<Option<String>>>::new()),
                None,
                window,
                cx,
            )
        });
        let input_device_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<AudioSelectOption<Option<String>>>::new()),
                None,
                window,
                cx,
            )
        });
        let sample_rate_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<AudioSelectOption<Option<u32>>>::new()),
                None,
                window,
                cx,
            )
        });
        let buffer_size_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<AudioSelectOption<Option<u32>>>::new()),
                None,
                window,
                cx,
            )
        });

        let sub_out = cx.subscribe_in(
            &output_device_select,
            window,
            |this,
             _,
             ev: &SelectEvent<SearchableVec<AudioSelectOption<Option<String>>>>,
             _w,
             cx| {
                if let SelectEvent::Confirm(Some(dev)) = ev {
                    this.set_audio_device(dev.clone(), cx);
                    this.audio_selects_dirty = true;
                }
            },
        );
        let sub_in = cx.subscribe_in(
            &input_device_select,
            window,
            |this,
             _,
             ev: &SelectEvent<SearchableVec<AudioSelectOption<Option<String>>>>,
             _w,
             cx| {
                if let SelectEvent::Confirm(Some(dev)) = ev {
                    this.set_audio_input_device(dev.clone(), cx);
                    this.audio_selects_dirty = true;
                }
            },
        );
        let sub_sr = cx.subscribe_in(
            &sample_rate_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<AudioSelectOption<Option<u32>>>>, _w, cx| {
                if let SelectEvent::Confirm(Some(sr)) = ev {
                    this.set_audio_sample_rate(*sr, cx);
                    this.audio_selects_dirty = true;
                }
            },
        );
        let sub_buf = cx.subscribe_in(
            &buffer_size_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<AudioSelectOption<Option<u32>>>>, _w, cx| {
                if let SelectEvent::Confirm(Some(buf)) = ev {
                    this.set_audio_buffer_size(*buf, cx);
                    this.audio_selects_dirty = true;
                }
            },
        );
        let audio_selects = AudioSettingsSelects {
            output_device: output_device_select,
            input_device: input_device_select,
            sample_rate: sample_rate_select,
            buffer_size: buffer_size_select,
            _subscriptions: vec![sub_out, sub_in, sub_sr, sub_buf],
        };

        let daw_weak = cx.entity().downgrade();
        let panel_transport = cx.new(|_| TransportPanelView {
            daw: daw_weak.clone(),
        });
        let panel_arrangement = cx.new(|_| ArrangementPanelView {
            daw: daw_weak.clone(),
        });
        let panel_clip_detail = cx.new(|_| ClipDetailPanelView {
            daw: daw_weak.clone(),
        });
        let panel_mixer = cx.new(|_| MixerPanelView {
            daw: daw_weak.clone(),
        });
        let panel_devices = cx.new(|_| DevicesPanelView {
            daw: daw_weak.clone(),
        });
        let panel_browser = cx.new(|_| BrowserPanelView { daw: daw_weak });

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

        let command_palette_state = cx.new(|cx| CommandState::new(window, cx));
        let browser = BrowserState::new(&settings.browser, window, cx);

        let mut app = Self {
            focus_handle,
            project,
            project_path: None,
            history: UndoHistory::new(),
            pending_drag_undo: None,
            settings,
            audio_devices,
            audio_input_devices,
            midi_input_ports,
            midi_output_ports,
            settings_open: false,
            settings_tab: SettingsTab::General,
            command_palette_open: false,
            command_palette_focus_pending: false,
            restore_focus_pending: false,
            command_palette_state,
            browser,
            audio_selects,
            audio_selects_dirty: true,
            show_mixer_io: true,
            show_mixer_devices: true,
            open_routing_menu: None,
            open_automation_menu: None,
            open_warp_mode_menu: None,
            audio_render,
            audio_render_gen: HashMap::new(),
            written_audio: WrittenAudio::default(),
            selected_warp_marker: None,
            hovered_warp_marker: None,
            drag_orig_warp: None,
            drag_orig_warp_map: None,
            automation_picks: HashMap::new(),
            plugin_param_cache: HashMap::new(),
            automation_hover: None,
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
            arrangement_view: TimelineViewport::new(36.0, 8.0, 320.0),
            arrangement_tracks_bounds: Rc::new(Cell::new(Bounds::default())),
            arrangement_scroll_y_managed: 0.0,
            arrangement_grid: GridSettings::default(),
            detail_view: TimelineViewport::new(64.0, 16.0, 480.0),
            detail_vscroll_bounds: Rc::new(Cell::new(Bounds::default())),
            detail_grid_bounds: Rc::new(Cell::new(Bounds::default())),
            velocity_lane_bounds: Rc::new(Cell::new(Bounds::default())),
            probability_lane_bounds: Rc::new(Cell::new(Bounds::default())),
            show_velocity_lane: true,
            show_probability_lane: false,
            velocity_randomize_amount: 20,
            probability_randomize_amount: 0.25,
            midi_randomize_seed: 0x5A17_C0DE_1234_5678,
            piano_roll_scroll_y: 0.0,
            mixer_scroll_x: 0.0,
            mixer_viewport_w: Rc::new(Cell::new(0.0)),
            detail_grid: GridSettings::default(),
            hovered_arrangement_clip: None,
            hovered_piano_note: None,
            hovered_midi_lane_note: None,
            overlay: Rc::new(RefCell::new(None)),
            overlay_layout: Rc::new(RefCell::new(OverlayLayout::default())),
            overlay_attach_attempted: false,
            panel_transport,
            panel_arrangement,
            panel_clip_detail,
            panel_mixer,
            panel_devices,
            panel_browser,
            waveforms: PanelWaveforms::default(),
            snap_bypass: false,
            piano_roll_draw_mode: false,
            selected_clips: BTreeSet::new(),
            track_selection_active: false,
            drag_orig_clips: Vec::new(),
            drag_marquee_orig_clips: BTreeSet::new(),
            time_selection: None,
            last_midi_timespan: None,
            insert_marker_beat: 0.0,
            last_stop_sample: None,
            play_selection_stop_sample: None,
            follow_pause: Default::default(),
            loop_region_selected: false,
            clipboard: None,
            selected_note_indices: BTreeSet::new(),
            drag_orig_notes: Vec::new(),
            drag_marquee_orig_notes: BTreeSet::new(),
            status_message,
            drag_state: None,
            last_rename_location: RenameLocation::Arrangement,
            pending_rename: None,
            renaming_track: None,
            editing_transport: None,
            next_frame_scheduled: false,
            scrub_autoscroll_scheduled: false,
            drag_autoscroll_scheduled: false,
            last_drag_autoscroll: Instant::now(),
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

            if let Some(open_path) = profile::env_open_path() {
                if let Ok(pf) = ProjectFile::load_from_path(&open_path) {
                    let loaded_proj = pf.into_project(load_audio_file);
                    app.apply_restored_project(loaded_proj.project, &loaded_proj.device_states, cx);
                    app.project_path = Some(open_path);
                    app.history.clear();
                    app.arrangement_view.scroll_x = 0.0;
                    app.detail_view.scroll_x = 0.0;
                }
            } else if app.settings.general.load_last_project {
                if let Some(last_path) = app.settings.general.last_project_path.clone() {
                    if last_path.exists() {
                        if let Ok(pf) = ProjectFile::load_from_path(&last_path) {
                            let loaded_proj = pf.into_project(load_audio_file);
                            app.apply_restored_project(
                                loaded_proj.project,
                                &loaded_proj.device_states,
                                cx,
                            );
                            app.project_path = Some(last_path);
                            app.history.clear();
                            app.arrangement_view.scroll_x = 0.0;
                            app.arrangement_scroll_y_managed = 0.0;
                            app.detail_view.scroll_x = 0.0;
                            app.piano_roll_scroll_y = 0.0;
                            app.mixer_scroll_x = 0.0;
                            app.hovered_arrangement_clip = None;
                            app.hovered_piano_note = None;
                        }
                    }
                }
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
        let arrangement = self
            .panel_arrangement
            .clone()
            .cached(StyleRefinement::default().size_full());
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
                    .child(
                        self.panel_browser
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    ),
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

        if self.command_palette_focus_pending {
            self.command_palette_focus_pending = false;
            // Create a fresh CommandState so query, scroll offset, and default
            // first-item selection (preserve_no_selection = false) reset cleanly.
            self.command_palette_state = cx.new(|cx| CommandState::new(window, cx));
            self.command_palette_state.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        } else if self.restore_focus_pending {
            self.restore_focus_pending = false;
            window.focus(&self.focus_handle, cx);
        }
        self.focus_browser_search_if_pending(window, cx);

        if self.settings_open && self.settings_tab == SettingsTab::Audio && self.audio_selects_dirty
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

        if matches!(self.drag_state, Some(DragState::ScrubPlayhead { .. })) {
            self.schedule_scrub_autoscroll(window, cx);
        }
        if matches!(
            self.drag_state,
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

        let settings_open = self.settings_open;
        let command_palette_open = self.command_palette_open;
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
                                        .is_some_and(|ent| ent.read(cx).drag_state.is_some())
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
                                    .is_some_and(|ent| ent.read(cx).drag_state.is_some())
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
                        } else if this.open_warp_mode_menu.is_some() {
                            this.open_warp_mode_menu = None;
                            cx.notify();
                        } else if this.open_automation_menu.is_some() {
                            this.close_automation_chooser(cx);
                        } else if this.open_routing_menu.is_some() {
                            this.close_routing_dropdown(cx);
                        } else if this.pending_unsaved_action.is_some() {
                            this.cancel_pending_unsaved_action(cx);
                        } else if this.command_palette_open {
                            this.close_command_palette_with_window(window, cx);
                        } else if this.settings_open {
                            this.close_settings(cx);
                        } else if this.time_selection.is_some() {
                            this.clear_time_selection(cx);
                        } else if this.loop_region_selected {
                            this.loop_region_selected = false;
                            this.notify_arrangement(cx);
                        }
                    }
                    "enter"
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.command_palette_open
                            && !this.settings_open
                            && this.pending_unsaved_action.is_none() =>
                    {
                        this.toggle_midi_timespan_selection(cx);
                    }
                    "+" | "="
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.command_palette_open
                            && !this.settings_open
                            && this.pending_unsaved_action.is_none() =>
                    {
                        this.zoom_panel_selection(this.active_panel, 1.25, cx);
                    }
                    "-" | "_"
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.command_palette_open
                            && !this.settings_open
                            && this.pending_unsaved_action.is_none() =>
                    {
                        this.zoom_panel_selection(this.active_panel, 1.0 / 1.25, cx);
                    }
                    "left" | "right"
                        if this.renaming_track.is_none()
                            && this.editing_transport.is_none()
                            && !this.command_palette_open
                            && !this.settings_open
                            && this.pending_unsaved_action.is_none()
                            && this.open_routing_menu.is_none()
                            && !ev.keystroke.modifiers.alt =>
                    {
                        let dir = if ev.keystroke.key == "left" { -1 } else { 1 };
                        let primary = is_primary_mod(&ev.keystroke.modifiers);
                        match this.active_panel {
                            ActivePanel::Arrangement => {
                                if primary {
                                    this.resize_loop_region_by_grid(dir, cx);
                                } else if this.loop_region_selected {
                                    this.nudge_loop_region(dir, cx);
                                } else if !this.selected_clips.is_empty()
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
                            && !this.command_palette_open
                            && !this.settings_open
                            && this.pending_unsaved_action.is_none()
                            && this.open_routing_menu.is_none()
                            && !ev.keystroke.modifiers.alt =>
                    {
                        let primary = is_primary_mod(&ev.keystroke.modifiers);
                        match this.active_panel {
                            ActivePanel::Arrangement => {
                                if primary {
                                    this.scale_loop_region_length(ev.keystroke.key == "up", cx);
                                } else if this.loop_region_selected || this.project.loop_enabled {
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
            // Fixed 38px Top Transport Bar (cached sub-view)
            .child(
                self.panel_transport
                    .clone()
                    .cached(StyleRefinement::default().w_full().h(px(38.0)).flex_none()),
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
                        .child(
                            resizable_panel()
                                .pt(px(PANEL_GUTTER))
                                .bg(rgb(StudioPalette::DARK.seam))
                                .size(px(190.0))
                                .size_range(px(110.0)..Pixels::MAX)
                                .child(
                                    self.panel_clip_detail
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                        )
                        .child(
                            resizable_panel()
                                .pt(px(PANEL_GUTTER))
                                .bg(rgb(StudioPalette::DARK.seam))
                                .size(px(310.0))
                                .size_range(px(120.0)..Pixels::MAX)
                                .child(
                                    self.panel_mixer
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                        )
                        .child(
                            resizable_panel()
                                .pt(px(PANEL_GUTTER))
                                .bg(rgb(StudioPalette::DARK.seam))
                                .size(px(120.0))
                                .size_range(px(96.0)..Pixels::MAX)
                                .child(
                                    self.panel_devices
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                        ),
                ),
            )
            // Routing Dropdown Overlay (anchored at root so it never clips)
            .when_some(self.open_routing_menu, |el, menu| {
                el.child(render_routing_dropdown_overlay(self, menu, cx))
            })
            // Automation device/parameter chooser overlay
            .when_some(self.open_automation_menu, |el, menu| {
                el.child(render_automation_menu_overlay(
                    self,
                    menu,
                    window.viewport_size(),
                    cx,
                ))
            })
            // Warp Mode dropdown overlay (anchored at root so it never clips)
            .when_some(self.open_warp_mode_menu, |el, menu| {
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
