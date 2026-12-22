//! Root `DawApp<H>` entity: coordinates `Project` state, global `UndoHistory`,
//! persistent `DawSettings`, `.daw` save/load, lock-free `AudioEngine`,
//! generic `PluginHost` scanning/hosting, vsync-locked smooth playback animation
//! (0% idle CPU when stopped), keyboard shortcuts, and smooth drag interactions.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use daw_core::{
    AudioBuffer, AudioClip, AudioDeviceInfo, AudioInputSource, AudioOutputDest, Clip, ClipId,
    ClipKind, DawSettings, DeviceId, EngineCommand, FocusTarget, MeterLevel, MeterSnapshot,
    MidiClip, MidiEventKind, MidiNote, MonitorMode, PEAK_BLOCK_SIZE, PROJECT_FILE_EXTENSION,
    AutomationLane, AutomationTarget, PluginDescriptor, PluginHost, PluginInstance as _, PluginParamInfo, Project, ProjectFile, STANDARD_BUFFER_SIZES,
    STANDARD_SAMPLE_RATES, TrackId, TrackKind, TrackRouting, TransportSnapshot, UndoHistory,
    beats_to_samples, default_plugin_scan_config, format_bars_beats, format_mm_ss_mmm,
    is_plugin_path, latency_ms, nudge_beat_snapped, parse_bars_beats, parse_mm_ss_mmm,
    samples_to_beats,
};
use daw_engine::{
    AudioEngine, AudioRenderService, is_audio_file, is_midi_file, load_audio_file, load_midi_file,
    write_wav_f32,
};
use daw_host::{LiveOverlay, OverlayLayout, OverlayRect, SpacebarMonitor};
use daw_ui::{
    GridSettings, PANEL_GUTTER, PanSession, PlayheadClock, ScrollResult, StudioPalette,
    TimelineViewport, edge_autoscroll_velocity, is_primary_mod, min_length,
    panel_divider_appearance, snap_to_grid, snap_to_grid_ceil,
};
use gpui_kit::{
    component::{
        command::CommandState,
        input::{Escape as InputEscape, InputEvent, InputState},
        resizable::{resizable_panel, v_resizable},
        select::{SearchableVec, SelectEvent, SelectItem, SelectState},
    },
    prelude::FluentBuilder,
    *,
};

mod automation;
mod profile;
mod track_height;
mod warp;
pub use warp::{ClipParamDragKind, WarpModeMenuState};

pub use automation::{
    AutomationDevice, AutomationMenuKind, AutomationMenuState,
    AutomationPick, LaneHover, automation_fallback_value, automation_lane_labels,
};
use profile::ProfileState;

use crate::ui::{
    arrangement::{
        ArrHoverZone, TRACK_ROW_H, arrangement_natural_content_height, arrangement_track_y_range,
        render_arrangement_panel, track_main_height, track_total_height,
    },
    automation::render_automation_menu_overlay,
    clip_detail::{
        MAX_PITCH, MIN_PITCH, PIANO_ROW_H, PianoNoteHoverZone, render_clip_detail_panel,
    },
    command_palette::render_command_palette,
    devices::render_devices_panel,
    dialogs::render_unsaved_changes_dialog,
    mixer::{render_mixer_panel, render_routing_dropdown_overlay},
    settings::render_settings_panel,
    transport::render_transport_bar,
    widgets::MAX_VOLUME,
};

pub const AUDIO_DETAIL_MAX_PX_PER_BEAT: f32 = 120_000.0;
pub const MIDI_DETAIL_MAX_PX_PER_BEAT: f32 = 480.0;
const PIANO_CONTENT_H: f32 = (MAX_PITCH as usize - MIN_PITCH as usize + 1) as f32 * PIANO_ROW_H;

/// Outer shell view mounting `DawApp` as a cached view so GPUI's `splice_cached`
/// path splices consecutive single-panel updates without alternating full `DawApp::render` passes.
pub struct DawShell<H: PluginHost + Send + Sync + 'static> {
    pub app: Entity<DawApp<H>>,
}

impl<H: PluginHost + Send + Sync + 'static> Render for DawShell<H> {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.app
            .clone()
            .cached(StyleRefinement::default().size_full())
    }
}

/// Cached sub-view wrapper for the top Transport bar so spliced updates skip sibling panels.
pub struct TransportPanelView<H: PluginHost + Send + Sync + 'static> {
    daw: WeakEntity<DawApp<H>>,
}

impl<H: PluginHost + Send + Sync + 'static> Render for TransportPanelView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = self.daw.upgrade() else {
            return div().w_full().h(px(38.0)).into_any_element();
        };
        app.update(cx, |this, daw_cx| {
            this.profile_begin_render(false, window, daw_cx);
            this.update_overlay_layout_state();
            div()
                .w_full()
                .h(px(38.0))
                .relative()
                .child(render_transport_bar(this, daw_cx))
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
    }
}

/// Cached sub-view wrapper for the Arrangement panel.
pub struct ArrangementPanelView<H: PluginHost + Send + Sync + 'static> {
    daw: WeakEntity<DawApp<H>>,
}

impl<H: PluginHost + Send + Sync + 'static> Render for ArrangementPanelView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = self.daw.upgrade() else {
            return div().size_full().into_any_element();
        };
        app.update(cx, |this, daw_cx| {
            this.profile_begin_render(false, window, daw_cx);
            this.update_overlay_layout_state();
            if matches!(
                this.drag_state,
                Some(DragState::ScrubPlayhead {
                    panel: ActivePanel::Arrangement,
                    ..
                })
            ) {
                this.schedule_scrub_autoscroll(window, daw_cx);
            }
            if matches!(
                this.drag_state,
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
                this.schedule_arrangement_drag_autoscroll(window, daw_cx);
            }
            div()
                .size_full()
                .relative()
                .child(render_arrangement_panel(this, daw_cx))
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
    }
}

/// Cached sub-view wrapper for the Clip Detail / Piano Roll panel.
pub struct ClipDetailPanelView<H: PluginHost + Send + Sync + 'static> {
    daw: WeakEntity<DawApp<H>>,
}

impl<H: PluginHost + Send + Sync + 'static> Render for ClipDetailPanelView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = self.daw.upgrade() else {
            return div().size_full().into_any_element();
        };
        app.update(cx, |this, daw_cx| {
            this.profile_begin_render(false, window, daw_cx);
            this.update_overlay_layout_state();
            if matches!(
                this.drag_state,
                Some(DragState::ScrubPlayhead {
                    panel: ActivePanel::ClipDetail,
                    ..
                })
            ) {
                this.schedule_scrub_autoscroll(window, daw_cx);
            }
            div()
                .size_full()
                .relative()
                .child(render_clip_detail_panel(this, daw_cx))
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
    }
}

/// Cached sub-view wrapper for the Mixer panel.
pub struct MixerPanelView<H: PluginHost + Send + Sync + 'static> {
    daw: WeakEntity<DawApp<H>>,
}

impl<H: PluginHost + Send + Sync + 'static> Render for MixerPanelView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = self.daw.upgrade() else {
            return div().size_full().into_any_element();
        };
        app.update(cx, |this, daw_cx| {
            this.profile_begin_render(false, window, daw_cx);
            this.update_overlay_layout_state();
            div()
                .size_full()
                .relative()
                .child(render_mixer_panel(this, daw_cx))
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
    }
}

/// Cached sub-view wrapper for the Devices chain panel.
pub struct DevicesPanelView<H: PluginHost + Send + Sync + 'static> {
    daw: WeakEntity<DawApp<H>>,
}

impl<H: PluginHost + Send + Sync + 'static> Render for DevicesPanelView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = self.daw.upgrade() else {
            return div().size_full().into_any_element();
        };
        app.update(cx, |this, daw_cx| {
            this.profile_begin_render(false, window, daw_cx);
            this.update_overlay_layout_state();
            div()
                .size_full()
                .relative()
                .child(render_devices_panel(this, daw_cx))
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
    }
}

/// Which timeline view receives `+` / `-` keyboard zoom commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePanel {
    Arrangement,
    ClipDetail,
}

/// Which panel hosts an active in-place track/return rename editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameLocation {
    Arrangement,
    Mixer,
}

/// Active in-place rename editor state for an Audio, MIDI, or Return track.
pub struct TrackRenameState {
    pub track_id: TrackId,
    pub location: RenameLocation,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

/// Which transport bar readout is currently being edited inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportEditField {
    Bpm,
    TimePosition,
    BarsPosition,
}

/// Active inline editor state for a transport bar readout (BPM, MM:SS.mmm, or Bar.Beat.16th).
pub struct TransportEditState {
    pub field: TransportEditField,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

/// Active tab inside the Settings modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Audio,
    Midi,
    Plugins,
}

/// Generic option item for `gpui_kit::component::select::Select`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSelectOption<T: Clone + PartialEq> {
    pub value: T,
    pub label: SharedString,
}

impl<T: Clone + PartialEq> SelectItem for AudioSelectOption<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

/// `gpui-kit` `SelectState` entities backing the Audio Settings tab dropdowns.
pub struct AudioSettingsSelects {
    pub output_device: Entity<SelectState<SearchableVec<AudioSelectOption<Option<String>>>>>,
    pub input_device: Entity<SelectState<SearchableVec<AudioSelectOption<Option<String>>>>>,
    pub sample_rate: Entity<SelectState<SearchableVec<AudioSelectOption<Option<u32>>>>>,
    pub buffer_size: Entity<SelectState<SearchableVec<AudioSelectOption<Option<u32>>>>>,
    _subscriptions: Vec<Subscription>,
}

/// Which routing dropdown on a mixer channel strip is currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutingMenuKind {
    AudioInType,
    AudioInChannel,
    AudioOutType,
    AudioOutChannel,
    MidiInType,
    MidiInChannel,
    MidiOutType,
    MidiOutChannel,
}

/// Open mixer routing dropdown anchor state (rendered at root so it never clips).
#[derive(Debug, Clone, Copy)]
pub struct RoutingMenuState {
    pub track_id: TrackId,
    pub kind: RoutingMenuKind,
    pub anchor: Point<Pixels>,
}

/// Plugin format folder list identifier for Settings mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginPathKind {
    Vst3 = 1,
    Clap = 2,
    Au = 3,
}

/// Snapped vertical highlight line (`anchor_beat == head_beat`) or dragged time-range
/// selection (`start() < end()`) spanning one or more tracks in Arrangement beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeSelection {
    pub track_id: TrackId,
    /// Last track included in a multi-track selection (`== track_id` for single-track).
    pub end_track_id: TrackId,
    pub anchor_beat: f64,
    pub head_beat: f64,
    /// Automation lane the selection was started in (`None` = the track's clip row).
    pub lane: Option<AutomationTarget>,
    /// Lane the selection was dragged to; every lane of the track between `lane` and
    /// `head_lane` is selected.
    pub head_lane: Option<AutomationTarget>,
}

impl TimeSelection {
    #[inline]
    pub fn point(track_id: TrackId, beat: f64) -> Self {
        let b = beat.max(0.0);
        Self {
            track_id,
            end_track_id: track_id,
            anchor_beat: b,
            head_beat: b,
            lane: None,
            head_lane: None,
        }
    }

    #[inline]
    pub fn range(
        track_id: TrackId,
        end_track_id: TrackId,
        anchor_beat: f64,
        head_beat: f64,
    ) -> Self {
        Self {
            track_id,
            end_track_id,
            anchor_beat: anchor_beat.max(0.0),
            head_beat: head_beat.max(0.0),
            lane: None,
            head_lane: None,
        }
    }

    #[inline]
    pub fn start(&self) -> f64 {
        self.anchor_beat.min(self.head_beat)
    }

    #[inline]
    pub fn end(&self) -> f64 {
        self.anchor_beat.max(self.head_beat)
    }

    #[inline]
    pub fn is_range(&self) -> bool {
        self.end() - self.start() > 1e-4
    }
}

/// Envelope sections copied with clips: relative `offset`, `length`, and per-lane points.
#[derive(Debug, Clone)]
pub struct AutomationSection {
    pub offset: f64,
    pub length: f64,
    pub lanes: Vec<AutomationLane>,
}

/// One track's clips and automation inside a copied Arrangement time frame or clip selection.
#[derive(Debug, Clone)]
pub struct CopiedTrackSlice {
    /// Relative track index offset from the topmost selected track (`0` for single-track copies).
    pub track_offset: usize,
    pub kind: TrackKind,
    /// Clips with `start_beat` relative to the copied frame's start.
    pub clips: Vec<Clip>,
    /// Envelope sections with `offset` relative to the copied frame's start.
    pub automation: Vec<AutomationSection>,
}

/// Internal DAW clipboard for Copy / Paste of clip selections, full clips, or MIDI notes.
#[derive(Debug, Clone)]
pub enum DawClipboard {
    Clips {
        length_beats: f64,
        tracks: Vec<CopiedTrackSlice>,
    },
    /// Envelopes of one or more automation lanes over a time range (points relative to
    /// its start), in lane order.
    Automation {
        length_beats: f64,
        lanes: Vec<AutomationLane>,
    },
    MidiNotes {
        notes: Vec<MidiNote>,
        /// When copied from a Piano Roll timespan selection, preserves the frame duration
        /// (including leading/trailing silence) so Paste stays grid-aligned.
        frame_length_beats: Option<f64>,
    },
}

/// Action deferred while waiting for the user to respond to the Unsaved Changes dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingUnsavedAction {
    Quit,
    NewProject,
    OpenProject,
}

/// Live in-progress audio recording buffer for one armed Audio track.
pub struct ActiveAudioRecording {
    pub track_id: TrackId,
    pub start_sample: u64,
    pub start_beat: f64,
    pub sample_rate: u32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    /// Live peak buckets (every `PEAK_BLOCK_SIZE` frames) for real-time Arrangement waveform preview.
    pub peaks: Vec<(f32, f32)>,
    pending_min: f32,
    pending_max: f32,
    pending_count: usize,
}

impl ActiveAudioRecording {
    pub fn new(track_id: TrackId, start_sample: u64, start_beat: f64, sample_rate: u32) -> Self {
        Self {
            track_id,
            start_sample,
            start_beat,
            sample_rate: sample_rate.max(1),
            left: Vec::with_capacity(sample_rate as usize * 4),
            right: Vec::with_capacity(sample_rate as usize * 4),
            peaks: Vec::with_capacity(1024),
            pending_min: 0.0,
            pending_max: 0.0,
            pending_count: 0,
        }
    }

    pub fn push_samples(&mut self, left: &[f32], right: &[f32]) {
        let n = left.len().min(right.len());
        self.left.extend_from_slice(&left[..n]);
        self.right.extend_from_slice(&right[..n]);
        for i in 0..n {
            let s = 0.5 * (left[i] + right[i]);
            if self.pending_count == 0 {
                self.pending_min = s.min(0.0);
                self.pending_max = s.max(0.0);
            } else {
                if s < self.pending_min {
                    self.pending_min = s;
                }
                if s > self.pending_max {
                    self.pending_max = s;
                }
            }
            self.pending_count += 1;
            if self.pending_count >= PEAK_BLOCK_SIZE {
                self.peaks.push((self.pending_min, self.pending_max));
                self.pending_count = 0;
            }
        }
    }
}

/// Live in-progress MIDI recording buffer for one armed MIDI track.
pub struct ActiveMidiRecording {
    pub track_id: TrackId,
    pub start_beat: f64,
    pub completed_notes: Vec<MidiNote>,
    /// Currently held notes: `(pitch, velocity, start_beat_rel)`.
    pub open_notes: Vec<(u8, u8, f64)>,
}

impl ActiveMidiRecording {
    pub fn new(track_id: TrackId, start_beat: f64) -> Self {
        Self {
            track_id,
            start_beat,
            completed_notes: Vec::new(),
            open_notes: Vec::new(),
        }
    }

    pub fn push_event(&mut self, event: MidiEventKind, rel_beat: f64) {
        let rel = rel_beat.max(0.0);
        match event {
            MidiEventKind::NoteOn { note, velocity, .. } if velocity > 0 => {
                // Close any already-open note of the same pitch first.
                if let Some(pos) = self.open_notes.iter().position(|&(p, _, _)| p == note) {
                    let (pitch, vel, start_b) = self.open_notes.remove(pos);
                    self.completed_notes.push(MidiNote {
                        pitch,
                        velocity: vel,
                        start_beat: start_b,
                        duration_beats: (rel - start_b).max(1.0 / 32.0),
                        probability: 1.0,
                    });
                }
                self.open_notes.push((note, velocity, rel));
            }
            MidiEventKind::NoteOff { note, .. }
            | MidiEventKind::NoteOn {
                note, velocity: 0, ..
            } => {
                if let Some(pos) = self.open_notes.iter().position(|&(p, _, _)| p == note) {
                    let (pitch, vel, start_b) = self.open_notes.remove(pos);
                    self.completed_notes.push(MidiNote {
                        pitch,
                        velocity: vel,
                        start_beat: start_b,
                        duration_beats: (rel - start_b).max(1.0 / 32.0),
                        probability: 1.0,
                    });
                }
            }
            _ => {}
        }
    }

    /// Close all still-held notes at `end_rel_beat` and return sorted notes.
    pub fn finalize_notes(mut self, end_rel_beat: f64) -> Vec<MidiNote> {
        let end = end_rel_beat.max(0.0);
        for (pitch, vel, start_b) in self.open_notes.drain(..) {
            self.completed_notes.push(MidiNote {
                pitch,
                velocity: vel,
                start_beat: start_b,
                duration_beats: (end - start_b).max(1.0 / 32.0),
                probability: 1.0,
            });
        }
        self.completed_notes.sort_by(|a, b| {
            a.start_beat
                .total_cmp(&b.start_beat)
                .then(a.pitch.cmp(&b.pitch))
        });
        self.completed_notes
    }
}

/// Per-track live recording take.
pub enum ActiveTrackRecording {
    Audio(ActiveAudioRecording),
    Midi(ActiveMidiRecording),
}

impl ActiveTrackRecording {
    #[inline]
    pub fn start_beat(&self) -> f64 {
        match self {
            Self::Audio(r) => r.start_beat,
            Self::Midi(r) => r.start_beat,
        }
    }
}

/// Active Arrangement recording session (supports simultaneous multi-track Audio + MIDI
/// recording, punch-in/punch-out, and single-step Undo/Redo).
pub struct RecordingSession {
    pub before_project: Project,
    pub tracks: HashMap<TrackId, ActiveTrackRecording>,
    pub committed_any: bool,
    pub take_counter: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiNoteResizeEdge {
    Start,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiLaneKind {
    Velocity,
    Probability,
}

/// Compute the new `(start_beat, duration_beats)` when resizing a MIDI note from its beginning.
/// Keeps the note's end beat pinned, clamps `start_beat >= 0.0`, and preserves at least
/// `min_len.min(orig_duration_beats)` so short notes never jump left when dragged right.
fn resize_midi_note_start(
    orig_start_beat: f64,
    orig_duration_beats: f64,
    delta_beats: f64,
    snap: f64,
    min_len: f64,
) -> (f64, f64) {
    let orig_end = orig_start_beat + orig_duration_beats;
    let eff_min_len = min_len.min(orig_duration_beats);
    let max_start = (orig_end - eff_min_len).max(0.0);
    let new_start = snap_to_grid(orig_start_beat + delta_beats, snap).clamp(0.0, max_start);
    let new_dur = (orig_end - new_start).max(eff_min_len);
    (new_start, new_dur)
}

/// Apply an already-snapped `start_shift` to a selected MIDI note while keeping its end pinned.
fn shift_midi_note_start(
    orig_start_beat: f64,
    orig_duration_beats: f64,
    start_shift: f64,
    min_len: f64,
) -> (f64, f64) {
    let orig_end = orig_start_beat + orig_duration_beats;
    let eff_min_len = min_len.min(orig_duration_beats);
    let max_start = (orig_end - eff_min_len).max(0.0);
    let new_start = (orig_start_beat + start_shift).clamp(0.0, max_start);
    let new_dur = (orig_end - new_start).max(eff_min_len);
    (new_start, new_dur)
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
        start_scroll_x: f32,
        current_x: Pixels,
        has_dragged: bool,
    },
    MarqueeSelectClips {
        start_content_x: f32,
        start_content_y: f32,
        start_window_x: Pixels,
        start_window_y: Pixels,
        current_window_x: Pixels,
        current_window_y: Pixels,
        anchor_track_id: Option<TrackId>,
        additive: bool,
        has_dragged: bool,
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
        /// `offset_secs` for Audio clips, `offset_beats` for MIDI clips.
        orig_offset: f64,
        orig_loop_length_beats: f64,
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
        has_dragged: bool,
    },
    ResizeMidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        orig_pitch: u8,
        orig_start_beat: f64,
        orig_duration_beats: f64,
        edge: MidiNoteResizeEdge,
        start_x: Pixels,
        has_dragged: bool,
    },
    PanViewport {
        panel: ActivePanel,
        pan: PanSession,
    },
    ScrubPlayhead {
        panel: ActivePanel,
        clip_start_beat: f64,
        last_window_x: Pixels,
        snap: bool,
        launch_playback: bool,
    },
    SelectTimeRange {
        panel: ActivePanel,
        track_id: TrackId,
        clip_start_beat: f64,
        anchor_beat: f64,
        lane: Option<AutomationTarget>,
    },
    DrawMidiNote {
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        pitch: u8,
        start_beat: f64,
        start_x: Pixels,
    },
    /// Dragging a Velocity or Probability marker vertically (single note or relative multi-selection).
    EditMidiLaneMarker {
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        note_idx: usize,
        start_y: Pixels,
        lane_height: f32,
        orig_norm: f32,
        current_norm: f32,
    },
    /// Freehand drawing or `Alt+Drag` linear ramp across Velocity or Probability lane.
    DrawMidiLane {
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        start_x: Pixels,
        start_y: Pixels,
        prev_x: Pixels,
        current_x: Pixels,
        current_y: Pixels,
        ramp: bool,
    },
    /// Dragging the per-lane Randomize amount (`±vel` / `±prob%`) control.
    AdjustMidiLaneRandomAmount {
        lane: MidiLaneKind,
        start_x: Pixels,
        start_y: Pixels,
        orig_vel_amount: u8,
        orig_prob_amount: f32,
    },
    MarqueeSelectNotes {
        track_id: TrackId,
        clip_id: ClipId,
        start_x: Pixels,
        start_y: Pixels,
        current_x: Pixels,
        current_y: Pixels,
        additive: bool,
        has_dragged: bool,
    },
    AuditionPianoKey {
        track_id: TrackId,
        active_pitch: u8,
    },
    DragClipRegionStart {
        track_id: TrackId,
        clip_id: ClipId,
        /// Seconds for Audio clips, beats for MIDI clips.
        orig_start: f64,
        orig_end: f64,
        sync_clip_length: bool,
        start_x: Pixels,
    },
    DragClipRegionEnd {
        track_id: TrackId,
        clip_id: ClipId,
        /// Seconds for Audio clips, beats for MIDI clips.
        orig_start: f64,
        orig_end: f64,
        sync_clip_length: bool,
        start_x: Pixels,
    },
    DragClipRegionSlide {
        track_id: TrackId,
        clip_id: ClipId,
        /// Seconds for Audio clips, beats for MIDI clips.
        orig_start: f64,
        region_dur: f64,
        sync_clip_length: bool,
        start_x: Pixels,
    },
    DragLoopStart {
        orig_start_beat: f64,
        orig_end_beat: f64,
        start_x: Pixels,
    },
    DragLoopEnd {
        orig_start_beat: f64,
        orig_end_beat: f64,
        start_x: Pixels,
    },
    DragLoopSlide {
        orig_start_beat: f64,
        orig_length_beats: f64,
        start_x: Pixels,
    },
    /// Dragging (or just-added) automation breakpoint on an Arrangement lane.
    AutomationPoint {
        track_id: TrackId,
        target: AutomationTarget,
        point_idx: usize,
        lane_top: Pixels,
        lane_h: f32,
        /// Horizontal offset between the cursor and the grabbed point (no jump on grab).
        grab_dx: f32,
        /// Pointer position at grab (moves below a small threshold are ignored).
        start: Point<Pixels>,
        /// `false` until the pointer moved past the threshold; a click without a drag
        /// deletes the point (Live behaviour).
        has_dragged: bool,
    },
    /// `Alt`-drag bending the curve of the segment starting at `seg_idx`.
    AutomationCurve {
        track_id: TrackId,
        target: AutomationTarget,
        seg_idx: usize,
        start_y: Pixels,
        start_curve: f32,
        direction: f32,
        lane_h: f32,
    },
    /// Dragging a track header's bottom border to resize its Arrangement row.
    ResizeTrackHeight {
        track_id: TrackId,
        start_y: Pixels,
        start_h: f32,
    },
    /// Dragging the virtualized vertical scrollbar thumb in Arrangement tracks.
    ScrollArrY {
        start_y: Pixels,
        start_scroll_y: f32,
        travel_px: f32,
        max_scroll_y: f32,
    },
    /// Dragging the virtualized horizontal scrollbar thumb in Mixer tracks.
    ScrollMixerX {
        start_x: Pixels,
        start_scroll_x: f32,
        travel_px: f32,
        max_scroll_x: f32,
    },
    /// Dragging the virtualized vertical scrollbar thumb in Piano Roll.
    ScrollPianoY {
        start_y: Pixels,
        start_scroll_y: f32,
        travel_px: f32,
        max_scroll_y: f32,
    },
    DragWarpMarker {
        track_id: TrackId,
        clip_id: ClipId,
        marker_idx: usize,
        start_x: Pixels,
        orig_beat: f64,
        shift_slide: bool,
        has_changed: bool,
    },
    DragClipParam {
        track_id: TrackId,
        clip_id: ClipId,
        kind: ClipParamDragKind,
        start_y: Pixels,
        orig_value: f64,
    },
}

pub struct DawApp<H: PluginHost + Send + Sync + 'static> {
    pub focus_handle: FocusHandle,
    pub project: Project,
    pub project_path: Option<PathBuf>,
    pub history: UndoHistory,
    pending_drag_undo: Option<(String, Project, FocusTarget)>,
    pub settings: DawSettings,
    pub audio_devices: Vec<AudioDeviceInfo>,
    pub audio_input_devices: Vec<AudioDeviceInfo>,
    pub midi_input_ports: Vec<String>,
    pub midi_output_ports: Vec<String>,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub command_palette_open: bool,
    command_palette_focus_pending: bool,
    command_palette_restore_focus_pending: bool,
    pub command_palette_state: Entity<CommandState>,
    pub audio_selects: AudioSettingsSelects,
    audio_selects_dirty: bool,
    pub show_mixer_io: bool,
    pub show_mixer_devices: bool,
    pub open_routing_menu: Option<RoutingMenuState>,
    pub open_automation_menu: Option<AutomationMenuState>,
    pub open_warp_mode_menu: Option<WarpModeMenuState>,
    pub(crate) audio_render: AudioRenderService,
    pub(crate) audio_render_gen: HashMap<(TrackId, ClipId), u64>,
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
    unloaded_device_states: HashMap<DeviceId, Vec<u8>>,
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
    overlay_ui_tick_spawned: bool,
    panel_transport: Entity<TransportPanelView<H>>,
    panel_arrangement: Entity<ArrangementPanelView<H>>,
    panel_clip_detail: Entity<ClipDetailPanelView<H>>,
    panel_mixer: Entity<MixerPanelView<H>>,
    panel_devices: Entity<DevicesPanelView<H>>,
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
    _spacebar_monitor: Option<SpacebarMonitor>,
    pub profile: Option<Box<ProfileState>>,
}

impl<H: PluginHost + Send + Sync + 'static> DawApp<H> {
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
                Ok(eng) => {
                    let sr = eng.sample_rate();
                    let name = eng.output_device_name().to_string();
                    (Some(eng), sr, name, None)
                }
                Err(err) => (
                    None,
                    48_000,
                    "No Audio Interface".to_string(),
                    Some(format!("Audio init failed: {err}")),
                ),
            }
        } else {
            (None, 48_000, "Headless Test".to_string(), None)
        };

        let project = Project::new_default(sample_rate);
        if let Some(ref mut eng) = engine {
            eng.sync_project(&project);
        }

        let transport = TransportSnapshot {
            is_playing: false,
            is_recording: false,
            sample_position: 0,
            sample_rate,
            bpm: project.bpm,
        };

        let spacebar_monitor = if enable_hardware {
            // Event-driven macOS Spacebar monitor for hosted plugin editor windows (0% idle CPU).
            let (space_tx, space_rx) = async_channel::bounded::<()>(4);
            let mon = Some(SpacebarMonitor::attach(move || {
                let _ = space_tx.try_send(());
            }));
            cx.spawn(async move |this, cx| {
                while space_rx.recv().await.is_ok() {
                    let _ = this.update(cx, |app, cx| {
                        app.toggle_play(cx);
                    });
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
        let panel_devices = cx.new(|_| DevicesPanelView { daw: daw_weak });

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
            command_palette_restore_focus_pending: false,
            command_palette_state,
            audio_selects,
            audio_selects_dirty: true,
            show_mixer_io: true,
            show_mixer_devices: true,
            open_routing_menu: None,
            open_automation_menu: None,
            open_warp_mode_menu: None,
            audio_render,
            audio_render_gen: HashMap::new(),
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
            overlay_ui_tick_spawned: false,
            panel_transport,
            panel_arrangement,
            panel_clip_detail,
            panel_mixer,
            panel_devices,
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
            _spacebar_monitor: spacebar_monitor,
            profile: ProfileState::from_env(),
        };

        if enable_hardware {
            // Scan VST3/CLAP/AU plugins on a background thread so window launch is instant.
            // Started first so devices of a reopened arrangement are retried once it completes.
            app.rescan_plugins(cx);

            if let Some(open_path) = profile::env_open_path() {
                if let Ok(pf) = ProjectFile::load_from_path(&open_path) {
                    let loaded_proj = pf.into_project(load_audio_file);
                    app.apply_restored_project(loaded_proj.project, &loaded_proj.device_states);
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

    fn compute_window_title(&self) -> String {
        let dirty = if self.history.is_dirty() { " •" } else { "" };
        format!("DAW — {}{}", self.project.name, dirty)
    }

    fn sync_window_title(&mut self, window: &mut Window) {
        let title = self.compute_window_title();
        if title != self.last_window_title {
            window.set_window_title(&title);
            self.last_window_title = title;
        }
    }

    // -------------------------------------------------------------------------
    // Global Undo / Redo & Automatic View Switching / Scrolling
    // -------------------------------------------------------------------------

    pub fn begin_drag_undo(&mut self, label: impl Into<String>, focus_before: FocusTarget) {
        self.pending_drag_undo = Some((label.into(), self.project.clone(), focus_before));
    }

    fn record_undo(
        &mut self,
        label: impl Into<String>,
        before: Project,
        focus_before: FocusTarget,
        focus_after: FocusTarget,
        dev_before: HashMap<DeviceId, Vec<u8>>,
        dev_after: HashMap<DeviceId, Vec<u8>>,
    ) {
        self.history.push(
            label,
            before,
            self.project.clone(),
            focus_before,
            focus_after,
            dev_before,
            dev_after,
        );
    }

    fn capture_device_states(&self, device_ids: &[DeviceId]) -> HashMap<DeviceId, Vec<u8>> {
        let mut out = HashMap::new();
        for &id in device_ids {
            if let Some(inst) = self.plugin_instances.get(&id) {
                if let Ok(bytes) = inst.save_state() {
                    if !bytes.is_empty() {
                        out.insert(id, bytes);
                    }
                }
            } else if let Some(bytes) = self.unloaded_device_states.get(&id) {
                // Plugin not live: keep its last saved state so saves/undo never drop it.
                out.insert(id, bytes.clone());
            }
        }
        out
    }

    fn capture_all_device_states(&self) -> HashMap<DeviceId, Vec<u8>> {
        let ids: Vec<DeviceId> = self
            .plugin_instances
            .keys()
            .chain(self.unloaded_device_states.keys())
            .copied()
            .collect();
        self.capture_device_states(&ids)
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(restore) = self.history.undo() else {
            return;
        };
        let label = restore.label.clone();
        self.apply_restored_project(restore.project, &restore.device_states);
        self.reveal_focus_target(&restore.focus);
        self.status_message = Some(format!("Undid: {label}"));
        self.notify_all(cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        let Some(restore) = self.history.redo() else {
            return;
        };
        let label = restore.label.clone();
        self.apply_restored_project(restore.project, &restore.device_states);
        self.reveal_focus_target(&restore.focus);
        self.status_message = Some(format!("Redid: {label}"));
        self.notify_all(cx);
    }

    /// Replace `self.project`, reconcile live hosted plugin instances with the new
    /// device chains, and sync the audio engine.
    fn apply_restored_project(
        &mut self,
        new_project: Project,
        device_states: &HashMap<DeviceId, Vec<u8>>,
    ) {
        // Build set of desired (track_id, device_id) pairs in the restored project.
        let mut desired_ids = HashSet::new();
        let all_tracks = new_project
            .tracks
            .iter()
            .chain(new_project.returns.iter())
            .chain(std::iter::once(&new_project.master));
        for track in all_tracks {
            for dev in &track.devices {
                desired_ids.insert(dev.id);
            }
        }

        // Remove any live plugin instances no longer present in the restored project.
        let to_remove: Vec<DeviceId> = self
            .plugin_instances
            .keys()
            .copied()
            .filter(|id| !desired_ids.contains(id))
            .collect();
        for dev_id in to_remove {
            if let Some(tid) = self.find_device_track_in(&self.project, dev_id) {
                if let Some(ref mut eng) = self.engine {
                    eng.send(EngineCommand::RemoveDevice {
                        track_id: tid,
                        device_id: dev_id,
                    });
                }
            }
            if let Some(mut inst) = self.plugin_instances.remove(&dev_id) {
                inst.close_editor();
            }
        }

        // Folded/unfolded automation, row height, and collapse are view state: keep them
        // across undo/redo snapshots.
        let mut new_project = new_project;
        for track in new_project.tracks.iter_mut() {
            if let Some(cur) = self.project.tracks.iter().find(|t| t.id == track.id) {
                track.automation_expanded = cur.automation_expanded;
                track.height = cur.height;
                track.collapsed = cur.collapsed;
            }
        }
        for ret in new_project.returns.iter_mut() {
            if let Some(cur) = self.project.returns.iter().find(|r| r.id == ret.id) {
                ret.automation_expanded = cur.automation_expanded;
            }
        }
        new_project.master.automation_expanded = self.project.master.automation_expanded;
        self.project = new_project;
        self.open_automation_menu = None;
        self.open_warp_mode_menu = None;
        self.selected_warp_marker = None;
        self.hovered_warp_marker = None;
        self.transport.bpm = self.project.bpm;
        self.selected_note_indices.clear();
        self.selected_clips.clear();
        if let Some(sel) = self.project.selected_clip {
            self.selected_clips.insert(sel);
        }
        self.time_selection = None;
        self.insert_marker_beat = 0.0;
        self.last_stop_sample = None;
        self.play_selection_stop_sample = None;
        self.renaming_track = None;
        self.pending_rename = None;
        self.sync_engine();
        self.schedule_all_audio_clip_renders(false);

        // Forget pending states of devices that are no longer part of the project.
        self.unloaded_device_states
            .retain(|id, _| desired_ids.contains(id));
        self.instantiate_missing_devices(device_states);
    }

    /// Instantiate every project device without a live plugin instance (restoring its
    /// saved state from `device_states` or `unloaded_device_states`) and sync bypass flags.
    /// Devices that fail to load keep their state in `unloaded_device_states` for a retry
    /// after the next plugin scan.
    fn instantiate_missing_devices(&mut self, device_states: &HashMap<DeviceId, Vec<u8>>) {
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

        let device_specs: Vec<(TrackId, daw_core::DeviceSlot)> = self
            .project
            .tracks
            .iter()
            .chain(self.project.returns.iter())
            .chain(std::iter::once(&self.project.master))
            .flat_map(|t| t.devices.iter().cloned().map(move |d| (t.id, d)))
            .collect();

        let mut failed: Vec<String> = Vec::new();
        for (track_id, slot) in device_specs {
            if !self.plugin_instances.contains_key(&slot.id) {
                let saved = device_states
                    .get(&slot.id)
                    .or_else(|| self.unloaded_device_states.get(&slot.id))
                    .cloned();
                match self.host.instantiate(&slot.descriptor, sr, max_block) {
                    Ok(mut inst) => {
                        if let Some(bytes) = &saved {
                            let _ = inst.load_state(bytes);
                        }
                        if let (Some(eng), Some(proc)) =
                            (self.engine.as_mut(), inst.take_processor())
                        {
                            eng.send(EngineCommand::InsertDevice {
                                track_id,
                                device_id: slot.id,
                                processor: proc,
                            });
                        }
                        self.plugin_instances.insert(slot.id, inst);
                        self.unloaded_device_states.remove(&slot.id);
                    }
                    Err(err) => {
                        if let Some(bytes) = saved {
                            self.unloaded_device_states.insert(slot.id, bytes);
                        }
                        failed.push(format!("{} ({err})", slot.descriptor.name));
                    }
                }
            }
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetDeviceBypass {
                    track_id,
                    device_id: slot.id,
                    bypassed: slot.bypassed,
                });
            }
        }

        // While a scan is running, failures are expected (empty catalog) and retried
        // when it completes; otherwise surface them instead of failing silently.
        if !failed.is_empty() && !self.scanning_plugins {
            self.status_message = Some(format!("Plugin load failed: {}", failed.join(", ")));
        }
    }

    fn find_device_track_in(&self, project: &Project, device_id: DeviceId) -> Option<TrackId> {
        project
            .tracks
            .iter()
            .chain(project.returns.iter())
            .chain(std::iter::once(&project.master))
            .find(|t| t.devices.iter().any(|d| d.id == device_id))
            .map(|t| t.id)
    }

    /// Switch selection and scroll Arrangement, Clip Detail, and Mixer to reveal `target`.
    fn reveal_focus_target(&mut self, target: &FocusTarget) {
        match target {
            FocusTarget::Global => {}
            &FocusTarget::Track { track_id } | &FocusTarget::Device { track_id, .. } => {
                if self.project.track(track_id).is_some() {
                    self.project.selected_track = track_id;
                    self.scroll_arrangement_to_track(track_id);
                    self.scroll_mixer_to_track(track_id);
                }
            }
            &FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            } => {
                let switched_clip = self.project.selected_clip != Some((track_id, clip_id));
                if self.project.track(track_id).is_some() {
                    self.project.selected_track = track_id;
                    self.scroll_arrangement_to_track(track_id);
                    self.scroll_mixer_to_track(track_id);
                }
                if let Some((clip_start, clip_len)) = self
                    .project
                    .clip(track_id, clip_id)
                    .map(|c| (c.start_beat, c.length_beats))
                {
                    self.project.selected_clip = Some((track_id, clip_id));
                    self.scroll_arrangement_to_beat(clip_start, clip_len);
                    if switched_clip {
                        self.detail_view.scroll_x = 0.0;
                        self.center_piano_roll_on_clip(track_id, clip_id);
                    }
                } else {
                    self.scroll_arrangement_to_beat(start_beat, 4.0);
                }
            }
            FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch,
                start_beat,
                note_indices,
            } => {
                let track_id = *track_id;
                let clip_id = *clip_id;
                let pitch = *pitch;
                let start_beat = *start_beat;
                let switched_clip = self.project.selected_clip != Some((track_id, clip_id));

                if self.project.track(track_id).is_some() {
                    self.project.selected_track = track_id;
                    self.scroll_arrangement_to_track(track_id);
                    self.scroll_mixer_to_track(track_id);
                }
                if let Some(clip) = self.project.clip(track_id, clip_id).cloned() {
                    self.project.selected_clip = Some((track_id, clip_id));
                    self.active_panel = ActivePanel::ClipDetail;
                    self.scroll_arrangement_to_beat(clip.start_beat, clip.length_beats);

                    // Highlight the undone/redone notes as selected so the user can
                    // immediately see which notes were affected.
                    self.selected_note_indices.clear();
                    if let ClipKind::Midi(ref midi) = clip.kind {
                        for &idx in note_indices {
                            if idx < midi.notes.len() {
                                self.selected_note_indices.insert(idx);
                            }
                        }
                    }

                    // Only scroll the piano roll if the note is actually outside the
                    // current viewport (or if we just switched from a different clip).
                    self.scroll_detail_to_note_if_needed(pitch, start_beat, switched_clip);
                }
            }
        }
    }

    pub fn max_arrangement_scroll_y(&self) -> f32 {
        let view_h =
            f32::from(self.arrangement_tracks_bounds.get().size.height).max(TRACK_ROW_H * 2.0);
        let content_h = arrangement_natural_content_height(&self.project);
        (content_h - view_h).max(0.0)
    }

    pub fn set_arrangement_scroll_y(&mut self, y: f32) -> bool {
        let clamped = y.clamp(0.0, self.max_arrangement_scroll_y());
        if (clamped - self.arrangement_scroll_y_managed).abs() > 0.25 {
            self.arrangement_scroll_y_managed = clamped;
            true
        } else {
            false
        }
    }

    /// Maximum number of devices across all tracks, returns, and master.
    pub fn max_track_devices(&self) -> usize {
        self.project
            .tracks
            .iter()
            .chain(self.project.returns.iter())
            .chain(std::iter::once(&self.project.master))
            .map(|t| t.devices.len())
            .max()
            .unwrap_or(0)
    }

    #[inline]
    pub fn mixer_devices_visible(&self) -> bool {
        self.show_mixer_devices && self.max_track_devices() > 0
    }

    #[inline]
    pub fn mixer_strip_w(&self, is_master: bool) -> f32 {
        if self.show_mixer_io || self.mixer_devices_visible() {
            if is_master { 110.0 } else { 108.0 }
        } else if is_master {
            88.0
        } else {
            82.0
        }
    }

    #[inline]
    pub fn mixer_strip_step_w(&self) -> f32 {
        self.mixer_strip_w(false) + 1.0
    }

    pub fn max_mixer_scroll_x(&self) -> f32 {
        let view_w = self.mixer_viewport_w.get().max(160.0);
        let total_w = (self.project.tracks.len() as f32) * self.mixer_strip_step_w();
        (total_w - view_w).max(0.0)
    }

    pub fn set_mixer_scroll_x(&mut self, x: f32) -> bool {
        let clamped = x.clamp(0.0, self.max_mixer_scroll_x());
        if (clamped - self.mixer_scroll_x).abs() > 0.25 {
            self.mixer_scroll_x = clamped;
            true
        } else {
            false
        }
    }

    pub fn handle_mixer_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = ev.delta.pixel_delta(px(20.0));
        let raw_x = f32::from(delta.x);
        let raw_y = f32::from(delta.y);
        let dx = if ev.modifiers.shift {
            -raw_y - raw_x
        } else if raw_x.abs() >= raw_y.abs() && raw_x.abs() > 0.1 {
            -raw_x
        } else if raw_x.abs() < 0.1 && raw_y.abs() > 0.1 {
            -raw_y
        } else {
            0.0
        };
        if dx.abs() > 0.01 && self.set_mixer_scroll_x(self.mixer_scroll_x + dx) {
            cx.stop_propagation();
            self.notify_mixer(cx);
        }
    }

    pub fn max_piano_roll_scroll_y(&self) -> f32 {
        let view_h =
            f32::from(self.detail_vscroll_bounds.get().size.height).max(PIANO_ROW_H * 6.0);
        (PIANO_CONTENT_H - view_h).max(0.0)
    }

    pub fn set_piano_roll_scroll_y(&mut self, y: f32) -> bool {
        let clamped = y.clamp(0.0, self.max_piano_roll_scroll_y());
        if (clamped - self.piano_roll_scroll_y).abs() > 0.25 {
            self.piano_roll_scroll_y = clamped;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn detail_content_y(&self, window_y: Pixels) -> f32 {
        let b = self.detail_grid_bounds.get();
        (f32::from(window_y - b.origin.y) + self.piano_roll_scroll_y).max(0.0)
    }

    pub(super) fn ensure_arrangement_track_visible(
        &mut self,
        track_id: TrackId,
        include_lanes: bool,
    ) {
        let raw_view_h = f32::from(self.arrangement_tracks_bounds.get().size.height);
        let Some((row_top, main_h, total_h)) =
            arrangement_track_y_range(&self.project, track_id, raw_view_h)
        else {
            return;
        };
        let view_h = raw_view_h.max(TRACK_ROW_H * 2.0);
        let block_h = if include_lanes { total_h } else { main_h };
        let row_bottom = row_top + block_h;
        let current_top = self.arrangement_scroll_y_managed;
        let current_bottom = current_top + view_h;

        if include_lanes {
            if row_top < current_top {
                let _ = self.set_arrangement_scroll_y(row_top);
            } else if row_bottom > current_bottom {
                let target_top = (row_bottom - view_h).min(row_top).max(0.0);
                let _ = self.set_arrangement_scroll_y(target_top);
            }
        } else if row_top < current_top || row_bottom > current_bottom {
            let target_top = (row_top - (view_h - main_h) * 0.5).max(0.0);
            let _ = self.set_arrangement_scroll_y(target_top);
        }
    }

    fn scroll_arrangement_to_track(&mut self, track_id: TrackId) {
        self.ensure_arrangement_track_visible(track_id, false);
    }

    fn scroll_arrangement_to_beat(&mut self, start_beat: f64, length_beats: f64) {
        let ppb = self.arrangement_view.px_per_beat.max(1.0);
        let view_w = self.arrangement_view.width();
        let clip_left = (start_beat as f32) * ppb;
        let clip_right = ((start_beat + length_beats.max(1.0)) as f32) * ppb;
        let vis_left = self.arrangement_view.scroll_x;
        let vis_right = vis_left + view_w;

        if clip_right < vis_left + 24.0 || clip_left > vis_right - 24.0 {
            let center = (clip_left + clip_right) * 0.5;
            self.arrangement_view.scroll_x = (center - view_w * 0.5).max(0.0);
        }
    }

    fn scroll_detail_to_note_if_needed(&mut self, pitch: u8, start_beat: f64, force_center: bool) {
        let row = (MAX_PITCH.saturating_sub(pitch.clamp(MIN_PITCH, MAX_PITCH))) as f32;
        let row_top = row * PIANO_ROW_H;
        let row_bottom = row_top + PIANO_ROW_H;
        let view_h =
            f32::from(self.detail_vscroll_bounds.get().size.height).max(PIANO_ROW_H * 6.0);
        let current_top = self.piano_roll_scroll_y;
        let current_bottom = current_top + view_h;

        if force_center
            || row_top < current_top + PIANO_ROW_H
            || row_bottom > current_bottom - PIANO_ROW_H
        {
            let target_y = (row_top - (view_h - PIANO_ROW_H) * 0.5).max(0.0);
            let _ = self.set_piano_roll_scroll_y(target_y);
        }

        let ppb = self.detail_view.px_per_beat.max(1.0);
        let view_w = self.detail_view.width();
        let note_x = (start_beat as f32) * ppb;
        let vis_left = self.detail_view.scroll_x;
        let vis_right = vis_left + view_w;
        if force_center || note_x < vis_left + 16.0 || note_x > vis_right - 24.0 {
            self.detail_view.scroll_x = (note_x - view_w * 0.35).max(0.0);
        }
    }

    fn scroll_mixer_to_track(&mut self, track_id: TrackId) {
        let Some(idx) = self.project.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        let strip_w = self.mixer_strip_step_w();
        let target_x = ((idx as f32) * strip_w - strip_w).max(0.0);
        let _ = self.set_mixer_scroll_x(target_x);
    }

    // -------------------------------------------------------------------------
    // File Operations (New / Open / Save / Save As) & Quit Guard
    // -------------------------------------------------------------------------

    pub fn request_new_project(&mut self, cx: &mut Context<Self>) {
        self.close_command_palette(cx);
        if self.history.is_dirty() {
            self.pending_unsaved_action = Some(PendingUnsavedAction::NewProject);
            cx.notify();
        } else {
            self.reset_to_new_project_state(cx);
        }
    }

    pub fn request_open_project(&mut self, cx: &mut Context<Self>) {
        self.close_command_palette(cx);
        if self.history.is_dirty() {
            self.pending_unsaved_action = Some(PendingUnsavedAction::OpenProject);
            cx.notify();
        } else {
            self.open_project_dialog(cx);
        }
    }

    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.force_quit || !self.history.is_dirty() {
            self.shutdown_and_quit(cx);
        } else {
            self.close_command_palette(cx);
            self.pending_unsaved_action = Some(PendingUnsavedAction::Quit);
            cx.notify();
        }
    }

    pub fn should_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.force_quit || !self.history.is_dirty() {
            self.cleanup_before_exit();
            cx.quit();
            true
        } else {
            if self.command_palette_open {
                self.close_command_palette_with_window(window, cx);
            }
            self.pending_unsaved_action = Some(PendingUnsavedAction::Quit);
            self.sync_window_title(window);

            if let Some((track_id, location)) = self.pending_rename.take() {
                self.begin_rename_track(track_id, location, window, cx);
            }

            if self.settings_open
                && self.settings_tab == SettingsTab::Audio
                && self.audio_selects_dirty
            {
                self.sync_audio_selects(window, cx);
            }
            cx.notify();
            false
        }
    }

    pub fn cancel_pending_unsaved_action(&mut self, cx: &mut Context<Self>) {
        self.pending_unsaved_action = None;
        cx.notify();
    }

    pub fn confirm_discard_and_proceed(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.pending_unsaved_action.take() else {
            return;
        };
        match action {
            PendingUnsavedAction::Quit => self.shutdown_and_quit(cx),
            PendingUnsavedAction::NewProject => self.reset_to_new_project_state(cx),
            PendingUnsavedAction::OpenProject => self.open_project_dialog(cx),
        }
    }

    pub fn confirm_save_and_proceed(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.pending_unsaved_action.take() else {
            return;
        };
        if let Some(path) = self.project_path.clone() {
            if self.write_project_to_path(path, cx) {
                self.proceed_after_save(action, cx);
            }
        } else {
            self.save_project_as_then(Some(action), cx);
        }
    }

    fn proceed_after_save(&mut self, action: PendingUnsavedAction, cx: &mut Context<Self>) {
        match action {
            PendingUnsavedAction::Quit => self.shutdown_and_quit(cx),
            PendingUnsavedAction::NewProject => self.reset_to_new_project_state(cx),
            PendingUnsavedAction::OpenProject => self.open_project_dialog(cx),
        }
    }

    fn cleanup_before_exit(&mut self) {
        self.transport.is_playing = false;
        self.profile = None;
        if let Some(ref mut overlay) = *self.overlay.borrow_mut() {
            overlay.shutdown();
        }
        *self.overlay.borrow_mut() = None;
        for (_, mut inst) in self.plugin_instances.drain() {
            inst.close_editor();
        }
        self.engine = None;
    }

    fn shutdown_and_quit(&mut self, cx: &mut Context<Self>) {
        self.force_quit = true;
        self.cleanup_before_exit();
        cx.quit();
    }

    pub fn save_project(&mut self, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        if let Some(path) = self.project_path.clone() {
            self.write_project_to_path(path, cx);
        } else {
            self.save_project_as_then(None, cx);
        }
    }

    pub fn save_project_as(&mut self, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        self.save_project_as_then(None, cx);
    }

    fn save_project_as_then(
        &mut self,
        follow_up: Option<PendingUnsavedAction>,
        cx: &mut Context<Self>,
    ) {
        let suggested = format!("{}.{}", self.project.name, PROJECT_FILE_EXTENSION);
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .add_filter("DAW Project", &[PROJECT_FILE_EXTENSION])
                        .set_file_name(&suggested)
                        .save_file()
                })
                .await;

            if let Some(mut path) = picked {
                if path.extension().is_none() {
                    path.set_extension(PROJECT_FILE_EXTENSION);
                }
                let _ = this.update(cx, |app, cx| {
                    let states = app.capture_all_device_states();
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        app.project.name = stem.to_string();
                    }
                    let pf = ProjectFile::from_project(&app.project, &states);
                    match pf.save_to_path(&path) {
                        Ok(()) => {
                            app.project_path = Some(path.clone());
                            app.record_last_project_path(&path);
                            app.history.mark_saved();
                            app.status_message = Some(format!("Saved {}", app.project.name));
                            if let Some(act) = follow_up {
                                match act {
                                    PendingUnsavedAction::Quit => app.shutdown_and_quit(cx),
                                    PendingUnsavedAction::NewProject => {
                                        app.reset_to_new_project_state(cx);
                                    }
                                    PendingUnsavedAction::OpenProject => {
                                        app.open_project_dialog(cx);
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            app.status_message = Some(format!("Save failed: {err}"));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn write_project_to_path(&mut self, path: PathBuf, cx: &mut Context<Self>) -> bool {
        let states = self.capture_all_device_states();
        let pf = ProjectFile::from_project(&self.project, &states);
        match pf.save_to_path(&path) {
            Ok(()) => {
                self.record_last_project_path(&path);
                self.project_path = Some(path);
                self.history.mark_saved();
                self.status_message = Some(format!("Saved {}", self.project.name));
                cx.notify();
                true
            }
            Err(err) => {
                self.status_message = Some(format!("Save failed: {err}"));
                cx.notify();
                false
            }
        }
    }

    fn reset_to_new_project_state(&mut self, cx: &mut Context<Self>) {
        self.stop_and_rewind(cx);
        for (_, mut inst) in self.plugin_instances.drain() {
            inst.close_editor();
        }
        let sr = self
            .engine
            .as_ref()
            .map(|e| e.sample_rate())
            .unwrap_or(48_000);
        self.project = Project::new_default(sr);
        self.project_path = None;
        self.history.clear();
        self.selected_note_indices.clear();
        self.selected_clips.clear();
        self.time_selection = None;
        self.insert_marker_beat = 0.0;
        self.last_stop_sample = None;
        self.play_selection_stop_sample = None;
        self.renaming_track = None;
        self.pending_rename = None;
        self.arrangement_view.scroll_x = 0.0;
        self.arrangement_scroll_y_managed = 0.0;
        self.detail_view.scroll_x = 0.0;
        self.piano_roll_scroll_y = 0.0;
        self.mixer_scroll_x = 0.0;
        self.hovered_arrangement_clip = None;
        self.hovered_piano_note = None;
        self.hovered_midi_lane_note = None;
        self.transport.bpm = self.project.bpm;
        self.sync_engine();
        self.status_message = Some("Created new project".to_string());
        self.notify_all(cx);
    }

    fn open_project_dialog(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let path = rfd::FileDialog::new()
                        .add_filter("DAW Project", &[PROJECT_FILE_EXTENSION])
                        .pick_file()?;
                    let res = ProjectFile::load_from_path(&path)
                        .map(|pf| pf.into_project(load_audio_file));
                    Some((path, res))
                })
                .await;

            if let Some((path, res)) = loaded {
                let _ = this.update(cx, |app, cx| match res {
                    Ok(loaded_proj) => {
                        app.stop_and_rewind(cx);
                        for (_, mut inst) in app.plugin_instances.drain() {
                            inst.close_editor();
                        }
                        app.apply_restored_project(loaded_proj.project, &loaded_proj.device_states);
                        app.record_last_project_path(&path);
                        app.project_path = Some(path);
                        app.history.clear();
                        app.arrangement_view.scroll_x = 0.0;
                        app.arrangement_scroll_y_managed = 0.0;
                        app.detail_view.scroll_x = 0.0;
                        app.piano_roll_scroll_y = 0.0;
                        app.mixer_scroll_x = 0.0;
                        app.hovered_arrangement_clip = None;
                        app.hovered_piano_note = None;
                        app.hovered_midi_lane_note = None;
                        app.status_message = if loaded_proj.warnings.is_empty() {
                            Some(format!("Opened {}", app.project.name))
                        } else {
                            Some(format!(
                                "Opened {} ({} warning(s): {})",
                                app.project.name,
                                loaded_proj.warnings.len(),
                                loaded_proj.warnings[0]
                            ))
                        };
                        cx.notify();
                    }
                    Err(err) => {
                        app.status_message = Some(format!("Open failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    // -------------------------------------------------------------------------
    // Settings Panel (Audio + Plugin Paths / Individual Plugins)
    // -------------------------------------------------------------------------

    fn record_last_project_path(&mut self, path: &Path) {
        let normalized = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if self.settings.general.last_project_path.as_ref() != Some(&normalized) {
            self.settings.general.last_project_path = Some(normalized);
            let _ = self.settings.save_default();
        }
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings_tab(self.settings_tab, cx);
    }

    pub fn open_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.commit_rename_track_without_window(cx);
        self.commit_edit_transport_without_window(cx);
        self.close_command_palette(cx);
        self.audio_devices = AudioEngine::list_output_devices();
        self.audio_input_devices = AudioEngine::list_input_devices();
        self.midi_input_ports = AudioEngine::list_midi_input_ports();
        self.midi_output_ports = AudioEngine::list_midi_output_ports();
        self.open_routing_menu = None;
        self.audio_selects_dirty = true;
        self.settings_tab = tab;
        self.settings_open = true;
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        cx.notify();
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
            self.close_command_palette(cx);
        } else {
            self.open_command_palette(cx);
        }
    }

    pub fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.pending_unsaved_action.is_some() {
            return;
        }
        self.commit_rename_track_without_window(cx);
        self.commit_edit_transport_without_window(cx);
        self.open_routing_menu = None;
        self.open_automation_menu = None;
        self.open_warp_mode_menu = None;
        self.settings_open = false;
        self.command_palette_open = true;
        self.command_palette_focus_pending = true;
        self.command_palette_restore_focus_pending = false;
        cx.notify();
    }

    pub fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        if !self.command_palette_open {
            return;
        }
        self.command_palette_open = false;
        self.command_palette_focus_pending = false;
        self.command_palette_restore_focus_pending = true;
        cx.notify();
    }

    pub fn close_command_palette_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.command_palette_open = false;
        self.command_palette_focus_pending = false;
        self.command_palette_restore_focus_pending = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn toggle_load_last_project(&mut self, cx: &mut Context<Self>) {
        self.settings.general.load_last_project = !self.settings.general.load_last_project;
        let _ = self.settings.save_default();
        cx.notify();
    }

    pub fn refresh_audio_devices(&mut self, cx: &mut Context<Self>) {
        self.audio_devices = AudioEngine::list_output_devices();
        self.audio_input_devices = AudioEngine::list_input_devices();
        self.audio_selects_dirty = true;
        cx.notify();
    }

    fn sync_audio_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.audio_selects_dirty = false;
        let active_sr = self.transport.sample_rate.max(1);
        let selected_out = self.settings.audio.output_device_name.clone();
        let selected_in = self.settings.audio.input_device_name.clone();
        let selected_sr = self.settings.audio.sample_rate;
        let selected_buf = self.settings.audio.buffer_size;

        let mut out_items = vec![AudioSelectOption {
            value: None,
            label: "System Default Output".into(),
        }];
        for dev in &self.audio_devices {
            let label = format!(
                "{} ({} ch · {} Hz{})",
                dev.name,
                dev.channels,
                dev.default_sample_rate,
                if dev.is_default { " · Default" } else { "" }
            );
            out_items.push(AudioSelectOption {
                value: Some(dev.name.clone()),
                label: label.into(),
            });
        }
        self.audio_selects.output_device.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(out_items), window, cx);
            state.set_selected_value(&selected_out, window, cx);
        });

        let mut in_items = vec![AudioSelectOption {
            value: None,
            label: "System Default Input".into(),
        }];
        for dev in &self.audio_input_devices {
            let label = format!(
                "{} ({} ch · {} Hz{})",
                dev.name,
                dev.channels,
                dev.default_sample_rate,
                if dev.is_default { " · Default" } else { "" }
            );
            in_items.push(AudioSelectOption {
                value: Some(dev.name.clone()),
                label: label.into(),
            });
        }
        self.audio_selects.input_device.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(in_items), window, cx);
            state.set_selected_value(&selected_in, window, cx);
        });

        let available_rates: Vec<u32> = self
            .audio_devices
            .iter()
            .find(|d| match &selected_out {
                Some(name) => &d.name == name,
                None => d.is_default,
            })
            .map(|d| d.supported_sample_rates.clone())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| STANDARD_SAMPLE_RATES.to_vec());

        let mut sr_items = vec![AudioSelectOption {
            value: None,
            label: format!("Device Default ({active_sr} Hz)").into(),
        }];
        for sr in available_rates {
            sr_items.push(AudioSelectOption {
                value: Some(sr),
                label: format!("{sr} Hz").into(),
            });
        }
        self.audio_selects.sample_rate.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(sr_items), window, cx);
            state.set_selected_value(&selected_sr, window, cx);
        });

        let mut buf_items = vec![AudioSelectOption {
            value: None,
            label: "Device Default".into(),
        }];
        for &frames in STANDARD_BUFFER_SIZES {
            let ms = latency_ms(frames, active_sr);
            buf_items.push(AudioSelectOption {
                value: Some(frames),
                label: format!("{frames} frames ({ms:.1} ms)").into(),
            });
        }
        self.audio_selects.buffer_size.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(buf_items), window, cx);
            state.set_selected_value(&selected_buf, window, cx);
        });
    }

    pub fn refresh_midi_ports(&mut self, cx: &mut Context<Self>) {
        self.midi_input_ports = AudioEngine::list_midi_input_ports();
        self.midi_output_ports = AudioEngine::list_midi_output_ports();
        if let Some(ref mut eng) = self.engine {
            eng.reconfigure_midi(&self.settings.midi, &self.project);
        }
        cx.notify();
    }

    pub fn toggle_midi_input_port(&mut self, port_name: String, cx: &mut Context<Self>) {
        let currently_enabled = self.settings.midi.is_input_enabled(&port_name);
        self.settings
            .midi
            .set_input_enabled(&port_name, !currently_enabled);
        let _ = self.settings.save_default();
        if let Some(ref mut eng) = self.engine {
            eng.reconfigure_midi(&self.settings.midi, &self.project);
        }
        cx.notify();
    }

    pub fn toggle_midi_output_port(&mut self, port_name: String, cx: &mut Context<Self>) {
        let currently_enabled = self.settings.midi.is_output_enabled(&port_name);
        self.settings
            .midi
            .set_output_enabled(&port_name, !currently_enabled);
        let _ = self.settings.save_default();
        if let Some(ref mut eng) = self.engine {
            eng.reconfigure_midi(&self.settings.midi, &self.project);
        }
        cx.notify();
    }

    pub fn set_audio_device(&mut self, device_name: Option<String>, cx: &mut Context<Self>) {
        self.settings.audio.output_device_name = device_name;
        self.apply_audio_settings(cx);
    }

    pub fn set_audio_input_device(
        &mut self,
        input_device_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.settings.audio.input_device_name = input_device_name;
        self.apply_audio_settings(cx);
    }

    pub fn set_audio_sample_rate(&mut self, sample_rate: Option<u32>, cx: &mut Context<Self>) {
        self.settings.audio.sample_rate = sample_rate;
        self.apply_audio_settings(cx);
    }

    pub fn set_audio_buffer_size(&mut self, buffer_size: Option<u32>, cx: &mut Context<Self>) {
        self.settings.audio.buffer_size = buffer_size;
        self.apply_audio_settings(cx);
    }

    fn apply_audio_settings(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        let _ = self.settings.save_default();
        let was_playing = self.transport.is_playing;
        let saved_pos = self.transport.sample_position;
        let device_states = self.capture_all_device_states();

        for (_, mut inst) in self.plugin_instances.drain() {
            inst.close_editor();
        }
        self.engine = None;

        match AudioEngine::start_with_configs(&self.settings.audio, &self.settings.midi) {
            Ok(mut eng) => {
                let sr = eng.sample_rate();
                let name = eng.output_device_name().to_string();
                self.project.sample_rate = sr;
                self.transport.sample_rate = sr;
                self.output_device_name = name;
                eng.sync_project(&self.project);
                eng.send(EngineCommand::SeekSamples(saved_pos));
                self.engine = Some(eng);

                // Re-instantiate plugins prepared for the new sample rate / block size.
                let project_clone = self.project.clone();
                self.apply_restored_project(project_clone, &device_states);

                if was_playing {
                    self.transport.is_playing = true;
                    if let Some(ref mut eng) = self.engine {
                        eng.send(EngineCommand::Play);
                    }
                }
                self.status_message = Some(format!("Audio: {} ({} Hz)", self.output_device_name, sr));
            }
            Err(err) => {
                self.status_message = Some(format!("Audio config failed: {err}"));
            }
        }
        cx.notify();
    }

    pub fn add_plugin_path_dialog(&mut self, kind: PluginPathKind, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let folder = cx
                .background_executor()
                .spawn(async move { rfd::FileDialog::new().pick_folder() })
                .await;
            if let Some(dir) = folder {
                let _ = this.update(cx, |app, cx| {
                    let list = match kind {
                        PluginPathKind::Vst3 => &mut app.settings.plugins.vst3_paths,
                        PluginPathKind::Clap => &mut app.settings.plugins.clap_paths,
                        PluginPathKind::Au => &mut app.settings.plugins.au_paths,
                    };
                    if !list.contains(&dir) {
                        list.push(dir);
                        let _ = app.settings.save_default();
                        app.rescan_plugins(cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn remove_plugin_path(&mut self, kind: PluginPathKind, idx: usize, cx: &mut Context<Self>) {
        let list = match kind {
            PluginPathKind::Vst3 => &mut self.settings.plugins.vst3_paths,
            PluginPathKind::Clap => &mut self.settings.plugins.clap_paths,
            PluginPathKind::Au => &mut self.settings.plugins.au_paths,
        };
        if idx < list.len() {
            list.remove(idx);
            let _ = self.settings.save_default();
            self.rescan_plugins(cx);
            cx.notify();
        }
    }

    pub fn toggle_au_scanning(&mut self, cx: &mut Context<Self>) {
        self.settings.plugins.scan_au_registry = !self.settings.plugins.scan_au_registry;
        let _ = self.settings.save_default();
        self.rescan_plugins(cx);
        cx.notify();
    }

    pub fn reset_plugin_paths_to_defaults(&mut self, cx: &mut Context<Self>) {
        let indiv = std::mem::take(&mut self.settings.plugins.individual_plugins);
        self.settings.plugins = default_plugin_scan_config();
        self.settings.plugins.individual_plugins = indiv;
        let _ = self.settings.save_default();
        self.rescan_plugins(cx);
        cx.notify();
    }

    pub fn add_individual_plugin_dialog(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(target_os = "macos")]
                    let exts = &["vst3", "clap", "component"][..];
                    #[cfg(not(target_os = "macos"))]
                    let exts = &["vst3", "clap"][..];
                    rfd::FileDialog::new()
                        .add_filter("Audio Plugins", exts)
                        .pick_files()
                })
                .await;

            if let Some(paths) = picked {
                let _ = this.update(cx, |app, cx| {
                    let mut added = false;
                    for p in paths {
                        if app.settings.add_individual_plugin(p) {
                            added = true;
                        }
                    }
                    if added {
                        let _ = app.settings.save_default();
                        app.rescan_plugins(cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn remove_individual_plugin(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.settings.plugins.individual_plugins.len() {
            self.settings.plugins.individual_plugins.remove(idx);
            let _ = self.settings.save_default();
            self.rescan_plugins(cx);
            cx.notify();
        }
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

    #[inline]
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    #[inline]
    pub fn has_any_monitoring_track(&self) -> bool {
        self.project.tracks.iter().any(|t| {
            t.routing.has_input(t.kind)
                && match t.routing.monitor {
                    MonitorMode::In => true,
                    MonitorMode::Auto => t.armed,
                    MonitorMode::Off => false,
                }
        })
    }

    fn recording_wav_path(&self, track_name: &str, take_index: usize) -> PathBuf {
        let base_dir = self
            .project_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("Recordings")))
            .or_else(|| {
                DawSettings::default_config_path()
                    .and_then(|p| p.parent().map(|d| d.join("Recordings")))
            })
            .unwrap_or_else(|| std::env::temp_dir().join("daw").join("Recordings"));
        let safe_name: String = track_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let safe_name = if safe_name.is_empty() {
            "Audio".to_string()
        } else {
            safe_name
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        base_dir.join(format!("{safe_name}_{stamp}_{take_index}.wav"))
    }

    fn start_track_take(
        project: &Project,
        track: &daw_core::Track,
        start_sample: u64,
        start_beat: f64,
        sample_rate: u32,
    ) -> Option<ActiveTrackRecording> {
        if !track.armed {
            return None;
        }
        match track.kind {
            TrackKind::Audio => {
                let receives_track_audio_out = project.tracks.iter().any(|t| {
                    t.id != track.id && t.routing.audio_out == AudioOutputDest::Track(track.id)
                });
                if track.routing.audio_in == AudioInputSource::NoInput && !receives_track_audio_out
                {
                    None
                } else {
                    Some(ActiveTrackRecording::Audio(ActiveAudioRecording::new(
                        track.id,
                        start_sample,
                        start_beat,
                        sample_rate,
                    )))
                }
            }
            TrackKind::Midi => Some(ActiveTrackRecording::Midi(ActiveMidiRecording::new(
                track.id, start_beat,
            ))),
            TrackKind::Return | TrackKind::Master => None,
        }
    }

    /// Toggle Ableton-style Arrangement Record (`F9` or transport Record button).
    ///
    /// - If stopped: starts playback and records on all armed Audio/MIDI tracks.
    /// - If already playing: punches in recording at the current playhead position.
    /// - If currently recording: punches out (commits clips and keeps playback running).
    pub fn toggle_record(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.stop_recording(cx);
            return;
        }

        let now = Instant::now();
        if let Some(ref mut eng) = self.engine {
            eng.clear_recorded_buffers();
            let snap = eng.transport();
            self.transport.sample_position = snap.sample_position;
            self.transport.sample_rate = snap.sample_rate;
        }

        let sr = self.transport.sample_rate.max(1);
        let bpm = self.project.bpm.max(1.0);
        let start_sample = self.transport.sample_position;
        let start_beat = samples_to_beats(start_sample, sr as f64, bpm);

        let mut tracks = HashMap::new();
        for track in &self.project.tracks {
            if let Some(take) =
                Self::start_track_take(&self.project, track, start_sample, start_beat, sr)
            {
                tracks.insert(track.id, take);
            }
        }

        self.recording = Some(RecordingSession {
            before_project: self.project.clone(),
            tracks,
            committed_any: false,
            take_counter: 0,
        });
        self.transport.is_recording = true;

        if !self.transport.is_playing {
            self.transport.is_playing = true;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetRecording(true));
                eng.send(EngineCommand::Play);
            }
            self.playhead_clock.snap_to(start_sample, now);
            self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
        } else if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetRecording(true));
        }

        self.status_message = Some("Recording...".to_string());
        self.wake_overlay();
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Drain lock-free recorded audio chunks and MIDI events from the RT thread into the active session.
    pub fn drain_recording_buffers(&mut self) {
        let Some(ref mut session) = self.recording else {
            return;
        };
        let Some(ref mut eng) = self.engine else {
            return;
        };
        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);

        eng.drain_recorded_audio(|chunk| {
            if let Some(ActiveTrackRecording::Audio(rec)) = session.tracks.get_mut(&chunk.track_id)
            {
                let n = (chunk.frames as usize).min(chunk.left.len());
                if n == 0 {
                    return;
                }
                if rec.left.is_empty() {
                    rec.start_sample = chunk.start_sample;
                    rec.start_beat = samples_to_beats(chunk.start_sample, sr, bpm);
                }
                rec.push_samples(&chunk.left[..n], &chunk.right[..n]);
            }
        });

        eng.drain_recorded_midi(|ev| {
            if let Some(ActiveTrackRecording::Midi(rec)) = session.tracks.get_mut(&ev.track_id) {
                let ev_beat = samples_to_beats(ev.sample_position, sr, bpm);
                let rel_beat = (ev_beat - rec.start_beat).max(0.0);
                rec.push_event(ev.event, rel_beat);
            }
        });
    }

    fn commit_track_take(
        &mut self,
        take: ActiveTrackRecording,
        end_beat: f64,
        take_index: usize,
    ) -> Option<(TrackId, ClipId, f64)> {
        let bpm = self.project.bpm.max(1.0);
        match take {
            ActiveTrackRecording::Audio(rec) => {
                if rec.left.is_empty() {
                    return None;
                }
                let track_name = self
                    .project
                    .track(rec.track_id)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| "Audio".to_string());
                let wav_path = self.recording_wav_path(&track_name, take_index);
                let saved_path =
                    match write_wav_f32(&wav_path, rec.sample_rate, &rec.left, &rec.right) {
                        Ok(()) => Some(wav_path),
                        Err(err) => {
                            eprintln!("[daw] warning: failed to save recorded wav: {err}");
                            None
                        }
                    };
                let duration_secs = rec.left.len() as f64 / rec.sample_rate.max(1) as f64;
                let length_beats = (duration_secs * bpm / 60.0).max(0.05);
                let file_name = saved_path
                    .as_ref()
                    .and_then(|p| p.file_name().and_then(|s| s.to_str()))
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{track_name} Rec"));
                let buffer = Arc::new(AudioBuffer::from_stereo(
                    rec.sample_rate,
                    rec.left,
                    rec.right,
                ));
                let clip_name = format!("{track_name} Rec");
                let clip_id = self.project.commit_recorded_clip(
                    rec.track_id,
                    clip_name,
                    rec.start_beat,
                    length_beats,
                    ClipKind::Audio(AudioClip::new(buffer, file_name, saved_path)),
                )?;
                Some((rec.track_id, clip_id, rec.start_beat))
            }
            ActiveTrackRecording::Midi(rec) => {
                let track_id = rec.track_id;
                let start_beat = rec.start_beat;
                let length_beats = (end_beat - start_beat).max(0.0);
                if length_beats < 0.05
                    && rec.completed_notes.is_empty()
                    && rec.open_notes.is_empty()
                {
                    return None;
                }
                let clip_len = length_beats.max(0.25);
                let notes = rec.finalize_notes(clip_len);
                let track_name = self
                    .project
                    .track(track_id)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| "MIDI".to_string());
                let clip_id = self.project.commit_recorded_clip(
                    track_id,
                    format!("{track_name} Rec"),
                    start_beat,
                    clip_len,
                    ClipKind::Midi(MidiClip::new(notes)),
                )?;
                Some((track_id, clip_id, start_beat))
            }
        }
    }

    /// Stop global recording, commit all in-progress takes to the project with Undo support,
    /// and sync the updated project to the audio engine. Does not stop playback.
    pub fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_none() {
            return;
        }
        self.transport.is_recording = false;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetRecording(false));
        }
        self.drain_recording_buffers();

        let Some(mut session) = self.recording.take() else {
            return;
        };

        let sr = self.transport.sample_rate.max(1) as f64;
        let bpm = self.project.bpm.max(1.0);
        let end_beat = samples_to_beats(self.transport.sample_position, sr, bpm)
            .max(self.current_playhead_beat());

        let mut last_committed: Option<(TrackId, ClipId, f64)> = None;
        let mut committed_count = 0usize;
        let takes: Vec<ActiveTrackRecording> = session.tracks.drain().map(|(_, t)| t).collect();
        for take in takes {
            session.take_counter += 1;
            let idx = session.take_counter;
            if let Some(info) = self.commit_track_take(take, end_beat, idx) {
                last_committed = Some(info);
                committed_count += 1;
                session.committed_any = true;
            }
        }

        if session.committed_any {
            if let Some((tid, cid, start_beat)) = last_committed {
                self.selected_clips.clear();
                self.selected_clips.insert((tid, cid));
                self.project.selected_track = tid;
                self.project.selected_clip = Some((tid, cid));
                let focus_after = FocusTarget::Clip {
                    track_id: tid,
                    clip_id: cid,
                    start_beat,
                };
                self.record_undo(
                    "Record",
                    session.before_project,
                    FocusTarget::Track { track_id: tid },
                    focus_after,
                    HashMap::new(),
                    HashMap::new(),
                );
            } else {
                self.record_undo(
                    "Record",
                    session.before_project,
                    FocusTarget::Global,
                    FocusTarget::Global,
                    HashMap::new(),
                    HashMap::new(),
                );
            }
            if let Some(ref mut eng) = self.engine {
                eng.sync_project(&self.project);
            }
            self.status_message = Some(if committed_count == 1 {
                "Recorded 1 clip".to_string()
            } else {
                format!("Recorded {committed_count} clips")
            });
        } else {
            self.status_message = None;
        }
        self.wake_overlay();
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_transport(cx);
    }

    /// Canonical Arrangement Insert Marker beat where normal playback starts.
    #[inline]
    pub fn effective_insert_marker_beat(&self) -> f64 {
        self.time_selection
            .map(|sel| sel.start())
            .unwrap_or(self.insert_marker_beat)
            .max(0.0)
    }

    /// Move the Arrangement Insert Marker to `beat` without moving the Playhead
    /// (the Playhead moves when playback starts from the Insert Marker).
    pub fn set_insert_marker_beat(&mut self, beat: f64, _cx: &mut Context<Self>) {
        self.insert_marker_beat = beat.max(0.0);
    }

    fn play_from_samples(
        &mut self,
        start_samples: u64,
        stop_at_sample: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        self.play_selection_stop_sample = stop_at_sample;
        self.transport.sample_position = start_samples;
        self.transport.is_playing = true;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetStopAtSample(stop_at_sample));
            eng.send(EngineCommand::SeekSamples(start_samples));
            eng.send(EngineCommand::Play);
        }
        self.playhead_clock.snap_to(start_samples, now);
        self.playhead_samples = start_samples as f64;
        self.wake_overlay_at_sample(start_samples, stop_at_sample);
        self.notify_transport(cx);
        if !self.overlay_active() {
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
            self.notify_mixer(cx);
        }
    }

    /// Start (or restart if already playing) playback from the Arrangement Insert Marker.
    pub fn play_from_insert_marker(&mut self, cx: &mut Context<Self>) {
        let start_beat = self.effective_insert_marker_beat();
        let samples = beats_to_samples(
            start_beat,
            self.transport.sample_rate.max(1) as f64,
            self.project.bpm,
        );
        self.play_from_samples(samples, None, cx);
    }

    /// Stop active playback, keeping the Playhead right where it stopped and remembering
    /// that position for `Shift+Space` Continue Play. Pressing `Space` / Play again will
    /// jump back to the Insert Marker (matching Ableton Live 6.3).
    pub fn stop_playback(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        let mut stop_sample = self.playhead_samples.round().max(0.0) as u64;
        self.transport.is_playing = false;
        self.transport.is_recording = false;
        self.play_selection_stop_sample = None;
        if let Some(ref mut eng) = self.engine {
            let snap = eng.transport();
            stop_sample = snap.sample_position;
            eng.send(EngineCommand::Stop);
            eng.send(EngineCommand::SeekSamples(stop_sample));
            self.transport = snap;
            self.transport.is_playing = false;
            self.transport.is_recording = false;
            eng.drain_retired();
        }
        self.last_stop_sample = Some(stop_sample);
        self.transport.sample_position = stop_sample;
        self.playhead_clock.snap_to(stop_sample, now);
        self.playhead_samples = stop_sample as f64;
        self.meters = MeterSnapshot::default();
        self.wake_overlay_for_stop(stop_sample);
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
    }

    fn handle_engine_auto_stop(&mut self, stop_sample: u64, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        self.transport.is_playing = false;
        self.transport.is_recording = false;
        self.play_selection_stop_sample = None;
        self.last_stop_sample = Some(stop_sample);
        self.transport.sample_position = stop_sample;
        if let Some(ref mut eng) = self.engine {
            eng.drain_retired();
        }
        self.playhead_clock.snap_to(stop_sample, now);
        self.playhead_samples = stop_sample as f64;
        self.meters = MeterSnapshot::default();
        self.wake_overlay_for_stop(stop_sample);
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
    }

    /// Separate Transport Stop button behavior: stops playback if playing; if already stopped,
    /// rewinds the Insert Marker and Playhead to `1.1.1` (matching Ableton Live 6.3).
    pub fn stop_transport(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_playing {
            self.stop_playback(cx);
        } else {
            self.stop_and_rewind(cx);
        }
    }

    /// `Space`: Start playback from the Insert Marker, or stop if currently playing.
    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_playing {
            self.stop_playback(cx);
        } else {
            self.play_from_insert_marker(cx);
        }
    }

    /// `Shift+Space`: Continue playback from where it last stopped (or stop if currently playing).
    pub fn continue_play(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_playing {
            self.stop_playback(cx);
        } else {
            let start_samples = self.last_stop_sample.unwrap_or_else(|| {
                beats_to_samples(
                    self.effective_insert_marker_beat(),
                    self.transport.sample_rate.max(1) as f64,
                    self.project.bpm,
                )
            });
            self.play_from_samples(start_samples, None, cx);
        }
    }

    /// `Option+Space` (macOS) / `Ctrl+Space` (Windows/Linux): Play the active time selection
    /// (or selected clips span) and automatically stop at its end.
    pub fn play_selection(&mut self, cx: &mut Context<Self>) {
        let range = self
            .time_selection
            .filter(|s| s.is_range())
            .map(|s| (s.start(), s.end()))
            .or_else(|| {
                let mut min_start = f64::INFINITY;
                let mut max_end = 0.0f64;
                for &(tid, cid) in &self.selected_clips {
                    if let Some(clip) = self.project.clip(tid, cid) {
                        min_start = min_start.min(clip.start_beat);
                        max_end = max_end.max(clip.start_beat + clip.length_beats);
                    }
                }
                (min_start.is_finite() && max_end > min_start + 1e-6).then_some((min_start, max_end))
            });

        if let Some((start_beat, end_beat)) = range {
            let sr = self.transport.sample_rate.max(1) as f64;
            let bpm = self.project.bpm;
            self.insert_marker_beat = start_beat.max(0.0);
            let start_samples = beats_to_samples(start_beat.max(0.0), sr, bpm);
            let stop_samples = beats_to_samples(end_beat.max(0.0), sr, bpm).max(start_samples + 1);
            self.play_from_samples(start_samples, Some(stop_samples), cx);
        } else {
            self.play_from_insert_marker(cx);
        }
    }

    pub fn sync_loop_to_engine(&mut self) {
        if let Some(ref mut eng) = self.engine {
            eng.set_loop(
                self.project.loop_enabled,
                self.project.loop_start_beat,
                self.project.loop_end_beat(),
            );
        }
    }

    pub fn toggle_loop(&mut self, cx: &mut Context<Self>) {
        let before = self.project.clone();
        let mut region_changed = false;
        if !self.project.loop_enabled {
            if let Some(sel) = self.time_selection {
                let s0 = sel.anchor_beat.min(sel.head_beat);
                let s1 = sel.anchor_beat.max(sel.head_beat);
                if s1 > s0 + 1e-6 {
                    region_changed = self.project.set_loop_bounds(s0, s1);
                }
            }
            self.project.loop_enabled = true;
        } else {
            self.project.loop_enabled = false;
        }
        if region_changed {
            self.record_undo(
                "Set Loop Region",
                before,
                FocusTarget::Global,
                FocusTarget::Global,
                HashMap::new(),
                HashMap::new(),
            );
        }
        self.sync_loop_to_engine();
        self.notify_transport(cx);
        self.notify_arrangement(cx);
    }

    /// Begin dragging the Arrangement loop region (`mode`: 0 = start edge, 1 = end edge, 2 = slide).
    pub fn start_drag_loop_region(&mut self, mode: u8, start_x: Pixels, cx: &mut Context<Self>) {
        self.active_panel = ActivePanel::Arrangement;
        self.loop_region_selected = true;
        self.begin_drag_undo("Edit Loop Region", FocusTarget::Global);
        let orig_start_beat = self.project.loop_start_beat;
        let orig_length_beats = self.project.loop_length_beats.max(Project::MIN_LOOP_LENGTH_BEATS);
        let orig_end_beat = orig_start_beat + orig_length_beats;
        self.drag_state = Some(match mode {
            0 => DragState::DragLoopStart {
                orig_start_beat,
                orig_end_beat,
                start_x,
            },
            1 => DragState::DragLoopEnd {
                orig_start_beat,
                orig_end_beat,
                start_x,
            },
            _ => DragState::DragLoopSlide {
                orig_start_beat,
                orig_length_beats,
                start_x,
            },
        });
        self.notify_arrangement(cx);
    }

    /// Nudge the Arrangement loop region left (`direction < 0`) or right (`direction > 0`)
    /// by one Arrangement grid step while preserving its length.
    pub fn nudge_loop_region(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let grid = self.arrangement_grid_step();
        let target_start = nudge_beat_snapped(self.project.loop_start_beat, grid, direction);
        let len = self.project.loop_length_beats.max(Project::MIN_LOOP_LENGTH_BEATS);
        let before = self.project.clone();
        if self.project.set_loop_region(target_start, len) {
            self.record_undo(
                "Move Loop Region",
                before,
                FocusTarget::Global,
                FocusTarget::Global,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    /// Shift the Arrangement loop region left (`direction < 0`) or right (`direction > 0`)
    /// in steps equal to the loop region's own length.
    pub fn shift_loop_region_by_length(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let len = self.project.loop_length_beats.max(Project::MIN_LOOP_LENGTH_BEATS);
        let target_start = (self.project.loop_start_beat + (direction as f64) * len).max(0.0);
        let before = self.project.clone();
        if self.project.set_loop_region(target_start, len) {
            self.record_undo(
                "Move Loop Region",
                before,
                FocusTarget::Global,
                FocusTarget::Global,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    /// Shorten (`direction < 0`) or lengthen (`direction > 0`) the Arrangement loop region
    /// by one Arrangement grid step.
    pub fn resize_loop_region_by_grid(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let grid = self.arrangement_grid_step();
        let cur_end = self.project.loop_end_beat();
        let target_end = nudge_beat_snapped(cur_end, grid, direction);
        let min_len = grid.max(Project::MIN_LOOP_LENGTH_BEATS);
        let next_len = (target_end - self.project.loop_start_beat).max(min_len);
        let before = self.project.clone();
        if self.project.set_loop_region(self.project.loop_start_beat, next_len) {
            self.record_undo(
                "Resize Loop Region",
                before,
                FocusTarget::Global,
                FocusTarget::Global,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    /// Double (`double == true`) or halve (`double == false`) the Arrangement loop region length.
    pub fn scale_loop_region_length(&mut self, double: bool, cx: &mut Context<Self>) {
        let cur_len = self.project.loop_length_beats.max(Project::MIN_LOOP_LENGTH_BEATS);
        let next_len = if double {
            (cur_len * 2.0).min(16_384.0)
        } else {
            (cur_len * 0.5).max(Project::MIN_LOOP_LENGTH_BEATS)
        };
        let before = self.project.clone();
        if self.project.set_loop_region(self.project.loop_start_beat, next_len) {
            self.record_undo(
                "Resize Loop Region",
                before,
                FocusTarget::Global,
                FocusTarget::Global,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_loop_to_engine();
            self.notify_arrangement(cx);
        }
    }

    pub fn stop_and_rewind(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        self.transport.is_playing = false;
        self.transport.is_recording = false;
        self.transport.sample_position = 0;
        self.insert_marker_beat = 0.0;
        self.last_stop_sample = None;
        self.play_selection_stop_sample = None;
        self.time_selection = None;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::Stop);
            eng.send(EngineCommand::SeekSamples(0));
            eng.drain_retired();
        }
        self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
        self.meters = MeterSnapshot::default();
        self.wake_overlay();
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
    }

    pub fn seek_to_beat(&mut self, beat: f64, cx: &mut Context<Self>) {
        let clamped = beat.max(0.0);
        self.insert_marker_beat = clamped;
        self.last_stop_sample = None;
        let samples = beats_to_samples(
            clamped,
            self.transport.sample_rate.max(1) as f64,
            self.project.bpm,
        );
        self.seek_to_samples_internal(samples, true, cx);
    }

    pub fn seek_to_seconds(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let sr = self.transport.sample_rate.max(1) as f64;
        let samples = (seconds.max(0.0) * sr).round() as u64;
        self.insert_marker_beat = samples_to_beats(samples, sr, self.project.bpm);
        self.last_stop_sample = None;
        self.seek_to_samples_internal(samples, true, cx);
    }

    fn seek_to_samples_internal(
        &mut self,
        samples: u64,
        clear_stop_target: bool,
        cx: &mut Context<Self>,
    ) {
        let was_recording = self.recording.is_some();
        if was_recording {
            self.stop_recording(cx);
        }
        if clear_stop_target {
            self.play_selection_stop_sample = None;
        }
        self.transport.sample_position = samples;
        self.playhead_clock.snap_to(samples, Instant::now());
        self.playhead_samples = samples as f64;
        if let Some(ref mut eng) = self.engine {
            if clear_stop_target {
                eng.send(EngineCommand::SetStopAtSample(None));
            }
            eng.send(EngineCommand::SeekSamples(samples));
        }
        if was_recording && self.transport.is_playing {
            self.toggle_record(cx);
            return;
        }
        if self.transport.is_playing {
            self.wake_overlay_at_sample(samples, self.play_selection_stop_sample);
        } else {
            self.wake_overlay();
        }
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Begin inline editing of a transport bar readout (BPM, MM:SS.mmm, or Bar.Beat.16th).
    pub fn begin_edit_transport(
        &mut self,
        field: TransportEditField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = &self.editing_transport {
            if existing.field == field {
                existing.input.update(cx, |state, cx| {
                    state.focus(window, cx);
                });
                return;
            }
        }
        if self.editing_transport.is_some() {
            self.commit_edit_transport(window, cx);
        }
        if self.renaming_track.is_some() {
            self.commit_rename_track(window, cx);
        }
        self.open_routing_menu = None;

        let sr = self.transport.sample_rate.max(1) as f64;
        let initial_value = match field {
            TransportEditField::Bpm => format!("{:.1}", self.project.bpm),
            TransportEditField::TimePosition => format_mm_ss_mmm(self.playhead_samples / sr),
            TransportEditField::BarsPosition => {
                format_bars_beats(self.current_playhead_beat(), self.project.beats_per_bar)
            }
        };

        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_value(initial_value, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
        });

        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.commit_edit_transport(window, cx);
                }
                InputEvent::Change | InputEvent::Focus => {}
            },
        );

        self.editing_transport = Some(TransportEditState {
            field,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn commit_edit_transport_without_window(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.editing_transport.take() else {
            return;
        };
        let raw = state.input.read(cx).value().to_string();
        let trimmed = raw.trim();
        match state.field {
            TransportEditField::Bpm => {
                let numeric = trimmed
                    .strip_suffix("BPM")
                    .or_else(|| trimmed.strip_suffix("bpm"))
                    .unwrap_or(trimmed)
                    .trim();
                if let Ok(val) = numeric.parse::<f64>() {
                    if val.is_finite() {
                        self.set_bpm(val, cx);
                    }
                }
            }
            TransportEditField::TimePosition => {
                if let Some(secs) = parse_mm_ss_mmm(trimmed) {
                    self.seek_to_seconds(secs, cx);
                }
            }
            TransportEditField::BarsPosition => {
                if let Some(beats) = parse_bars_beats(trimmed, self.project.beats_per_bar) {
                    self.seek_to_beat(beats, cx);
                }
            }
        }
    }

    /// Commit the active inline transport edit (if any) and restore focus to the DAW workspace.
    pub fn commit_edit_transport(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_transport.is_none() {
            return;
        }
        self.commit_edit_transport_without_window(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Cancel the active inline transport edit without changing BPM or playhead position.
    pub fn cancel_edit_transport(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_transport.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Begin a press-and-drag playhead scrub gesture on the Arrangement or Clip Detail Time Ruler
    /// (snaps to the active Grid, with `Cmd`/`Ctrl` inverting snap on the fly).
    pub fn start_scrub(
        &mut self,
        panel: ActivePanel,
        clip_start_beat: f64,
        window_x: Pixels,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = panel;
        self.update_snap_bypass(modifiers);
        self.drag_state = Some(DragState::ScrubPlayhead {
            panel,
            clip_start_beat,
            last_window_x: window_x,
            snap: true,
            launch_playback: false,
        });
        self.scrub_to_window_x(panel, clip_start_beat, window_x, true, false, cx);
    }

    /// Click or press-and-drag in the Arrangement Scrub Area: silences playback while the
    /// mouse button is held so dragging never glitches audio, snaps to the Arrangement Grid
    /// (unless the snap-bypass modifier is held) without overwriting the Insert Marker, and
    /// launches playback cleanly on mouse release.
    pub fn start_scrub_area(
        &mut self,
        window_x: Pixels,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::Arrangement;
        self.update_snap_bypass(modifiers);
        if self.transport.is_playing {
            self.stop_playback(cx);
        }
        self.drag_state = Some(DragState::ScrubPlayhead {
            panel: ActivePanel::Arrangement,
            clip_start_beat: 0.0,
            last_window_x: window_x,
            snap: true,
            launch_playback: true,
        });
        self.scrub_to_window_x(ActivePanel::Arrangement, 0.0, window_x, true, true, cx);
    }

    /// Click or press-and-drag in the Clip Detail Scrub Area: silences playback while held,
    /// snaps to the Clip Detail grid, updates the Insert Marker to match the playhead, and
    /// launches playback cleanly on mouse release.
    pub fn start_clip_detail_scrub_area(
        &mut self,
        clip_start_beat: f64,
        window_x: Pixels,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::ClipDetail;
        self.update_snap_bypass(modifiers);
        self.time_selection = None;
        if self.transport.is_playing {
            self.stop_playback(cx);
        }
        self.drag_state = Some(DragState::ScrubPlayhead {
            panel: ActivePanel::ClipDetail,
            clip_start_beat,
            last_window_x: window_x,
            snap: true,
            launch_playback: true,
        });
        self.scrub_to_window_x(
            ActivePanel::ClipDetail,
            clip_start_beat,
            window_x,
            true,
            true,
            cx,
        );
    }

    fn scrub_to_window_x(
        &mut self,
        panel: ActivePanel,
        clip_start_beat: f64,
        window_x: Pixels,
        snap: bool,
        launch_playback: bool,
        cx: &mut Context<Self>,
    ) {
        let raw_beat = match panel {
            ActivePanel::Arrangement => {
                let lx = self.arrangement_view.local_x(window_x);
                if lx < 0.0 && self.arrangement_view.scroll_x > 0.0 {
                    let step = (-lx).clamp(6.0, 96.0);
                    self.arrangement_view.scroll_x =
                        (self.arrangement_view.scroll_x - step).max(0.0);
                } else {
                    let vw = self.arrangement_view.width();
                    if lx > vw {
                        let step = (lx - vw).clamp(6.0, 96.0);
                        self.arrangement_view.scroll_x += step;
                    }
                }
                self.arrangement_view.beat_at_local_x(lx)
            }
            ActivePanel::ClipDetail => {
                let lx = self.detail_view.local_x(window_x);
                if lx < 0.0 && self.detail_view.scroll_x > 0.0 {
                    let step = (-lx).clamp(6.0, 96.0);
                    self.detail_view.scroll_x = (self.detail_view.scroll_x - step).max(0.0);
                } else {
                    let vw = self.detail_view.width();
                    if lx > vw {
                        let step = (lx - vw).clamp(6.0, 96.0);
                        self.detail_view.scroll_x += step;
                    }
                }
                clip_start_beat + self.detail_view.beat_at_local_x(lx)
            }
        };
        let beat = if snap {
            let grid = match panel {
                ActivePanel::Arrangement => self.arrangement_snap_beats(),
                ActivePanel::ClipDetail => self.detail_snap_beats(),
            };
            Self::snap_beat(raw_beat, grid)
        } else {
            raw_beat.max(0.0)
        };
        if launch_playback {
            if panel == ActivePanel::ClipDetail {
                self.time_selection = None;
                self.insert_marker_beat = beat.max(0.0);
            }
            // Scrub Area: move playhead silently while dragging; playback launches cleanly on
            // mouse release (`handle_mouse_up`).
            let samples = beats_to_samples(
                beat.max(0.0),
                self.transport.sample_rate.max(1) as f64,
                self.project.bpm,
            );
            self.seek_to_samples_internal(samples, true, cx);
            if panel == ActivePanel::ClipDetail {
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
        } else {
            if panel == ActivePanel::ClipDetail {
                self.time_selection = None;
            }
            self.seek_to_beat(beat, cx);
        }
    }

    /// Keep auto-scrolling the viewport while the user holds the playhead scrub cursor
    /// outside the left or right edge of the timeline/window so scrubbing always reaches beat 0.
    fn schedule_scrub_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scrub_autoscroll_scheduled {
            return;
        }
        let Some(DragState::ScrubPlayhead {
            panel,
            last_window_x,
            ..
        }) = self.drag_state
        else {
            return;
        };
        let (lx, scroll_x, vw) = match panel {
            ActivePanel::Arrangement => (
                self.arrangement_view.local_x(last_window_x),
                self.arrangement_view.scroll_x,
                self.arrangement_view.width(),
            ),
            ActivePanel::ClipDetail => (
                self.detail_view.local_x(last_window_x),
                self.detail_view.scroll_x,
                self.detail_view.width(),
            ),
        };
        let needs_scroll = (lx < 0.0 && scroll_x > 0.0) || lx > vw;
        if !needs_scroll {
            return;
        }
        self.scrub_autoscroll_scheduled = true;
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |_window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.scrub_autoscroll_scheduled = false;
                if let Some(DragState::ScrubPlayhead {
                    panel: p,
                    clip_start_beat: csb,
                    last_window_x: lwx,
                    snap,
                    launch_playback,
                }) = this.drag_state
                {
                    this.scrub_to_window_x(p, csb, lwx, snap, launch_playback, cx);
                }
            });
        });
    }

    /// Current vertical scroll distance (in positive pixels) of the Arrangement tracks viewport.
    #[inline]
    pub fn arrangement_scroll_y(&self) -> f32 {
        self.arrangement_scroll_y_managed.max(0.0)
    }

    /// Begin a marquee selection drag in the Arrangement tracks panel.
    pub fn start_marquee_select_clips(
        &mut self,
        anchor_track_id: Option<TrackId>,
        pos: Point<Pixels>,
        additive: bool,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::Arrangement;
        self.loop_region_selected = false;
        if additive {
            self.drag_marquee_orig_clips = self.selected_clips.clone();
        } else {
            self.drag_marquee_orig_clips.clear();
        }
        let tracks_b = self.arrangement_tracks_bounds.get();
        let start_content_x =
            (self.arrangement_view.local_x(pos.x) + self.arrangement_view.scroll_x).max(0.0);
        let start_content_y =
            (f32::from(pos.y - tracks_b.origin.y) + self.arrangement_scroll_y()).max(0.0);
        self.last_drag_autoscroll = Instant::now();
        self.drag_state = Some(DragState::MarqueeSelectClips {
            start_content_x,
            start_content_y,
            start_window_x: pos.x,
            start_window_y: pos.y,
            current_window_x: pos.x,
            current_window_y: pos.y,
            anchor_track_id,
            additive,
            has_dragged: false,
        });
        self.notify_arrangement(cx);
    }

    /// Apply a horizontal clip drag update using content-space delta (including any auto-scroll).
    fn apply_move_clip(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        start_beat: f64,
        start_x: Pixels,
        start_scroll_x: f32,
        current_x: Pixels,
    ) -> bool {
        let dx = f32::from(current_x - start_x) + (self.arrangement_view.scroll_x - start_scroll_x);
        let snap = self.arrangement_snap_beats();
        let delta_beats = (dx / self.arrangement_view.px_per_beat.max(1.0)) as f64;
        let snapped_anchor = snap_to_grid(start_beat + delta_beats, snap).max(0.0);
        let beat_shift = snapped_anchor - start_beat;

        let mut updated = false;
        if self.drag_orig_clips.len() > 1 {
            // Clamp shift so the earliest selected clip never moves below beat 0.
            let min_orig = self
                .drag_orig_clips
                .iter()
                .map(|&(_, _, s)| s)
                .fold(f64::INFINITY, f64::min);
            let clamped_shift = if min_orig + beat_shift < 0.0 {
                -min_orig
            } else {
                beat_shift
            };
            for &(tid, cid, orig_s) in &self.drag_orig_clips {
                if self
                    .project
                    .move_clip(tid, cid, (orig_s + clamped_shift).max(0.0))
                {
                    updated = true;
                }
            }
        } else if self.project.move_clip(track_id, clip_id, snapped_anchor) {
            updated = true;
        }
        if updated {
            let keys: Vec<(TrackId, ClipId)> = if self.drag_orig_clips.is_empty() {
                vec![(track_id, clip_id)]
            } else {
                self.drag_orig_clips
                    .iter()
                    .map(|&(tid, cid, _)| (tid, cid))
                    .collect()
            };
            if let Some((label, before, focus)) = self.pending_drag_undo.take() {
                self.carry_clip_automation(&before, &keys);
                self.pending_drag_undo = Some((label, before, focus));
            }
            self.sync_time_selection_to_selected_clips_silent();
        }
        updated
    }

    /// Ordered list of user tracks spanned by `sel` (single track for point/lane selections,
    /// or every track between `sel.track_id` and `sel.end_track_id` inclusive for marquee ranges).
    pub fn time_selection_track_ids(&self, sel: &TimeSelection) -> Vec<TrackId> {
        if sel.track_id == sel.end_track_id || sel.lane.is_some() {
            return vec![sel.track_id];
        }
        let i0 = self
            .project
            .tracks
            .iter()
            .position(|t| t.id == sel.track_id);
        let i1 = self
            .project
            .tracks
            .iter()
            .position(|t| t.id == sel.end_track_id);
        match (i0, i1) {
            (Some(a), Some(b)) => {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                self.project.tracks[lo..=hi].iter().map(|t| t.id).collect()
            }
            _ => vec![sel.track_id],
        }
    }

    /// True if `track_id`'s clip row is covered by `sel`.
    pub fn time_selection_includes_track(&self, sel: &TimeSelection, track_id: TrackId) -> bool {
        if sel.lane.is_some() {
            return false;
        }
        if sel.track_id == sel.end_track_id {
            return sel.track_id == track_id;
        }
        let i0 = self
            .project
            .tracks
            .iter()
            .position(|t| t.id == sel.track_id);
        let i1 = self
            .project
            .tracks
            .iter()
            .position(|t| t.id == sel.end_track_id);
        let it = self.project.tracks.iter().position(|t| t.id == track_id);
        match (i0, i1, it) {
            (Some(a), Some(b), Some(t)) => {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                t >= lo && t <= hi
            }
            _ => sel.track_id == track_id,
        }
    }

    /// Hit-test all arrangement clips against the active marquee rectangle in content space,
    /// and record the grid-snapped `[start, end]` time frame across the spanned tracks.
    fn apply_marquee_select_clips(
        &mut self,
        start_content_x: f32,
        start_content_y: f32,
        current_window_x: Pixels,
        current_window_y: Pixels,
        additive: bool,
    ) {
        let tracks_b = self.arrangement_tracks_bounds.get();
        let ppb = self.arrangement_view.px_per_beat.max(1.0);
        let scroll_x = self.arrangement_view.scroll_x;
        let scroll_y = self.arrangement_scroll_y();
        let cur_cx = (self.arrangement_view.local_x(current_window_x) + scroll_x).max(0.0);
        let cur_cy = (f32::from(current_window_y - tracks_b.origin.y) + scroll_y).max(0.0);

        let raw_start = (start_content_x / ppb).max(0.0) as f64;
        let raw_cur = (cur_cx / ppb).max(0.0) as f64;
        let snap = self.arrangement_snap_beats();
        let snapped_start = Self::snap_beat(raw_start, snap);
        let snapped_cur = Self::snap_beat(raw_cur, snap);
        let sel_min = snapped_start.min(snapped_cur);
        let sel_max = snapped_start.max(snapped_cur);
        let has_time_frame = sel_max - sel_min > 1e-4;

        let (beat_min, beat_max) = if has_time_frame {
            (sel_min, sel_max)
        } else {
            (raw_start.min(raw_cur), raw_start.max(raw_cur))
        };
        let y_min = start_content_y.min(cur_cy);
        let y_max = start_content_y.max(cur_cy);

        self.selected_clips = if additive {
            self.drag_marquee_orig_clips.clone()
        } else {
            BTreeSet::new()
        };

        let mut first_spanned_track: Option<TrackId> = None;
        let mut last_spanned_track: Option<TrackId> = None;
        let mut next_top = 0.0f32;
        for track in &self.project.tracks {
            let row_top = next_top;
            let row_bot = row_top + track_main_height(track);
            next_top += track_total_height(track);
            if row_bot <= y_min || row_top >= y_max {
                continue;
            }
            if first_spanned_track.is_none() {
                first_spanned_track = Some(track.id);
            }
            last_spanned_track = Some(track.id);
            for clip in &track.clips {
                let clip_end = clip.start_beat + clip.length_beats;
                if clip_end > beat_min && clip.start_beat < beat_max {
                    self.selected_clips.insert((track.id, clip.id));
                    self.track_selection_active = false;
                }
            }
        }

        if let Some(cur_sel) = self.project.selected_clip {
            if !self.selected_clips.contains(&cur_sel) {
                self.project.selected_clip = self.selected_clips.iter().next().copied();
            }
        } else {
            self.project.selected_clip = self.selected_clips.iter().next().copied();
        }
        if let Some((tid, _)) = self.project.selected_clip {
            self.project.selected_track = tid;
        } else if let Some(tid) = first_spanned_track {
            self.project.selected_track = tid;
        }
        if let (Some(t0), Some(t1)) = (first_spanned_track, last_spanned_track) {
            if has_time_frame {
                self.time_selection = Some(TimeSelection::range(t0, t1, snapped_start, snapped_cur));
                self.insert_marker_beat = sel_min;
            } else {
                self.time_selection = None;
            }
        } else {
            self.time_selection = None;
        }
        self.selected_note_indices.clear();
    }

    /// Auto-scroll the Arrangement viewport while dragging clips or making a marquee selection
    /// near/past the edges of the tracks viewport, accelerating as the cursor crosses further past.
    fn schedule_arrangement_drag_autoscroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag_autoscroll_scheduled {
            return;
        }
        let (cur_x, cur_y, allow_vertical) = match self.drag_state {
            Some(DragState::MoveClip {
                current_x,
                has_dragged: true,
                ..
            }) => (current_x, px(0.0), false),
            Some(DragState::MarqueeSelectClips {
                current_window_x,
                current_window_y,
                has_dragged: true,
                ..
            }) => (current_window_x, current_window_y, true),
            _ => return,
        };

        let view_w = self.arrangement_view.width();
        let lx = self.arrangement_view.local_x(cur_x);
        let vx = edge_autoscroll_velocity(lx, 0.0, view_w, 32.0);
        let needs_x = (vx < 0.0 && self.arrangement_view.scroll_x > 0.0) || vx > 0.0;

        let tracks_b = self.arrangement_tracks_bounds.get();
        let view_h = f32::from(tracks_b.size.height);
        let content_h = arrangement_natural_content_height(&self.project);
        let max_scroll_y = (content_h - view_h).max(0.0);
        let cur_scroll_y = self.arrangement_scroll_y();
        let vy = if allow_vertical && view_h > 1.0 && max_scroll_y > 0.0 {
            let ly = f32::from(cur_y - tracks_b.origin.y);
            edge_autoscroll_velocity(ly, 0.0, view_h, 28.0)
        } else {
            0.0
        };
        let needs_y = (vy < 0.0 && cur_scroll_y > 0.0) || (vy > 0.0 && cur_scroll_y < max_scroll_y);

        if !(needs_x || needs_y) {
            self.last_drag_autoscroll = Instant::now();
            return;
        }

        self.drag_autoscroll_scheduled = true;
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |_window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.drag_autoscroll_scheduled = false;
                this.tick_arrangement_drag_autoscroll(cx);
            });
        });
    }

    fn tick_arrangement_drag_autoscroll(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_drag_autoscroll)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.05);
        self.last_drag_autoscroll = now;

        let Some(drag) = self.drag_state else {
            return;
        };

        match drag {
            DragState::MoveClip {
                track_id,
                clip_id,
                start_beat,
                start_x,
                start_scroll_x,
                current_x,
                has_dragged: true,
            } => {
                let view_w = self.arrangement_view.width();
                let lx = self.arrangement_view.local_x(current_x);
                let vx = edge_autoscroll_velocity(lx, 0.0, view_w, 32.0);
                let old_sx = self.arrangement_view.scroll_x;
                let new_sx = (old_sx + vx * dt).max(0.0);
                if (new_sx - old_sx).abs() > 1e-3 {
                    self.arrangement_view.scroll_x = new_sx;
                    self.apply_move_clip(
                        track_id,
                        clip_id,
                        start_beat,
                        start_x,
                        start_scroll_x,
                        current_x,
                    );
                    self.notify_arrangement(cx);
                }
            }
            DragState::MarqueeSelectClips {
                start_content_x,
                start_content_y,
                current_window_x,
                current_window_y,
                additive,
                has_dragged: true,
                ..
            } => {
                let view_w = self.arrangement_view.width();
                let lx = self.arrangement_view.local_x(current_window_x);
                let vx = edge_autoscroll_velocity(lx, 0.0, view_w, 32.0);
                let old_sx = self.arrangement_view.scroll_x;
                let new_sx = (old_sx + vx * dt).max(0.0);

                let tracks_b = self.arrangement_tracks_bounds.get();
                let view_h = f32::from(tracks_b.size.height);
                let content_h = arrangement_natural_content_height(&self.project);
                let max_scroll_y = (content_h - view_h).max(0.0);
                let old_sy = self.arrangement_scroll_y();
                let vy = if view_h > 1.0 && max_scroll_y > 0.0 {
                    let ly = f32::from(current_window_y - tracks_b.origin.y);
                    edge_autoscroll_velocity(ly, 0.0, view_h, 28.0)
                } else {
                    0.0
                };
                let new_sy = (old_sy + vy * dt).clamp(0.0, max_scroll_y);

                let sx_changed = (new_sx - old_sx).abs() > 1e-3;
                let sy_changed = (new_sy - old_sy).abs() > 1e-3;
                if sx_changed || sy_changed {
                    self.arrangement_view.scroll_x = new_sx;
                    if sy_changed {
                        self.arrangement_scroll_y_managed = new_sy;
                    }
                    self.apply_marquee_select_clips(
                        start_content_x,
                        start_content_y,
                        current_window_x,
                        current_window_y,
                        additive,
                    );
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
            }
            _ => {}
        }
    }

    /// Auto-scroll the Clip Detail panel horizontally to follow the playhead
    /// during playback whenever the selected clip is wider than the viewport.
    fn follow_clip_detail_playhead(&mut self) -> bool {
        if !self.transport.is_playing {
            return false;
        }
        if matches!(
            self.drag_state,
            Some(DragState::PanViewport {
                panel: ActivePanel::ClipDetail,
                ..
            })
        ) {
            return false;
        }
        let Some((tid, cid)) = self.project.selected_clip else {
            return false;
        };
        let Some(clip) = self.project.clip(tid, cid) else {
            return false;
        };
        let current_beat = self.current_playhead_beat();
        if current_beat >= clip.start_beat && current_beat <= clip.start_beat + clip.length_beats {
            let rel_beat = current_beat - clip.start_beat;
            let px_per_beat = self.detail_view.px_per_beat;
            let loop_beats = clip.loop_length_beats.max(1e-4);
            let in_loop = if clip.length_beats > loop_beats + 1e-4 {
                rel_beat % loop_beats
            } else {
                rel_beat
            };
            let (content_x, total_content_w) = match &clip.kind {
                ClipKind::Audio(audio) => {
                    let bpm = self.project.bpm.max(1.0);
                    let region_start = audio.region_start_beat(bpm);
                    let buf_dur_beats = audio
                        .timeline_end_beat(bpm)
                        .max(region_start + loop_beats);
                    let buf_beat = (region_start + in_loop).clamp(0.0, buf_dur_beats);
                    (
                        (buf_beat as f32) * px_per_beat,
                        (buf_dur_beats as f32) * px_per_beat,
                    )
                }
                ClipKind::Midi(midi) => {
                    let region_start = midi.offset_beats.max(0.0);
                    let content_beat = region_start + in_loop;
                    let total_beats = (region_start + loop_beats).max(clip.length_beats);
                    (
                        (content_beat as f32) * px_per_beat,
                        (total_beats as f32) * px_per_beat,
                    )
                }
            };
            self.detail_view.follow_x(content_x, total_content_w)
        } else {
            false
        }
    }

    fn detail_needs_follow_playhead(&self) -> bool {
        if !self.transport.is_playing {
            return false;
        }
        if matches!(
            self.drag_state,
            Some(DragState::PanViewport {
                panel: ActivePanel::ClipDetail,
                ..
            })
        ) {
            return false;
        }
        let Some((tid, cid)) = self.project.selected_clip else {
            return false;
        };
        let Some(clip) = self.project.clip(tid, cid) else {
            return false;
        };
        let view_w = self.detail_view.width();
        if view_w <= 1.0 {
            return false;
        }
        let ppb = self.detail_view.px_per_beat;
        let total_w = match &clip.kind {
            ClipKind::Audio(audio) => {
                let bpm = self.project.bpm.max(1.0);
                let total_beats = audio
                    .timeline_end_beat(bpm)
                    .max(audio.region_start_beat(bpm) + clip.loop_length_beats);
                (total_beats as f32) * ppb
            }
            ClipKind::Midi(midi) => {
                let total_beats =
                    (midi.offset_beats.max(0.0) + clip.loop_length_beats).max(clip.length_beats);
                (total_beats as f32) * ppb
            }
        };
        total_w > view_w + 1.0
    }

    pub fn set_bpm(&mut self, bpm: f64, cx: &mut Context<Self>) {
        let clamped = bpm.clamp(30.0, 300.0);
        if (self.project.bpm - clamped).abs() < 1e-6 {
            return;
        }
        let record = self.pending_drag_undo.is_none();
        let before = if record {
            Some(self.project.clone())
        } else {
            None
        };
        self.project.bpm = clamped;
        self.transport.bpm = clamped;
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::SetBpm(clamped));
        }
        let debounce = if self.pending_drag_undo.is_some() {
            Duration::from_millis(150)
        } else {
            Duration::ZERO
        };
        self.schedule_all_audio_clip_renders_with_debounce(true, debounce);
        if let Some(before) = before {
            self.record_undo(
                "Change BPM",
                before,
                FocusTarget::Global,
                FocusTarget::Global,
                HashMap::new(),
                HashMap::new(),
            );
        }
        self.notify_transport(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Keep `detail_view.max_px_per_beat` matched to the currently selected clip kind:
    /// Audio clips support deep sample-level zoom; MIDI piano roll stays bounded for grid clarity.
    pub fn sync_detail_zoom_limits(&mut self) {
        let is_audio = self
            .project
            .selected_clip
            .and_then(|(tid, cid)| self.project.clip(tid, cid))
            .is_some_and(|c| matches!(c.kind, ClipKind::Audio(_)));
        let max_ppb = if is_audio {
            AUDIO_DETAIL_MAX_PX_PER_BEAT
        } else {
            MIDI_DETAIL_MAX_PX_PER_BEAT
        };
        self.detail_view.max_px_per_beat = max_ppb;
        if self.detail_view.px_per_beat > max_ppb {
            self.detail_view.px_per_beat = max_ppb;
        }
    }

    /// Scroll the Clip Detail viewport to frame a newly selected clip (for audio clips,
    /// ensure the active cropped region is in view rather than resetting to beat 0).
    fn focus_detail_on_selected_clip(&mut self, track_id: TrackId, clip_id: ClipId) {
        self.sync_detail_zoom_limits();
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            self.detail_view.scroll_x = 0.0;
            return;
        };
        match &clip.kind {
            ClipKind::Audio(audio) => {
                let bpm = self.project.bpm.max(1.0);
                let region_start = audio.region_start_beat(bpm);
                let buf_dur_beats = audio
                    .timeline_end_beat(bpm)
                    .max(region_start + clip.loop_length_beats);
                let ppb = self.detail_view.px_per_beat.max(1.0);
                let total_w = (buf_dur_beats as f32) * ppb;
                let view_w = self.detail_view.width();
                if total_w <= view_w {
                    self.detail_view.scroll_x = 0.0;
                } else {
                    let target = ((region_start as f32) * ppb - 32.0).max(0.0);
                    self.detail_view.scroll_x = target.min((total_w - view_w).max(0.0));
                }
            }
            ClipKind::Midi(midi) => {
                let region_start = midi.offset_beats.max(0.0);
                let ppb = self.detail_view.px_per_beat.max(1.0);
                self.detail_view.scroll_x = if region_start > 0.0 {
                    ((region_start as f32) * ppb - 32.0).max(0.0)
                } else {
                    0.0
                };
                self.center_piano_roll_on_clip(track_id, clip_id);
            }
        }
    }

    /// Begin dragging an audio or MIDI clip's active Clip Region start marker, end marker, or brace.
    pub fn start_drag_clip_region(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        mode: u8, // 0 = start marker, 1 = end marker, 2 = slide whole region
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::ClipDetail;
        let bpm = self.project.bpm.max(1.0);
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let (orig_start, orig_end, region_dur) = match &clip.kind {
            ClipKind::Audio(audio) => {
                let start = audio.region_start_secs(bpm);
                let loop_secs = clip.loop_length_beats.max(0.01) * 60.0 / bpm;
                let buf_dur = audio.timeline_duration_secs(bpm).max(start + loop_secs);
                if buf_dur <= 0.0 {
                    return;
                }
                let start = start.clamp(0.0, buf_dur);
                let dur = loop_secs.clamp(0.0, (buf_dur - start).max(0.0));
                let end = (start + dur).clamp(start, buf_dur);
                (start, end, dur)
            }
            ClipKind::Midi(midi) => {
                let start = midi.offset_beats.max(0.0);
                let dur = clip.loop_length_beats.max(0.0625);
                (start, start + dur, dur)
            }
        };
        let sync_clip_length = (clip.length_beats - clip.loop_length_beats).abs() < 1e-2;
        let start_beat = clip.start_beat;

        let label = match mode {
            0 => "Edit Clip Region Start",
            1 => "Edit Clip Region End",
            _ => "Move Clip Region",
        };
        self.begin_drag_undo(
            label,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat,
            },
        );
        self.drag_state = Some(match mode {
            0 => DragState::DragClipRegionStart {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            },
            1 => DragState::DragClipRegionEnd {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            },
            _ => DragState::DragClipRegionSlide {
                track_id,
                clip_id,
                orig_start,
                region_dur,
                sync_clip_length,
                start_x,
            },
        });
        self.notify_clip_detail(cx);
    }

    pub fn zoom_panel_selection(
        &mut self,
        panel: ActivePanel,
        factor: f32,
        cx: &mut Context<Self>,
    ) {
        if panel == ActivePanel::ClipDetail {
            self.sync_detail_zoom_limits();
        }
        let anchor_beat = self.selection_anchor_beat(panel);
        let changed = self
            .viewport_mut(panel)
            .zoom_around_beat(factor, anchor_beat);
        if changed {
            match panel {
                ActivePanel::Arrangement => self.notify_arrangement(cx),
                ActivePanel::ClipDetail => self.notify_clip_detail(cx),
            }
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
                    if let (ClipKind::Midi(midi), Some(&idx)) =
                        (&clip.kind, self.selected_note_indices.iter().next())
                    {
                        if let Some(note) = midi.notes.get(idx) {
                            return Some((note.start_beat + note.duration_beats * 0.5) as f32);
                        }
                    }
                    let region_start = match &clip.kind {
                        ClipKind::Audio(audio) => audio.region_start_beat(bpm),
                        ClipKind::Midi(midi) => midi.offset_beats.max(0.0),
                    };
                    if playhead_beat >= clip.start_beat
                        && playhead_beat <= clip.start_beat + clip.length_beats
                    {
                        let rel = playhead_beat - clip.start_beat;
                        let loop_b = clip.loop_length_beats.max(1e-4);
                        let in_loop = if clip.length_beats > loop_b + 1e-4 {
                            rel % loop_b
                        } else {
                            rel
                        };
                        Some((region_start + in_loop) as f32)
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

    pub fn handle_viewport_scroll(
        &mut self,
        panel: ActivePanel,
        ev: &ScrollEvent,
        cx: &mut Context<Self>,
    ) {
        if panel == ActivePanel::ClipDetail {
            self.sync_detail_zoom_limits();
        }
        match self.viewport_mut(panel).handle_scroll(ev) {
            ScrollResult::Zoomed => {
                cx.stop_propagation();
                self.active_panel = panel;
                match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                }
            }
            ScrollResult::Scrolled => {
                cx.stop_propagation();
                match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                }
            }
            ScrollResult::Ignored => {
                let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                if dy.abs() > 0.01 {
                    let changed = match panel {
                        ActivePanel::Arrangement => {
                            self.set_arrangement_scroll_y(self.arrangement_scroll_y_managed - dy)
                        }
                        ActivePanel::ClipDetail => {
                            self.set_piano_roll_scroll_y(self.piano_roll_scroll_y - dy)
                        }
                    };
                    if changed {
                        cx.stop_propagation();
                        match panel {
                            ActivePanel::Arrangement => self.notify_arrangement(cx),
                            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                        }
                    }
                }
            }
        }
    }

    pub fn start_pan(
        &mut self,
        panel: ActivePanel,
        pos: Point<Pixels>,
        vertical: bool,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = panel;
        let mut pan = match panel {
            ActivePanel::Arrangement => self.arrangement_view.begin_pan(pos, vertical),
            ActivePanel::ClipDetail => self.detail_view.begin_pan(pos, vertical),
        };
        if vertical {
            pan.orig_scroll_y = match panel {
                ActivePanel::Arrangement => self.arrangement_scroll_y_managed,
                ActivePanel::ClipDetail => self.piano_roll_scroll_y,
            };
        }
        self.drag_state = Some(DragState::PanViewport { panel, pan });
        match panel {
            ActivePanel::Arrangement => self.notify_arrangement(cx),
            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
        }
    }

    /// Effective Arrangement grid division (beats) at the current zoom level.
    pub fn arrangement_grid_step(&self) -> f64 {
        self.arrangement_grid.step_beats(
            self.arrangement_view.px_per_beat,
            self.project.beats_per_bar,
        )
    }

    /// Arrangement snap step in beats (`0.0` when snapping is off or inverted by the modifier).
    pub fn arrangement_snap_beats(&self) -> f64 {
        self.arrangement_grid.snap_beats(
            self.arrangement_view.px_per_beat,
            self.project.beats_per_bar,
            self.snap_bypass,
        )
    }

    /// Effective Clip Detail grid division (beats) at the current zoom level.
    pub fn detail_grid_step(&self) -> f64 {
        self.detail_grid
            .step_beats(self.detail_view.px_per_beat, self.project.beats_per_bar)
    }

    /// Clip Detail snap step in beats (`0.0` when snapping is off or inverted by the modifier).
    pub fn detail_snap_beats(&self) -> f64 {
        self.detail_grid.snap_beats(
            self.detail_view.px_per_beat,
            self.project.beats_per_bar,
            self.snap_bypass,
        )
    }

    pub fn set_arrangement_grid(&mut self, grid: GridSettings, cx: &mut Context<Self>) {
        if self.arrangement_grid != grid {
            self.arrangement_grid = grid;
            self.notify_arrangement(cx);
        }
    }

    pub fn set_detail_grid(&mut self, grid: GridSettings, cx: &mut Context<Self>) {
        if self.detail_grid != grid {
            self.detail_grid = grid;
            self.notify_clip_detail(cx);
        }
    }

    /// Track the snap-inversion modifier (no re-render: it only affects the next edit).
    #[inline]
    pub fn update_snap_bypass(&mut self, modifiers: &Modifiers) {
        self.snap_bypass = is_primary_mod(modifiers);
    }

    fn active_grid_mut(&mut self) -> &mut GridSettings {
        match self.active_panel {
            ActivePanel::Arrangement => &mut self.arrangement_grid,
            ActivePanel::ClipDetail => &mut self.detail_grid,
        }
    }

    /// Toggle Snap to Grid in the active panel.
    pub fn toggle_snap_to_grid(&mut self, cx: &mut Context<Self>) {
        let grid = self.active_grid_mut();
        grid.snap = !grid.snap;
        self.notify_active_panel(cx);
    }

    /// Narrow the active panel's grid.
    pub fn narrow_grid(&mut self, cx: &mut Context<Self>) {
        let grid = self.active_grid_mut();
        *grid = grid.narrower();
        self.notify_active_panel(cx);
    }

    /// Widen the active panel's grid.
    pub fn widen_grid(&mut self, cx: &mut Context<Self>) {
        let grid = self.active_grid_mut();
        *grid = grid.wider();
        self.notify_active_panel(cx);
    }

    pub fn toggle_piano_roll_draw_mode(&mut self, cx: &mut Context<Self>) {
        self.piano_roll_draw_mode = !self.piano_roll_draw_mode;
        self.notify_clip_detail(cx);
    }

    pub fn toggle_velocity_lane(&mut self, cx: &mut Context<Self>) {
        self.show_velocity_lane = !self.show_velocity_lane;
        self.hovered_midi_lane_note = None;
        self.notify_clip_detail(cx);
    }

    pub fn toggle_probability_lane(&mut self, cx: &mut Context<Self>) {
        self.show_probability_lane = !self.show_probability_lane;
        self.hovered_midi_lane_note = None;
        self.notify_clip_detail(cx);
    }

    pub fn midi_lane_bounds(&self, lane: MidiLaneKind) -> Bounds<Pixels> {
        match lane {
            MidiLaneKind::Velocity => self.velocity_lane_bounds.get(),
            MidiLaneKind::Probability => self.probability_lane_bounds.get(),
        }
    }

    /// Map a window Y coordinate to normalized `[0.0, 1.0]` inside the given MIDI lane
    /// (top pad = `1.0`, bottom pad = `0.0`).
    pub fn midi_lane_norm_at_y(&self, lane: MidiLaneKind, window_y: Pixels) -> f32 {
        const TOP_PAD: f32 = 8.0;
        const BOT_PAD: f32 = 6.0;
        let b = self.midi_lane_bounds(lane);
        let h = f32::from(b.size.height);
        let usable = (h - TOP_PAD - BOT_PAD).max(1.0);
        let ly = f32::from(window_y - b.origin.y);
        (1.0 - (ly - TOP_PAD) / usable).clamp(0.0, 1.0)
    }

    pub fn snapshot_all_notes_for_drag(&mut self, track_id: TrackId, clip_id: ClipId) {
        self.drag_orig_notes.clear();
        if let Some(clip) = self.project.clip(track_id, clip_id) {
            if let ClipKind::Midi(midi) = &clip.kind {
                self.drag_orig_notes
                    .extend(midi.notes.iter().enumerate().map(|(i, &n)| (i, n)));
            }
        }
    }

    pub fn start_edit_midi_lane_marker(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        note_idx: usize,
        window_y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(orig_note) = self.project.clip(track_id, clip_id).and_then(|c| {
            if let ClipKind::Midi(m) = &c.kind {
                m.notes.get(note_idx).copied()
            } else {
                None
            }
        }) else {
            return;
        };

        if !self.selected_note_indices.contains(&note_idx) {
            self.selected_note_indices.clear();
            self.selected_note_indices.insert(note_idx);
        }
        self.time_selection = None;
        self.snapshot_selected_notes_for_drag(track_id, clip_id);

        let sel_indices: Vec<usize> = self.selected_note_indices.iter().copied().collect();
        let label = match lane {
            MidiLaneKind::Velocity => {
                if sel_indices.len() > 1 {
                    "Edit MIDI Velocities"
                } else {
                    "Edit MIDI Velocity"
                }
            }
            MidiLaneKind::Probability => {
                if sel_indices.len() > 1 {
                    "Edit MIDI Probabilities"
                } else {
                    "Edit MIDI Probability"
                }
            }
        };
        self.begin_drag_undo(
            label,
            FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch: orig_note.pitch,
                start_beat: orig_note.start_beat,
                note_indices: sel_indices,
            },
        );

        let b = self.midi_lane_bounds(lane);
        let lane_height = (f32::from(b.size.height) - 14.0).max(24.0);
        let orig_norm = match lane {
            MidiLaneKind::Velocity => (orig_note.velocity.clamp(1, 127) as f32) / 127.0,
            MidiLaneKind::Probability => orig_note.probability.clamp(0.0, 1.0),
        };
        self.drag_state = Some(DragState::EditMidiLaneMarker {
            track_id,
            clip_id,
            lane,
            note_idx,
            start_y: window_y,
            lane_height,
            orig_norm,
            current_norm: orig_norm,
        });
        self.notify_clip_detail(cx);
    }

    pub fn start_draw_midi_lane(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        position: Point<Pixels>,
        ramp: bool,
        cx: &mut Context<Self>,
    ) {
        self.time_selection = None;
        self.snapshot_all_notes_for_drag(track_id, clip_id);
        let label = match (lane, ramp) {
            (MidiLaneKind::Velocity, true) => "Ramp MIDI Velocities",
            (MidiLaneKind::Velocity, false) => "Draw MIDI Velocities",
            (MidiLaneKind::Probability, true) => "Ramp MIDI Probabilities",
            (MidiLaneKind::Probability, false) => "Draw MIDI Probabilities",
        };
        self.begin_drag_undo(
            label,
            FocusTarget::Clip {
                track_id,
                clip_id,
                start_beat: 0.0,
            },
        );
        self.drag_state = Some(DragState::DrawMidiLane {
            track_id,
            clip_id,
            lane,
            start_x: position.x,
            start_y: position.y,
            prev_x: position.x,
            current_x: position.x,
            current_y: position.y,
            ramp,
        });
        if !ramp {
            let norm = self.midi_lane_norm_at_y(lane, position.y);
            self.paint_midi_lane_span(track_id, clip_id, lane, position.x, position.x, norm);
        }
        self.notify_clip_detail(cx);
    }

    pub fn start_adjust_midi_lane_random_amount(
        &mut self,
        lane: MidiLaneKind,
        position: Point<Pixels>,
    ) {
        self.drag_state = Some(DragState::AdjustMidiLaneRandomAmount {
            lane,
            start_x: position.x,
            start_y: position.y,
            orig_vel_amount: self.velocity_randomize_amount,
            orig_prob_amount: self.probability_randomize_amount,
        });
    }

    /// Freehand paint: set all targeted notes whose start X lies within `[x_a, x_b]` (with ±6px tolerance)
    /// to the normalized value `norm`.
    fn paint_midi_lane_span(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        x_a: Pixels,
        x_b: Pixels,
        norm: f32,
    ) -> bool {
        let b = self.midi_lane_bounds(lane);
        let ox = f32::from(b.origin.x);
        let lo_x = f32::from(x_a).min(f32::from(x_b)) - ox - 6.0;
        let hi_x = f32::from(x_a).max(f32::from(x_b)) - ox + 6.0;
        let px_per_beat = self.detail_view.px_per_beat.max(1.0);
        let scroll_x = self.detail_view.scroll_x;
        let has_sel = !self.selected_note_indices.is_empty();

        let targets: Vec<usize> = self
            .drag_orig_notes
            .iter()
            .filter_map(|&(idx, note)| {
                if has_sel && !self.selected_note_indices.contains(&idx) {
                    return None;
                }
                let nx = (note.start_beat as f32) * px_per_beat - scroll_x;
                (nx >= lo_x && nx <= hi_x).then_some(idx)
            })
            .collect();

        let mut changed = false;
        for idx in targets {
            let did = match lane {
                MidiLaneKind::Velocity => {
                    let v = (norm * 126.0).round() as u8 + 1;
                    self.project.set_midi_note_velocity(track_id, clip_id, idx, v)
                }
                MidiLaneKind::Probability => {
                    let p = (norm * 100.0).round() / 100.0;
                    self.project
                        .set_midi_note_probability(track_id, clip_id, idx, p)
                }
            };
            changed |= did;
        }
        changed
    }

    /// Linear ramp: restore notes outside `[start_x, current_x]` from `drag_orig_notes` and
    /// linearly interpolate targeted notes inside `[start_x, current_x]`.
    fn apply_midi_lane_ramp(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        start_x: Pixels,
        start_norm: f32,
        end_x: Pixels,
        end_norm: f32,
    ) -> bool {
        let b = self.midi_lane_bounds(lane);
        let ox = f32::from(b.origin.x);
        let x0 = f32::from(start_x) - ox;
        let x1 = f32::from(end_x) - ox;
        let lo_x = x0.min(x1) - 4.0;
        let hi_x = x0.max(x1) + 4.0;
        let span = x1 - x0;
        let px_per_beat = self.detail_view.px_per_beat.max(1.0);
        let scroll_x = self.detail_view.scroll_x;
        let has_sel = !self.selected_note_indices.is_empty();

        let mut changed = false;
        for &(idx, orig_note) in &self.drag_orig_notes {
            if has_sel && !self.selected_note_indices.contains(&idx) {
                continue;
            }
            let nx = (orig_note.start_beat as f32) * px_per_beat - scroll_x;
            let did = if nx >= lo_x && nx <= hi_x {
                let t = if span.abs() < 1.0 {
                    1.0
                } else {
                    ((nx - x0) / span).clamp(0.0, 1.0)
                };
                let norm = (start_norm + (end_norm - start_norm) * t).clamp(0.0, 1.0);
                match lane {
                    MidiLaneKind::Velocity => {
                        let v = (norm * 126.0).round() as u8 + 1;
                        self.project.set_midi_note_velocity(track_id, clip_id, idx, v)
                    }
                    MidiLaneKind::Probability => {
                        let p = (norm * 100.0).round() / 100.0;
                        self.project
                            .set_midi_note_probability(track_id, clip_id, idx, p)
                    }
                }
            } else {
                match lane {
                    MidiLaneKind::Velocity => self.project.set_midi_note_velocity(
                        track_id,
                        clip_id,
                        idx,
                        orig_note.velocity,
                    ),
                    MidiLaneKind::Probability => self.project.set_midi_note_probability(
                        track_id,
                        clip_id,
                        idx,
                        orig_note.probability,
                    ),
                }
            };
            changed |= did;
        }
        changed
    }

    /// Randomize velocity or probability for selected notes (or all notes in the clip if none selected)
    /// within `±amount` of each note's current value.
    pub fn randomize_midi_lane(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        cx: &mut Context<Self>,
    ) {
        let note_count = match self.project.clip(track_id, clip_id) {
            Some(c) => match &c.kind {
                ClipKind::Midi(m) => m.notes.len(),
                _ => return,
            },
            None => return,
        };
        if note_count == 0 {
            return;
        }
        let targets: Vec<usize> = if !self.selected_note_indices.is_empty() {
            self.selected_note_indices
                .iter()
                .copied()
                .filter(|&i| i < note_count)
                .collect()
        } else {
            (0..note_count).collect()
        };
        if targets.is_empty() {
            return;
        }

        let before = self.project.clone();
        let vel_amt = self.velocity_randomize_amount as i32;
        let prob_amt = self.probability_randomize_amount;
        let mut changed = false;

        for &idx in &targets {
            // SplitMix64 step -> [-1.0, 1.0]
            self.midi_randomize_seed = self.midi_randomize_seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.midi_randomize_seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let u = ((z >> 40) as f32) * (2.0 / 16_777_216.0) - 1.0;

            let orig = self.project.clip(track_id, clip_id).and_then(|c| {
                if let ClipKind::Midi(m) = &c.kind {
                    m.notes.get(idx).copied()
                } else {
                    None
                }
            });
            let Some(note) = orig else { continue };
            match lane {
                MidiLaneKind::Velocity => {
                    let delta = (u * (vel_amt as f32)).round() as i32;
                    let next_v = (note.velocity as i32 + delta).clamp(1, 127) as u8;
                    changed |= self
                        .project
                        .set_midi_note_velocity(track_id, clip_id, idx, next_v);
                }
                MidiLaneKind::Probability => {
                    let next_p = ((note.probability + u * prob_amt).clamp(0.0, 1.0) * 100.0).round()
                        / 100.0;
                    changed |= self
                        .project
                        .set_midi_note_probability(track_id, clip_id, idx, next_p);
                }
            }
        }

        if changed {
            let label = match lane {
                MidiLaneKind::Velocity => "Randomize MIDI Velocities",
                MidiLaneKind::Probability => "Randomize MIDI Probabilities",
            };
            self.record_undo(
                label,
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: 0.0,
                },
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: 0.0,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
        }
    }

    /// Reset a single note's velocity (to `100`) or probability (to `1.0`) with undo.
    pub fn reset_midi_lane_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        lane: MidiLaneKind,
        note_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let changed = match lane {
            MidiLaneKind::Velocity => {
                self.project
                    .set_midi_note_velocity(track_id, clip_id, note_idx, 100)
            }
            MidiLaneKind::Probability => {
                self.project
                    .set_midi_note_probability(track_id, clip_id, note_idx, 1.0)
            }
        };
        if changed {
            let label = match lane {
                MidiLaneKind::Velocity => "Reset MIDI Velocity",
                MidiLaneKind::Probability => "Reset MIDI Probability",
            };
            self.record_undo(
                label,
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: 0.0,
                },
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: 0.0,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
        }
    }

    /// Update `time_selection` and `insert_marker_beat` to match the bounding `[start, end]`
    /// and track span of the currently selected clip(s) without notifying.
    fn sync_time_selection_to_selected_clips_silent(&mut self) -> Option<f64> {
        let mut min_start = f64::INFINITY;
        let mut max_end = 0.0_f64;
        let mut min_track_idx = usize::MAX;
        let mut max_track_idx = 0usize;
        let mut found = false;

        let keys: Vec<(TrackId, ClipId)> = if !self.selected_clips.is_empty() {
            self.selected_clips.iter().copied().collect()
        } else if let Some(sel) = self.project.selected_clip {
            vec![sel]
        } else {
            Vec::new()
        };

        for (tid, cid) in keys {
            if let (Some(idx), Some(clip)) = (
                self.project.tracks.iter().position(|t| t.id == tid),
                self.project.clip(tid, cid),
            ) {
                min_start = min_start.min(clip.start_beat);
                max_end = max_end.max(clip.start_beat + clip.length_beats);
                min_track_idx = min_track_idx.min(idx);
                max_track_idx = max_track_idx.max(idx);
                found = true;
            }
        }

        if found && max_end > min_start + 1e-4 {
            let t0 = self.project.tracks[min_track_idx].id;
            let t1 = self.project.tracks[max_track_idx].id;
            self.time_selection = Some(TimeSelection::range(t0, t1, min_start, max_end));
            self.insert_marker_beat = min_start;
            Some(min_start)
        } else {
            self.time_selection = None;
            None
        }
    }

    /// Sync `time_selection` and the Insert Marker (and stopped playhead) to the selected clip(s).
    pub fn sync_time_selection_to_selected_clips(&mut self, cx: &mut Context<Self>) {
        if let Some(min_start) = self.sync_time_selection_to_selected_clips_silent() {
            self.set_insert_marker_beat(min_start, cx);
        }
    }

    pub fn select_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        self.select_clip_with_shift(track_id, clip_id, false, cx);
    }

    pub fn select_clip_with_shift(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        self.track_selection_active = false;
        self.loop_region_selected = false;
        self.project.selected_track = track_id;
        let key = (track_id, clip_id);
        if shift {
            if self.selected_clips.contains(&key) {
                self.selected_clips.remove(&key);
                if self.project.selected_clip == Some(key) {
                    self.project.selected_clip = self.selected_clips.iter().next_back().copied();
                }
            } else {
                self.selected_clips.insert(key);
                let changed = self.project.selected_clip != Some(key);
                self.project.selected_clip = Some(key);
                if changed {
                    self.selected_note_indices.clear();
                    self.focus_detail_on_selected_clip(track_id, clip_id);
                }
            }
            self.sync_time_selection_to_selected_clips(cx);
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
            self.notify_mixer(cx);
            self.notify_devices(cx);
            return;
        }

        self.selected_clips.clear();
        self.selected_clips.insert(key);
        let changed = self.project.selected_clip != Some(key);
        if changed {
            self.project.selected_clip = Some(key);
            self.selected_note_indices.clear();
            self.focus_detail_on_selected_clip(track_id, clip_id);
        }
        self.sync_time_selection_to_selected_clips(cx);
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
        self.notify_mixer(cx);
        self.notify_devices(cx);
    }

    pub fn snapshot_selected_clips_for_drag(&mut self) {
        self.drag_orig_clips.clear();
        for &(tid, cid) in &self.selected_clips {
            if let Some(clip) = self.project.clip(tid, cid) {
                self.drag_orig_clips.push((tid, cid, clip.start_beat));
            }
        }
    }

    /// Snap a beat value to the given grid step (`grid <= 0` disables snapping).
    #[inline]
    pub fn snap_beat(beat: f64, grid: f64) -> f64 {
        if grid <= 0.0 {
            return beat.max(0.0);
        }
        let g = grid.max(0.0625);
        ((beat / g).round() * g).max(0.0)
    }

    /// Begin clicking or click-dragging a thin highlight line / time-range selection
    /// in either the Arrangement panel or the Clip Detail panel.
    pub fn start_time_range_select(
        &mut self,
        panel: ActivePanel,
        track_id: TrackId,
        clip_start_beat: f64,
        window_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = panel;
        self.track_selection_active = false;
        self.loop_region_selected = false;
        self.project.selected_track = track_id;
        let snapped_beat = match panel {
            ActivePanel::Arrangement => {
                let lx = self.arrangement_view.local_x(window_x);
                let raw = self.arrangement_view.beat_at_local_x(lx);
                Self::snap_beat(raw, self.arrangement_snap_beats())
            }
            ActivePanel::ClipDetail => {
                let lx = self.detail_view.local_x(window_x);
                let rel = Self::snap_beat(
                    self.detail_view.beat_at_local_x(lx),
                    self.detail_snap_beats(),
                );
                (clip_start_beat + rel).max(0.0)
            }
        };
        if panel == ActivePanel::Arrangement {
            self.last_rename_location = RenameLocation::Arrangement;
            self.selected_clips.clear();
            // Select the clip under the click (if any) in Clip Detail so its waveform/piano roll stays synced.
            if let Some(clip_id) = self.project.track(track_id).and_then(|t| {
                t.clips
                    .iter()
                    .find(|c| {
                        snapped_beat >= c.start_beat - 1e-4
                            && snapped_beat <= c.start_beat + c.length_beats + 1e-4
                    })
                    .map(|c| c.id)
            }) {
                let changed = self.project.selected_clip != Some((track_id, clip_id));
                self.project.selected_clip = Some((track_id, clip_id));
                if changed {
                    self.selected_note_indices.clear();
                    self.focus_detail_on_selected_clip(track_id, clip_id);
                }
            }
        }
        self.time_selection = Some(TimeSelection::point(track_id, snapped_beat));
        self.set_insert_marker_beat(snapped_beat, cx);
        self.drag_state = Some(DragState::SelectTimeRange {
            panel,
            track_id,
            clip_start_beat,
            anchor_beat: snapped_beat,
            lane: None,
        });
        match panel {
            ActivePanel::Arrangement => {
                self.notify_arrangement(cx);
                self.notify_clip_detail(cx);
            }
            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
        }
    }

    /// Split clip(s) at the active thin highlight line (or at both endpoints of an active range
    /// selection) across every track spanned by `time_selection`.
    pub fn split_at_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        let Some(sel) = self.time_selection else {
            return;
        };
        let track_ids = self.time_selection_track_ids(&sel);
        if track_ids.is_empty() {
            return;
        }
        let before = self.project.clone();
        let mut any_split = false;
        let mut split_tracks: Vec<TrackId> = Vec::new();
        let mut right_clips: Vec<(TrackId, ClipId, f64)> = Vec::new();

        if sel.is_range() {
            let s0 = sel.start();
            let s1 = sel.end();
            for &tid in &track_ids {
                let mut track_split = false;
                if !self.project.split_track_at_beat(tid, s0).is_empty() {
                    track_split = true;
                }
                if !self.project.split_track_at_beat(tid, s1).is_empty() {
                    track_split = true;
                }
                if track_split {
                    any_split = true;
                    split_tracks.push(tid);
                }
            }
        } else {
            let beat = sel.start();
            for &tid in &track_ids {
                let splits = self.project.split_track_at_beat(tid, beat);
                if !splits.is_empty() {
                    any_split = true;
                    split_tracks.push(tid);
                    for (_l, r) in splits {
                        right_clips.push((tid, r, beat));
                    }
                }
            }
        }

        if any_split {
            self.selected_clips.clear();
            let mut primary: Option<(TrackId, ClipId, f64)> = None;
            if sel.is_range() {
                let s0 = sel.start();
                let s1 = sel.end();
                for &tid in &track_ids {
                    if let Some(track) = self.project.track(tid) {
                        for clip in &track.clips {
                            let c0 = clip.start_beat;
                            let c1 = clip.start_beat + clip.length_beats;
                            if c1 > s0 + 1e-4 && c0 < s1 - 1e-4 {
                                self.selected_clips.insert((tid, clip.id));
                                if primary.is_none() {
                                    primary = Some((tid, clip.id, clip.start_beat));
                                }
                            }
                        }
                    }
                }
            } else {
                for &(tid, cid, beat) in &right_clips {
                    self.selected_clips.insert((tid, cid));
                    if primary.is_none() {
                        primary = Some((tid, cid, beat));
                    }
                }
            }

            if let Some((pt, pc, pb)) = primary {
                self.project.selected_clip = Some((pt, pc));
                self.project.selected_track = pt;
                self.record_undo(
                    if self.selected_clips.len() > 1 {
                        "Split Clips"
                    } else {
                        "Split Clip"
                    },
                    before,
                    FocusTarget::Track {
                        track_id: sel.track_id,
                    },
                    FocusTarget::Clip {
                        track_id: pt,
                        clip_id: pc,
                        start_beat: pb,
                    },
                    HashMap::new(),
                    HashMap::new(),
                );
            }
            self.selected_note_indices.clear();
            for tid in split_tracks {
                self.sync_track_clips_only(tid);
            }
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Split a specific clip at `split_beat` (e.g. from context menu).
    pub fn split_clip_at_beat(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        split_beat: f64,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if let Some((_l, r)) = self.project.split_clip(track_id, clip_id, split_beat) {
            self.project.selected_clip = Some((track_id, r));
            self.selected_clips.clear();
            self.selected_clips.insert((track_id, r));
            self.selected_note_indices.clear();
            self.record_undo(
                "Split Clip",
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: split_beat,
                },
                FocusTarget::Clip {
                    track_id,
                    clip_id: r,
                    start_beat: split_beat,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Join / consolidate clips covered by the active range selection or multi-clip selection (`Cmd/Ctrl+J`).
    pub fn join_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        let before = self.project.clone();
        let joined: Option<(TrackId, ClipId, f64)> =
            if let Some(sel) = self.time_selection.filter(|s| s.is_range()) {
                self.project
                    .join_clips_in_range(sel.track_id, sel.start(), sel.end())
                    .map(|cid| (sel.track_id, cid, sel.start()))
            } else if self.selected_clips.len() >= 2 {
                // Group selected clips by track_id and join each track that has >= 2 selected clips.
                let mut by_track: HashMap<TrackId, Vec<ClipId>> = HashMap::new();
                for &(tid, cid) in &self.selected_clips {
                    by_track.entry(tid).or_default().push(cid);
                }
                let mut last = None;
                for (tid, cids) in by_track {
                    if cids.len() >= 2 {
                        if let Some(cid) = self.project.join_selected_clips(tid, &cids) {
                            let start = self
                                .project
                                .clip(tid, cid)
                                .map(|c| c.start_beat)
                                .unwrap_or(0.0);
                            last = Some((tid, cid, start));
                        }
                    }
                }
                last
            } else {
                None
            };

        if let Some((track_id, new_cid, start_beat)) = joined {
            self.selected_clips.clear();
            self.selected_clips.insert((track_id, new_cid));
            self.project.selected_clip = Some((track_id, new_cid));
            self.time_selection = None;
            self.selected_note_indices.clear();
            self.record_undo(
                "Join Clips",
                before,
                FocusTarget::Track { track_id },
                FocusTarget::Clip {
                    track_id,
                    clip_id: new_cid,
                    start_beat,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_engine();
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Copy the active time-range selection, selected clips, or selected MIDI notes.
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        // 1. Piano roll MIDI notes / timespan when ClipDetail is active
        if self.active_panel == ActivePanel::ClipDetail {
            if let Some((tid, cid)) = self.project.selected_clip {
                if let Some(clip) = self.project.clip(tid, cid) {
                    if let ClipKind::Midi(midi) = &clip.kind {
                        if let Some(sel) = self
                            .time_selection
                            .filter(|s| s.is_range() && s.lane.is_none() && s.track_id == tid)
                        {
                            let frame_start = (sel.start() - clip.start_beat).max(0.0);
                            let frame_end = (sel.end() - clip.start_beat).max(frame_start);
                            let frame_len = frame_end - frame_start;
                            if frame_len > 1e-4 {
                                let mut notes: Vec<MidiNote> = if !self.selected_note_indices.is_empty()
                                {
                                    self.selected_note_indices
                                        .iter()
                                        .filter_map(|&i| midi.notes.get(i).copied())
                                        .collect()
                                } else {
                                    midi.notes
                                        .iter()
                                        .copied()
                                        .filter(|n| {
                                            n.start_beat + n.duration_beats > frame_start + 1e-4
                                                && n.start_beat < frame_end - 1e-4
                                        })
                                        .collect()
                                };
                                for n in &mut notes {
                                    n.start_beat = (n.start_beat - frame_start).max(0.0);
                                }
                                let count = notes.len();
                                self.clipboard = Some(DawClipboard::MidiNotes {
                                    notes,
                                    frame_length_beats: Some(frame_len),
                                });
                                self.status_message = Some(format!(
                                    "Copied {count} note(s) ({frame_len:.2} beat frame)"
                                ));
                                cx.notify();
                                return;
                            }
                        } else if !self.selected_note_indices.is_empty() {
                            let mut notes: Vec<MidiNote> = self
                                .selected_note_indices
                                .iter()
                                .filter_map(|&i| midi.notes.get(i).copied())
                                .collect();
                            if !notes.is_empty() {
                                let min_beat = notes
                                    .iter()
                                    .map(|n| n.start_beat)
                                    .fold(f64::INFINITY, f64::min);
                                for n in &mut notes {
                                    n.start_beat = (n.start_beat - min_beat).max(0.0);
                                }
                                let count = notes.len();
                                self.clipboard = Some(DawClipboard::MidiNotes {
                                    notes,
                                    frame_length_beats: None,
                                });
                                self.status_message = Some(format!("Copied {count} note(s)"));
                                cx.notify();
                                return;
                            }
                        }
                    }
                }
            }
        }

        // 2. Active time-range selection on one or more tracks (or inside one automation lane)
        if let Some(sel) = self.time_selection.filter(|s| s.is_range()) {
            if sel.lane.is_some() {
                self.copy_lane_selection(sel, cx);
                return;
            }
            let track_ids = self.time_selection_track_ids(&sel);
            let base_idx = track_ids
                .first()
                .and_then(|&tid| self.project.tracks.iter().position(|t| t.id == tid));
            if let Some(base_idx) = base_idx {
                let len = sel.end() - sel.start();
                let mut tracks = Vec::with_capacity(track_ids.len());
                let mut any_content = false;
                for tid in track_ids {
                    let Some(idx) = self.project.tracks.iter().position(|t| t.id == tid) else {
                        continue;
                    };
                    let kind = self.project.tracks[idx].kind;
                    let clips = self.project.extract_track_range(tid, sel.start(), sel.end());
                    let automation =
                        self.clip_automation_sections(&[(tid, sel.start(), len)], sel.start());
                    if !clips.is_empty() || !automation.is_empty() {
                        any_content = true;
                    }
                    tracks.push(CopiedTrackSlice {
                        track_offset: idx.saturating_sub(base_idx),
                        kind,
                        clips,
                        automation,
                    });
                }
                if any_content && !tracks.is_empty() {
                    self.clipboard = Some(DawClipboard::Clips {
                        length_beats: len,
                        tracks,
                    });
                    self.status_message = Some(format!("Copied {:.2} beat selection", len));
                    cx.notify();
                    return;
                }
            }
        }

        // 3. Selected clip(s) in Arrangement
        let clip_keys: Vec<(TrackId, ClipId)> = if !self.selected_clips.is_empty() {
            self.selected_clips.iter().copied().collect()
        } else if let Some(sel) = self.project.selected_clip {
            vec![sel]
        } else {
            Vec::new()
        };
        if !clip_keys.is_empty() {
            let mut min_start = f64::INFINITY;
            let mut max_end = 0.0f64;
            let mut per_track: std::collections::BTreeMap<
                usize,
                (TrackKind, Vec<Clip>, Vec<(TrackId, f64, f64)>),
            > = std::collections::BTreeMap::new();
            for (tid, cid) in clip_keys {
                if let (Some(idx), Some(clip)) = (
                    self.project.tracks.iter().position(|t| t.id == tid),
                    self.project.clip(tid, cid),
                ) {
                    let kind = self.project.tracks[idx].kind;
                    min_start = min_start.min(clip.start_beat);
                    max_end = max_end.max(clip.start_beat + clip.length_beats);
                    let entry = per_track
                        .entry(idx)
                        .or_insert_with(|| (kind, Vec::new(), Vec::new()));
                    entry.1.push(clip.clone());
                    entry.2.push((tid, clip.start_beat, clip.length_beats));
                }
            }
            if let Some(&base_idx) = per_track.keys().next() {
                if min_start.is_finite() {
                    let mut total_count = 0usize;
                    let mut tracks = Vec::with_capacity(per_track.len());
                    for (idx, (kind, mut clips, ranges)) in per_track {
                        for c in &mut clips {
                            c.start_beat = (c.start_beat - min_start).max(0.0);
                        }
                        total_count += clips.len();
                        let automation = self.clip_automation_sections(&ranges, min_start);
                        tracks.push(CopiedTrackSlice {
                            track_offset: idx - base_idx,
                            kind,
                            clips,
                            automation,
                        });
                    }
                    if total_count > 0 {
                        self.clipboard = Some(DawClipboard::Clips {
                            length_beats: (max_end - min_start).max(0.25),
                            tracks,
                        });
                        self.status_message = Some(format!("Copied {total_count} clip(s)"));
                        cx.notify();
                    }
                }
            }
        }
    }

    /// Paste copied clips/range at the active thin highlight line (or playhead), or paste MIDI notes.
    pub fn paste_selection(&mut self, cx: &mut Context<Self>) {
        self.paste_clipboard(true, cx);
    }

    /// Paste copied clips without the automation copied along with them (`Cmd/Ctrl+Shift+V`).
    pub fn paste_selection_without_automation(&mut self, cx: &mut Context<Self>) {
        self.paste_clipboard(false, cx);
    }

    /// `true` when the clipboard holds clips that carry automation (enables
    /// "Paste Without Automation" in context menus).
    pub fn clipboard_has_clip_automation(&self) -> bool {
        matches!(
            &self.clipboard,
            Some(DawClipboard::Clips { tracks, .. })
                if tracks.iter().any(|t| !t.automation.is_empty())
        )
    }

    fn paste_clipboard(&mut self, with_automation: bool, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        let Some(clipboard) = self.clipboard.clone() else {
            return;
        };

        match clipboard {
            DawClipboard::MidiNotes {
                notes,
                frame_length_beats,
            } => {
                let Some((track_id, clip_id)) = self.project.selected_clip else {
                    return;
                };
                let clip_start = self
                    .project
                    .clip(track_id, clip_id)
                    .map(|c| c.start_beat)
                    .unwrap_or(0.0);
                let target_rel_beat = self
                    .time_selection
                    .filter(|s| s.track_id == track_id)
                    .map(|s| (s.start() - clip_start).max(0.0))
                    .unwrap_or(0.0);

                let before = self.project.clone();
                let mut added_indices = Vec::new();
                for mut n in notes {
                    n.start_beat += target_rel_beat;
                    if let Some(idx) = self.project.add_midi_note(track_id, clip_id, n) {
                        added_indices.push(idx);
                    }
                }
                if !added_indices.is_empty() || frame_length_beats.is_some() {
                    self.selected_note_indices = added_indices.iter().copied().collect();
                    if let Some(frame_len) = frame_length_beats {
                        let next_abs = clip_start + target_rel_beat + frame_len;
                        self.time_selection = Some(TimeSelection::point(track_id, next_abs));
                        self.insert_marker_beat = next_abs;
                    }
                    if !added_indices.is_empty() {
                        let first_pitch = self
                            .project
                            .clip(track_id, clip_id)
                            .and_then(|c| {
                                if let ClipKind::Midi(m) = &c.kind {
                                    added_indices
                                        .first()
                                        .and_then(|&i| m.notes.get(i))
                                        .map(|n| n.pitch)
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(60);
                        self.record_undo(
                            "Paste MIDI Notes",
                            before,
                            FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat: clip_start,
                            },
                            FocusTarget::MidiNote {
                                track_id,
                                clip_id,
                                pitch: first_pitch,
                                start_beat: target_rel_beat,
                                note_indices: added_indices,
                            },
                            HashMap::new(),
                            HashMap::new(),
                        );
                        self.sync_engine();
                    }
                    cx.notify();
                }
            }
            DawClipboard::Automation { length_beats, lanes } => {
                if with_automation {
                    self.paste_automation(length_beats, lanes, cx);
                }
            }
            DawClipboard::Clips {
                length_beats,
                tracks,
            } => {
                if tracks.is_empty() {
                    return;
                }
                let (target_track, target_beat) = if let Some(sel) = self.time_selection {
                    (sel.track_id, sel.start())
                } else {
                    let beat = Self::snap_beat(
                        self.current_playhead_beat(),
                        self.arrangement_snap_beats(),
                    );
                    (self.project.selected_track, beat)
                };

                let Some(base_idx) = self
                    .project
                    .tracks
                    .iter()
                    .position(|t| t.id == target_track)
                else {
                    return;
                };

                if tracks.len() == 1 {
                    let target_kind = self.project.tracks[base_idx].kind;
                    let kind = tracks[0].kind;
                    if target_kind != kind {
                        self.status_message = Some(match kind {
                            TrackKind::Audio => {
                                "Cannot paste Audio clip onto a non-Audio track".into()
                            }
                            TrackKind::Midi => {
                                "Cannot paste MIDI clip onto a non-MIDI track".into()
                            }
                            _ => "Cannot paste onto this track".into(),
                        });
                        cx.notify();
                        return;
                    }
                }

                let before = self.project.clone();
                let mut pasted_ids: Vec<(TrackId, ClipId, f64)> = Vec::new();
                let mut automation_changed = false;
                let mut any_cleared = false;

                for slice in tracks {
                    let dest_idx = base_idx + slice.track_offset;
                    let Some(dest_track) = self.project.tracks.get(dest_idx) else {
                        continue;
                    };
                    if dest_track.kind != slice.kind {
                        continue;
                    }
                    let dest_tid = dest_track.id;
                    // Clear/trim any existing clips in the pasted region so clips never overlap.
                    any_cleared |= self.project.delete_track_range(
                        dest_tid,
                        target_beat,
                        target_beat + length_beats,
                    );

                    for src in slice.clips {
                        let start = target_beat + src.start_beat;
                        if let Some(cid) = self.project.add_clip(
                            dest_tid,
                            src.name,
                            start,
                            src.length_beats,
                            src.kind,
                        ) {
                            if let Some(c) = self.project.clip_mut(dest_tid, cid) {
                                c.loop_length_beats = src.loop_length_beats;
                                c.color = src.color;
                            }
                            pasted_ids.push((dest_tid, cid, start));
                        }
                    }
                    if with_automation {
                        for section in &slice.automation {
                            automation_changed |= self.project.paste_track_automation(
                                dest_tid,
                                target_beat + section.offset,
                                section.length,
                                &section.lanes,
                            );
                        }
                    }
                }

                if let Some(&(first_tid, first_cid, first_start)) = pasted_ids.first() {
                    self.selected_clips.clear();
                    for &(tid, cid, _) in &pasted_ids {
                        self.selected_clips.insert((tid, cid));
                    }
                    self.project.selected_clip = Some((first_tid, first_cid));
                    let next_beat = target_beat + length_beats;
                    self.time_selection = Some(TimeSelection::point(target_track, next_beat));
                    self.insert_marker_beat = next_beat;
                    self.selected_note_indices.clear();
                    self.record_undo(
                        "Paste Clip",
                        before,
                        FocusTarget::Track {
                            track_id: target_track,
                        },
                        FocusTarget::Clip {
                            track_id: first_tid,
                            clip_id: first_cid,
                            start_beat: first_start,
                        },
                        HashMap::new(),
                        HashMap::new(),
                    );
                    self.status_message = None;
                    self.sync_engine();
                    cx.notify();
                } else if automation_changed || any_cleared {
                    let focus = FocusTarget::Track {
                        track_id: target_track,
                    };
                    let next_beat = target_beat + length_beats;
                    self.time_selection = Some(TimeSelection::point(target_track, next_beat));
                    self.insert_marker_beat = next_beat;
                    self.record_undo(
                        "Paste Automation",
                        before,
                        focus.clone(),
                        focus,
                        HashMap::new(),
                        HashMap::new(),
                    );
                    self.status_message = None;
                    self.sync_engine();
                    cx.notify();
                }
            }
        }
    }

    /// Duplicate the active MIDI timespan/notes (in Clip Detail), active Arrangement time-frame
    /// selection, selected clip(s), or selected track (`Cmd/Ctrl+D`, Edit menu, or context menu).
    pub fn duplicate_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        if self.active_panel == ActivePanel::ClipDetail {
            if self.duplicate_midi_selection(cx) {
                return;
            }
        }
        if let Some(sel) = self
            .time_selection
            .filter(|s| s.is_range() && s.lane.is_some())
        {
            self.duplicate_lane_selection(sel, cx);
            return;
        }
        if let Some(sel) = self
            .time_selection
            .filter(|s| s.is_range() && s.lane.is_none())
        {
            self.duplicate_time_selection(sel, cx);
            return;
        }
        if self.track_selection_active {
            self.duplicate_track(self.project.selected_track, cx);
            return;
        }
        let targets: Vec<(TrackId, ClipId)> = if !self.selected_clips.is_empty() {
            self.selected_clips.iter().copied().collect()
        } else if let Some(sel) = self.project.selected_clip {
            vec![sel]
        } else {
            self.duplicate_track(self.project.selected_track, cx);
            return;
        };
        self.duplicate_clips(&targets, cx);
    }

    /// Duplicate an Arrangement time-range selection `[sel.start(), sel.end()]` across all spanned
    /// tracks immediately after `sel.end()`, preserving leading/trailing empty space in the frame.
    pub fn duplicate_time_selection(&mut self, sel: TimeSelection, cx: &mut Context<Self>) {
        let start = sel.start();
        let end = sel.end();
        let span = end - start;
        if span <= 1e-4 {
            return;
        }
        let dest_start = end;
        let dest_end = end + span;
        let track_ids = self.time_selection_track_ids(&sel);
        if track_ids.is_empty() {
            return;
        }

        let before = self.project.clone();
        let mut created: Vec<(TrackId, ClipId, f64)> = Vec::new();
        let mut any_changed = false;

        for &tid in &track_ids {
            let extracted = before.extract_track_range(tid, start, end);
            let auto_lanes = before.extract_track_automation(tid, start, end);
            any_changed |= self.project.delete_track_range(tid, dest_start, dest_end);

            for src in extracted {
                let new_start = dest_start + src.start_beat;
                if let Some(new_cid) =
                    self.project
                        .add_clip(tid, src.name, new_start, src.length_beats, src.kind)
                {
                    if let Some(c) = self.project.clip_mut(tid, new_cid) {
                        c.loop_length_beats = src.loop_length_beats;
                        c.color = src.color;
                    }
                    created.push((tid, new_cid, new_start));
                    any_changed = true;
                }
            }
            if !auto_lanes.is_empty() {
                any_changed |=
                    self.project
                        .paste_track_automation(tid, dest_start, span, &auto_lanes);
            }
        }

        self.track_selection_active = false;
        self.selected_clips.clear();
        for &(tid, cid, _) in &created {
            self.selected_clips.insert((tid, cid));
        }
        if let Some(&(first_tid, first_cid, _)) = created.first() {
            self.project.selected_clip = Some((first_tid, first_cid));
            self.project.selected_track = first_tid;
        }
        self.time_selection = Some(TimeSelection::range(
            sel.track_id,
            sel.end_track_id,
            dest_start,
            dest_end,
        ));
        self.insert_marker_beat = dest_start;
        self.selected_note_indices.clear();

        if any_changed {
            let focus_after = created
                .first()
                .map(|&(tid, cid, sb)| FocusTarget::Clip {
                    track_id: tid,
                    clip_id: cid,
                    start_beat: sb,
                })
                .unwrap_or(FocusTarget::Track {
                    track_id: sel.track_id,
                });
            self.record_undo(
                "Duplicate Selection",
                before,
                FocusTarget::Track {
                    track_id: sel.track_id,
                },
                focus_after,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_engine();
        }
        self.notify_arrangement(cx);
        self.notify_clip_detail(cx);
    }

    /// Duplicate MIDI notes in the active Piano Roll clip, preserving the marquee timespan frame
    /// when a timespan range is active (or tightly following the selected notes otherwise).
    fn duplicate_midi_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((track_id, clip_id)) = self.project.selected_clip else {
            return false;
        };
        let Some((clip_start, notes_to_dup, span, active_sel)) =
            self.project.clip(track_id, clip_id).and_then(|clip| {
                let ClipKind::Midi(midi) = &clip.kind else {
                    return None;
                };
                if let Some(sel) = self
                    .time_selection
                    .filter(|s| s.is_range() && s.lane.is_none() && s.track_id == track_id)
                {
                    let frame_start = (sel.start() - clip.start_beat).max(0.0);
                    let frame_end = (sel.end() - clip.start_beat).max(frame_start);
                    let span = frame_end - frame_start;
                    if span <= 1e-4 {
                        return None;
                    }
                    let notes: Vec<MidiNote> = if !self.selected_note_indices.is_empty() {
                        self.selected_note_indices
                            .iter()
                            .filter_map(|&i| midi.notes.get(i).copied())
                            .collect()
                    } else {
                        midi.notes
                            .iter()
                            .copied()
                            .filter(|n| {
                                n.start_beat + n.duration_beats > frame_start + 1e-4
                                    && n.start_beat < frame_end - 1e-4
                            })
                            .collect()
                    };
                    Some((clip.start_beat, notes, span, Some(sel)))
                } else if !self.selected_note_indices.is_empty() {
                    let notes: Vec<MidiNote> = self
                        .selected_note_indices
                        .iter()
                        .filter_map(|&i| midi.notes.get(i).copied())
                        .collect();
                    if notes.is_empty() {
                        return None;
                    }
                    let min_s = notes
                        .iter()
                        .map(|n| n.start_beat)
                        .fold(f64::INFINITY, f64::min);
                    let max_e = notes
                        .iter()
                        .map(|n| n.start_beat + n.duration_beats)
                        .fold(0.0_f64, f64::max);
                    let span = (max_e - min_s).max(0.0625);
                    Some((clip.start_beat, notes, span, None))
                } else {
                    None
                }
            })
        else {
            return false;
        };

        let before = self.project.clone();
        let mut added_indices = Vec::with_capacity(notes_to_dup.len());
        let mut first_pitch = 60u8;
        let mut first_start = 0.0f64;
        for (i, mut n) in notes_to_dup.into_iter().enumerate() {
            n.start_beat += span;
            if i == 0 {
                first_pitch = n.pitch;
                first_start = n.start_beat;
            }
            if let Some(idx) = self.project.add_midi_note(track_id, clip_id, n) {
                added_indices.push(idx);
            }
        }

        self.selected_note_indices = added_indices.iter().copied().collect();
        if let Some(sel) = active_sel {
            let next_start = sel.end();
            let next_end = sel.end() + span;
            self.time_selection = Some(TimeSelection::range(
                track_id, track_id, next_start, next_end,
            ));
            self.insert_marker_beat = next_start;
            self.last_midi_timespan = Some((track_id, clip_id, next_start, next_end));
        }

        if !added_indices.is_empty() {
            self.record_undo(
                "Duplicate MIDI Notes",
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat: clip_start,
                },
                FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch: first_pitch,
                    start_beat: first_start,
                    note_indices: added_indices,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
        }
        self.notify_clip_detail(cx);
        self.notify_arrangement(cx);
        true
    }

    /// Live-style `Enter` toggle in the Piano Roll: switches between an active timespan+notes
    /// selection and notes-only selection (or restores the last timespan for the selected notes).
    pub fn toggle_midi_timespan_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.active_panel != ActivePanel::ClipDetail {
            return false;
        }
        let Some((track_id, clip_id)) = self.project.selected_clip else {
            return false;
        };
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return false;
        };
        let ClipKind::Midi(midi) = &clip.kind else {
            return false;
        };
        if let Some(sel) = self
            .time_selection
            .filter(|s| s.is_range() && s.lane.is_none() && s.track_id == track_id)
        {
            self.last_midi_timespan = Some((track_id, clip_id, sel.start(), sel.end()));
            self.time_selection = None;
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
            return true;
        }
        if let Some((ltid, lcid, s0, s1)) = self.last_midi_timespan {
            if ltid == track_id && lcid == clip_id && s1 - s0 > 1e-4 {
                self.time_selection = Some(TimeSelection::range(track_id, track_id, s0, s1));
                self.insert_marker_beat = s0;
                self.notify_clip_detail(cx);
                self.notify_arrangement(cx);
                return true;
            }
        }
        if !self.selected_note_indices.is_empty() {
            let mut min_s = f64::INFINITY;
            let mut max_e = 0.0_f64;
            for &idx in &self.selected_note_indices {
                if let Some(n) = midi.notes.get(idx) {
                    min_s = min_s.min(n.start_beat);
                    max_e = max_e.max(n.start_beat + n.duration_beats);
                }
            }
            if min_s.is_finite() && max_e > min_s + 1e-4 {
                let s0 = clip.start_beat + min_s;
                let s1 = clip.start_beat + max_e;
                self.time_selection = Some(TimeSelection::range(track_id, track_id, s0, s1));
                self.insert_marker_beat = s0;
                self.last_midi_timespan = Some((track_id, clip_id, s0, s1));
                self.notify_clip_detail(cx);
                self.notify_arrangement(cx);
                return true;
            }
        }
        false
    }

    /// Duplicate an Audio, MIDI, or Return track (including its clips, routing, and
    /// plugin devices with cloned plugin state), placing the duplicate right after it.
    pub fn duplicate_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if track_id == Project::MASTER_ID {
            return;
        }
        let Some(src_track) = self.project.track(track_id) else {
            return;
        };
        let src_dev_ids: Vec<DeviceId> = src_track.devices.iter().map(|d| d.id).collect();
        let mut src_states: HashMap<DeviceId, Vec<u8>> = HashMap::new();
        for &dev_id in &src_dev_ids {
            if let Some(inst) = self.plugin_instances.get(&dev_id) {
                if let Ok(bytes) = inst.save_state() {
                    src_states.insert(dev_id, bytes);
                }
            }
        }

        let before = self.project.clone();
        let Some((new_track_id, device_map)) = self.project.duplicate_track(track_id) else {
            return;
        };

        // Instantiate cloned plugins with the captured state from the source track.
        let sr = self
            .engine
            .as_ref()
            .map(|e| e.sample_rate() as f64)
            .unwrap_or(48_000.0);
        let max_block = self
            .engine
            .as_ref()
            .and_then(|e| e.buffer_size())
            .unwrap_or(2048)
            .max(1024) as usize;
        let mut new_device_states: HashMap<DeviceId, Vec<u8>> = HashMap::new();
        let cloned_slots: Vec<daw_core::DeviceSlot> = self
            .project
            .track(new_track_id)
            .map(|t| t.devices.clone())
            .unwrap_or_default();

        for (old_dev_id, new_dev_id) in &device_map {
            if let Some(bytes) = src_states.get(old_dev_id) {
                new_device_states.insert(*new_dev_id, bytes.clone());
            }
        }

        self.sync_engine();

        for slot in cloned_slots {
            if let Ok(mut inst) = self.host.instantiate(&slot.descriptor, sr, max_block) {
                if let Some(bytes) = new_device_states.get(&slot.id) {
                    let _ = inst.load_state(bytes);
                }
                if let (Some(eng), Some(proc)) = (self.engine.as_mut(), inst.take_processor()) {
                    eng.send(EngineCommand::InsertDevice {
                        track_id: new_track_id,
                        device_id: slot.id,
                        processor: proc,
                    });
                }
                if let Some(ref mut eng) = self.engine {
                    eng.send(EngineCommand::SetDeviceBypass {
                        track_id: new_track_id,
                        device_id: slot.id,
                        bypassed: slot.bypassed,
                    });
                }
                self.plugin_instances.insert(slot.id, inst);
            }
        }

        self.selected_clips.clear();
        self.project.selected_clip = None;
        self.time_selection = None;
        self.selected_note_indices.clear();
        self.track_selection_active = true;
        self.active_panel = ActivePanel::Arrangement;
        self.scroll_arrangement_to_track(new_track_id);
        self.scroll_mixer_to_track(new_track_id);

        self.record_undo(
            "Duplicate Track",
            before,
            FocusTarget::Track { track_id },
            FocusTarget::Track {
                track_id: new_track_id,
            },
            HashMap::new(),
            new_device_states,
        );
        self.status_message = None;
        cx.notify();
    }

    /// Duplicate a specific list of `(TrackId, ClipId)` clips immediately after their
    /// combined bounding span, trimming any overlapping clips on each target track and
    /// selecting the newly created duplicates.
    pub fn duplicate_clips(&mut self, targets: &[(TrackId, ClipId)], cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let mut sources: Vec<(TrackId, Clip)> = Vec::with_capacity(targets.len());
        for &(tid, cid) in targets {
            if let Some(clip) = self.project.clip(tid, cid) {
                sources.push((tid, clip.clone()));
            }
        }
        if sources.is_empty() {
            return;
        }

        let min_start = sources
            .iter()
            .map(|(_, c)| c.start_beat)
            .fold(f64::INFINITY, f64::min);
        let max_end = sources
            .iter()
            .map(|(_, c)| c.start_beat + c.length_beats)
            .fold(0.0_f64, f64::max);
        let span = (max_end - min_start).max(0.25);

        let before = self.project.clone();
        let focus_before = FocusTarget::Clip {
            track_id: sources[0].0,
            clip_id: sources[0].1.id,
            start_beat: sources[0].1.start_beat,
        };

        // Clear/trim destination ranges first so duplicated clips never overlap existing clips.
        for (tid, src) in &sources {
            let new_start = src.start_beat + span;
            let new_end = new_start + src.length_beats;
            self.project.delete_track_range(*tid, new_start, new_end);
        }

        // Automation under each source clip travels with its duplicate.
        for (tid, src) in &sources {
            let lanes =
                before.extract_track_automation(*tid, src.start_beat, src.start_beat + src.length_beats);
            if !lanes.is_empty() {
                self.project.paste_track_automation(
                    *tid,
                    src.start_beat + span,
                    src.length_beats,
                    &lanes,
                );
            }
        }

        let mut created: Vec<(TrackId, ClipId, f64)> = Vec::with_capacity(sources.len());
        for (tid, src) in sources {
            let new_start = src.start_beat + span;
            if let Some(new_cid) =
                self.project
                    .add_clip(tid, src.name, new_start, src.length_beats, src.kind)
            {
                if let Some(c) = self.project.clip_mut(tid, new_cid) {
                    c.loop_length_beats = src.loop_length_beats;
                    c.color = src.color;
                }
                created.push((tid, new_cid, new_start));
            }
        }

        if let Some(&(first_tid, first_cid, first_start)) = created.first() {
            self.track_selection_active = false;
            self.selected_clips.clear();
            for &(tid, cid, _) in &created {
                self.selected_clips.insert((tid, cid));
            }
            self.project.selected_clip = Some((first_tid, first_cid));
            self.project.selected_track = first_tid;
            self.time_selection = None;
            self.selected_note_indices.clear();
            let label = if created.len() == 1 {
                "Duplicate Clip"
            } else {
                "Duplicate Clips"
            };
            self.record_undo(
                label,
                before,
                focus_before,
                FocusTarget::Clip {
                    track_id: first_tid,
                    clip_id: first_cid,
                    start_beat: first_start,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.status_message = None;
            self.sync_tracks_clips_only(created.iter().map(|&(tid, _, _)| tid));
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Nudge selected clip(s) horizontally by one arrangement snap-grid step in `direction`
    /// (`> 0` right, `< 0` left), snapping off-grid selections to the nearest grid line in
    /// that direction first while preserving relative offsets.
    pub fn nudge_selected_clips(&mut self, direction: i32, cx: &mut Context<Self>) {
        if direction == 0 {
            return;
        }
        let targets: Vec<(TrackId, ClipId)> = if !self.selected_clips.is_empty() {
            self.selected_clips.iter().copied().collect()
        } else if let Some(sel) = self.project.selected_clip {
            vec![sel]
        } else {
            return;
        };
        let mut origs: Vec<(TrackId, ClipId, f64)> = Vec::with_capacity(targets.len());
        for (tid, cid) in targets {
            if let Some(clip) = self.project.clip(tid, cid) {
                origs.push((tid, cid, clip.start_beat));
            }
        }
        if origs.is_empty() {
            return;
        }

        let min_start = origs
            .iter()
            .map(|&(_, _, s)| s)
            .fold(f64::INFINITY, f64::min);
        let grid = self.arrangement_grid_step();
        let target_start = nudge_beat_snapped(min_start, grid, direction);
        let applied_shift = target_start - min_start;
        if applied_shift.abs() < 1e-9 {
            return;
        }

        let before = self.project.clone();
        let (first_tid, first_cid, first_orig) = origs[0];
        let mut updated = false;
        for &(tid, cid, orig_start) in &origs {
            if self
                .project
                .move_clip(tid, cid, (orig_start + applied_shift).max(0.0))
            {
                updated = true;
            }
        }
        if updated {
            let keys: Vec<(TrackId, ClipId)> =
                origs.iter().map(|&(tid, cid, _)| (tid, cid)).collect();
            self.carry_clip_automation(&before, &keys);
            let label = if origs.len() == 1 {
                "Move Clip"
            } else {
                "Move Clips"
            };
            self.record_undo(
                label,
                before,
                FocusTarget::Clip {
                    track_id: first_tid,
                    clip_id: first_cid,
                    start_beat: first_orig,
                },
                FocusTarget::Clip {
                    track_id: first_tid,
                    clip_id: first_cid,
                    start_beat: (first_orig + applied_shift).max(0.0),
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_tracks_clips_only(origs.iter().map(|&(tid, _, _)| tid));
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Nudge selected MIDI note(s) horizontally by one detail snap-grid step in `beat_direction`
    /// (`> 0` right, `< 0` left, snapping off-grid selections to the grid first) and/or vertically
    /// by `delta_pitch` semitones, preserving relative offsets and clamping to valid bounds.
    pub fn nudge_selected_midi_notes(
        &mut self,
        beat_direction: i32,
        delta_pitch: i32,
        cx: &mut Context<Self>,
    ) {
        if beat_direction == 0 && delta_pitch == 0 {
            return;
        }
        let Some((track_id, clip_id)) = self.project.selected_clip else {
            return;
        };
        if self.selected_note_indices.is_empty() {
            return;
        }
        let origs: Vec<(usize, MidiNote)> = {
            let Some(clip) = self.project.clip(track_id, clip_id) else {
                return;
            };
            let ClipKind::Midi(midi) = &clip.kind else {
                return;
            };
            self.selected_note_indices
                .iter()
                .filter_map(|&idx| midi.notes.get(idx).copied().map(|n| (idx, n)))
                .collect()
        };
        if origs.is_empty() {
            return;
        }

        let applied_beats = if beat_direction != 0 {
            let min_start = origs
                .iter()
                .map(|(_, n)| n.start_beat)
                .fold(f64::INFINITY, f64::min);
            let grid = self.detail_grid_step();
            let target_start = nudge_beat_snapped(min_start, grid, beat_direction);
            target_start - min_start
        } else {
            0.0
        };

        let applied_pitch = if delta_pitch != 0 {
            let min_p = origs
                .iter()
                .map(|(_, n)| n.pitch as i32)
                .min()
                .unwrap_or(60);
            let max_p = origs
                .iter()
                .map(|(_, n)| n.pitch as i32)
                .max()
                .unwrap_or(60);
            if delta_pitch > 0 {
                delta_pitch.min((MAX_PITCH as i32) - max_p).max(0)
            } else {
                delta_pitch.max((MIN_PITCH as i32) - min_p).min(0)
            }
        } else {
            0
        };

        if applied_beats.abs() < 1e-9 && applied_pitch == 0 {
            return;
        }

        let before = self.project.clone();
        let (_, first_orig) = origs[0];
        let affected_indices: Vec<usize> = origs.iter().map(|&(i, _)| i).collect();
        let mut updated = false;
        for &(idx, orig) in &origs {
            let new_pitch =
                (orig.pitch as i32 + applied_pitch).clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
            let new_start = (orig.start_beat + applied_beats).max(0.0);
            if self.project.update_midi_note(
                track_id,
                clip_id,
                idx,
                new_pitch,
                new_start,
                orig.duration_beats,
            ) {
                updated = true;
            }
        }
        if updated {
            let label = if origs.len() == 1 {
                "Move MIDI Note"
            } else {
                "Move MIDI Notes"
            };
            let new_first_pitch = (first_orig.pitch as i32 + applied_pitch)
                .clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
            let new_first_start = (first_orig.start_beat + applied_beats).max(0.0);
            self.record_undo(
                label,
                before,
                FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch: first_orig.pitch,
                    start_beat: first_orig.start_beat,
                    note_indices: affected_indices.clone(),
                },
                FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch: new_first_pitch,
                    start_beat: new_first_start,
                    note_indices: affected_indices,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    /// Context-aware Delete (`Backspace` / `Delete` / Edit menu / Context menu):
    /// deletes selected MIDI notes, active time-range selection, or selected clip(s).
    pub fn delete_selection(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        if self.active_panel == ActivePanel::ClipDetail {
            if let Some((tid, cid, midx)) = self.selected_warp_marker {
                self.delete_audio_warp_marker(tid, cid, midx, cx);
                return;
            }
            if !self.selected_note_indices.is_empty() {
                self.delete_selected_midi_note(cx);
                return;
            }
        }
        if let Some(sel) = self.time_selection.filter(|s| s.is_range()) {
            if sel.lane.is_some() {
                self.delete_lane_selection(sel, cx);
                return;
            }
            let track_ids = self.time_selection_track_ids(&sel);
            let before = self.project.clone();
            let mut clips_changed = false;
            let mut automation_changed = false;
            for &tid in &track_ids {
                clips_changed |= self.project.delete_track_range(tid, sel.start(), sel.end());
                automation_changed |=
                    self.project
                        .clear_track_automation(tid, sel.start(), sel.end());
            }
            if clips_changed || automation_changed {
                self.time_selection = Some(TimeSelection::point(sel.track_id, sel.start()));
                self.selected_clips
                    .retain(|&(tid, cid)| self.project.clip(tid, cid).is_some());
                self.selected_note_indices.clear();
                self.record_undo(
                    "Delete Selection",
                    before,
                    FocusTarget::Track {
                        track_id: sel.track_id,
                    },
                    FocusTarget::Track {
                        track_id: sel.track_id,
                    },
                    HashMap::new(),
                    HashMap::new(),
                );
                self.sync_engine();
                cx.notify();
                return;
            }
        }
        if !self.selected_clips.is_empty() || self.project.selected_clip.is_some() {
            if self.track_selection_active {
                self.delete_track(self.project.selected_track, cx);
                return;
            }
            self.delete_selected_clips(cx);
        } else if self.track_selection_active {
            self.delete_track(self.project.selected_track, cx);
        } else if !self.selected_note_indices.is_empty() {
            self.delete_selected_midi_note(cx);
        }
    }

    /// Delete all currently selected clips in a single undoable action.
    pub fn delete_selected_clips(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(TrackId, ClipId)> = if !self.selected_clips.is_empty() {
            self.selected_clips.iter().copied().collect()
        } else if let Some(sel) = self.project.selected_clip {
            vec![sel]
        } else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let first_track = targets[0].0;
        let before = self.project.clone();
        let mut removed = 0usize;
        for (tid, cid) in targets {
            if self.project.remove_clip(tid, cid) {
                removed += 1;
            }
        }
        if removed > 0 {
            self.selected_clips.clear();
            self.selected_note_indices.clear();
            let label = if removed == 1 {
                "Delete Clip"
            } else {
                "Delete Clips"
            };
            self.record_undo(
                label,
                before,
                FocusTarget::Track {
                    track_id: first_track,
                },
                FocusTarget::Track {
                    track_id: first_track,
                },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_engine();
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Default length for a newly drawn note: the snap step, or the visible grid
    /// division when snapping is off.
    fn detail_default_note_len(&self) -> f64 {
        let snap = self.detail_snap_beats();
        if snap > 0.0 {
            snap
        } else {
            self.detail_grid_step()
        }
    }

    /// Begin drawing a new MIDI note at `(pitch, start_beat)` and stretching its duration as the user drags.
    pub fn start_draw_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        pitch: u8,
        start_beat: f64,
        start_x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let note_len = self.detail_default_note_len();
        self.begin_drag_undo(
            "Add MIDI Note",
            FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch,
                start_beat,
                note_indices: Vec::new(),
            },
        );
        if let Some(idx) = self.project.add_midi_note(
            track_id,
            clip_id,
            MidiNote {
                pitch,
                velocity: 100,
                start_beat,
                duration_beats: note_len,
                probability: 1.0,
            },
        ) {
            self.selected_note_indices.clear();
            self.selected_note_indices.insert(idx);
            self.drag_state = Some(DragState::DrawMidiNote {
                track_id,
                clip_id,
                note_idx: idx,
                pitch,
                start_beat,
                start_x,
            });
            self.notify_clip_detail(cx);
        } else {
            self.pending_drag_undo = None;
        }
    }

    /// Begin a marquee selection drag in the Piano Roll.
    pub fn start_marquee_select_notes(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        pos: Point<Pixels>,
        additive: bool,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = ActivePanel::ClipDetail;
        if additive {
            self.drag_marquee_orig_notes = self.selected_note_indices.clone();
        } else {
            self.drag_marquee_orig_notes.clear();
            self.selected_note_indices.clear();
        }
        self.drag_state = Some(DragState::MarqueeSelectNotes {
            track_id,
            clip_id,
            start_x: pos.x,
            start_y: pos.y,
            current_x: pos.x,
            current_y: pos.y,
            additive,
            has_dragged: false,
        });
        self.notify_clip_detail(cx);
    }

    /// Send an immediate live MIDI event (NoteOn / NoteOff) to `track_id`'s instrument chain.
    pub fn send_live_midi(&mut self, track_id: TrackId, event: MidiEventKind) {
        if let Some(ref mut eng) = self.engine {
            eng.send(EngineCommand::LiveMidiEvent { track_id, event });
        }
    }

    /// Press a piano key on the left piano keyboard to audition it via live MIDI (supports glissando drag).
    pub fn start_piano_audition(&mut self, track_id: TrackId, pitch: u8, cx: &mut Context<Self>) {
        self.active_panel = ActivePanel::ClipDetail;
        self.send_live_midi(
            track_id,
            MidiEventKind::NoteOn {
                channel: 0,
                note: pitch,
                velocity: 100,
            },
        );
        self.drag_state = Some(DragState::AuditionPianoKey {
            track_id,
            active_pitch: pitch,
        });
        self.notify_clip_detail(cx);
    }

    /// Pitch currently being auditioned on the piano roll keyboard, if any.
    #[inline]
    pub fn active_audition_pitch(&self) -> Option<u8> {
        match self.drag_state {
            Some(DragState::AuditionPianoKey { active_pitch, .. }) => Some(active_pitch),
            _ => None,
        }
    }

    fn center_piano_roll_on_clip(&mut self, track_id: TrackId, clip_id: ClipId) {
        let Some(clip) = self.project.clip(track_id, clip_id) else {
            return;
        };
        let ClipKind::Midi(midi) = &clip.kind else {
            return;
        };
        let center_pitch = if midi.notes.is_empty() {
            64u8 // E4
        } else {
            let (lo, hi) = midi.notes.iter().fold((MAX_PITCH, MIN_PITCH), |(a, b), n| {
                (a.min(n.pitch), b.max(n.pitch))
            });
            ((lo as u16 + hi as u16) / 2) as u8
        };
        let row = (MAX_PITCH.saturating_sub(center_pitch)) as f32;
        let target_y = (row * PIANO_ROW_H - 65.0).max(0.0);
        let _ = self.set_piano_roll_scroll_y(target_y);
    }

    #[allow(dead_code)]
    pub fn add_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note: MidiNote,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if let Some(idx) = self.project.add_midi_note(track_id, clip_id, note) {
            self.selected_note_indices.clear();
            self.selected_note_indices.insert(idx);
            let focus_before = FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch: note.pitch,
                start_beat: note.start_beat,
                note_indices: Vec::new(),
            };
            let focus_after = FocusTarget::MidiNote {
                track_id,
                clip_id,
                pitch: note.pitch,
                start_beat: note.start_beat,
                note_indices: vec![idx],
            };
            self.record_undo(
                "Add MIDI Note",
                before,
                focus_before,
                focus_after,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn delete_midi_note(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        note_idx: usize,
        cx: &mut Context<Self>,
    ) {
        self.delete_midi_notes(track_id, clip_id, &[note_idx], cx);
    }

    pub fn delete_midi_notes(
        &mut self,
        track_id: TrackId,
        clip_id: ClipId,
        indices: &[usize],
        cx: &mut Context<Self>,
    ) {
        if indices.is_empty() {
            return;
        }
        let mut sorted: Vec<usize> = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();

        let anchor_note = self.project.clip(track_id, clip_id).and_then(|c| {
            if let ClipKind::Midi(m) = &c.kind {
                sorted.first().and_then(|&i| m.notes.get(i).copied())
            } else {
                None
            }
        });

        let before = self.project.clone();
        let mut removed_any = false;
        // Remove in descending index order so earlier indices stay valid.
        for &idx in sorted.iter().rev() {
            if self.project.remove_midi_note(track_id, clip_id, idx) {
                removed_any = true;
            }
        }
        if removed_any {
            self.selected_note_indices.clear();
            let (focus_before, focus_after) = match anchor_note {
                Some(n) => (
                    FocusTarget::MidiNote {
                        track_id,
                        clip_id,
                        pitch: n.pitch,
                        start_beat: n.start_beat,
                        note_indices: sorted.clone(),
                    },
                    FocusTarget::MidiNote {
                        track_id,
                        clip_id,
                        pitch: n.pitch,
                        start_beat: n.start_beat,
                        note_indices: Vec::new(),
                    },
                ),
                None => (
                    FocusTarget::Clip {
                        track_id,
                        clip_id,
                        start_beat: 0.0,
                    },
                    FocusTarget::Clip {
                        track_id,
                        clip_id,
                        start_beat: 0.0,
                    },
                ),
            };
            let label = if sorted.len() == 1 {
                "Delete MIDI Note"
            } else {
                "Delete MIDI Notes"
            };
            self.record_undo(
                label,
                before,
                focus_before,
                focus_after,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
            self.notify_clip_detail(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn delete_selected_midi_note(&mut self, cx: &mut Context<Self>) {
        if let Some((track_id, clip_id)) = self.project.selected_clip {
            if !self.selected_note_indices.is_empty() {
                let indices: Vec<usize> = self.selected_note_indices.iter().copied().collect();
                self.delete_midi_notes(track_id, clip_id, &indices, cx);
            }
        }
    }

    /// Snapshot all currently selected notes in `(track_id, clip_id)` at drag start
    /// so multi-note moves and resizes preserve relative offsets and durations.
    pub fn snapshot_selected_notes_for_drag(&mut self, track_id: TrackId, clip_id: ClipId) {
        self.drag_orig_notes.clear();
        if let Some(clip) = self.project.clip(track_id, clip_id) {
            if let ClipKind::Midi(midi) = &clip.kind {
                for &idx in &self.selected_note_indices {
                    if let Some(&note) = midi.notes.get(idx) {
                        self.drag_orig_notes.push((idx, note));
                    }
                }
            }
        }
    }

    /// Schedule the next vsync-locked playback frame, capped to ~60 FPS on
    /// 120 Hz ProMotion displays (every vsync on 60 Hz displays).
    fn schedule_next_playback_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay_active() || self.next_frame_scheduled || !self.transport.is_playing {
            return;
        }
        self.next_frame_scheduled = true;
        self.profile_mark_frame_demand();
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.next_frame_scheduled = false;
                if !this.transport.is_playing || this.overlay_active() {
                    return;
                }
                if this.last_playback_frame.elapsed() >= Duration::from_millis(14) {
                    this.last_playback_frame = Instant::now();
                    this.notify_transport(cx);
                    this.notify_arrangement(cx);
                    this.notify_clip_detail(cx);
                    this.notify_mixer(cx);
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
        self.track_selection_active = true;
        let left_clip_detail = self.active_panel != ActivePanel::Arrangement;
        self.active_panel = ActivePanel::Arrangement;
        let had_notes = !self.selected_note_indices.is_empty();
        self.selected_note_indices.clear();

        let prev_clip_count = self.selected_clips.len();
        self.selected_clips.retain(|(tid, _)| *tid == track_id);
        let cleared_other_clips = self.selected_clips.len() != prev_clip_count;

        let cleared_detail_clip = if self
            .project
            .selected_clip
            .is_some_and(|(tid, _)| tid != track_id)
        {
            self.project.selected_clip = None;
            true
        } else {
            false
        };

        let cleared_time_sel = self.time_selection.take().is_some();

        if self.project.selected_track != track_id
            || cleared_other_clips
            || cleared_detail_clip
            || cleared_time_sel
            || left_clip_detail
            || had_notes
        {
            self.project.selected_track = track_id;
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
            self.notify_mixer(cx);
            self.notify_devices(cx);
        }
    }

    pub fn select_track_in(
        &mut self,
        track_id: TrackId,
        location: RenameLocation,
        cx: &mut Context<Self>,
    ) {
        self.last_rename_location = location;
        self.select_track(track_id, cx);
    }

    /// Hide any active thin highlight line / time-range selection.
    pub fn clear_time_selection(&mut self, cx: &mut Context<Self>) {
        if self.time_selection.is_some() {
            self.time_selection = None;
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
        }
    }

    /// Request in-place rename for the currently selected track (or return track).
    /// Safe to invoke from global keybindings / native menu bar without re-borrowing `Window`.
    pub fn request_rename_selected_track(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.pending_unsaved_action.is_some() {
            return;
        }
        let track_id = self.project.selected_track;
        let location = self.last_rename_location;
        self.request_rename_track(track_id, location, cx);
    }

    /// Queue an in-place rename for `track_id` at `location`, materialized on the next render frame.
    pub fn request_rename_track(
        &mut self,
        track_id: TrackId,
        location: RenameLocation,
        cx: &mut Context<Self>,
    ) {
        if track_id == Project::MASTER_ID || self.project.track(track_id).is_none() {
            return;
        }
        self.last_rename_location = location;
        self.project.selected_track = track_id;
        self.pending_rename = Some((track_id, location));
        cx.notify();
    }

    /// Start in-place renaming of an Audio, MIDI, or Return track immediately using `window`.
    pub fn begin_rename_track(
        &mut self,
        track_id: TrackId,
        location: RenameLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if track_id == Project::MASTER_ID {
            return;
        }
        let Some(current_name) = self.project.track(track_id).map(|t| t.name.clone()) else {
            return;
        };

        if let Some(existing) = &self.renaming_track {
            if existing.track_id == track_id && existing.location == location {
                existing.input.update(cx, |state, cx| {
                    state.focus(window, cx);
                });
                return;
            }
        }
        if self.renaming_track.is_some() {
            self.commit_rename_track_without_window(cx);
        }

        self.open_routing_menu = None;
        self.last_rename_location = location;
        self.project.selected_track = track_id;
        match location {
            RenameLocation::Arrangement => self.scroll_arrangement_to_track(track_id),
            RenameLocation::Mixer => self.scroll_mixer_to_track(track_id),
        }

        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_value(current_name, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
        });

        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.commit_rename_track(window, cx);
                }
                InputEvent::Change | InputEvent::Focus => {}
            },
        );

        self.renaming_track = Some(TrackRenameState {
            track_id,
            location,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Commit the active in-place rename (if any) and restore focus to the DAW workspace.
    pub fn commit_rename_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.renaming_track.take() else {
            return;
        };
        let raw = state.input.read(cx).value().to_string();
        self.apply_track_rename(state.track_id, raw, cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn commit_rename_track_without_window(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.renaming_track.take() else {
            return;
        };
        let raw = state.input.read(cx).value().to_string();
        self.apply_track_rename(state.track_id, raw, cx);
    }

    /// Cancel the active in-place rename without modifying the track name.
    pub fn cancel_rename_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming_track.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn apply_track_rename(&mut self, track_id: TrackId, new_name: String, cx: &mut Context<Self>) {
        let before = self.project.clone();
        if self.project.rename_track(track_id, new_name) {
            let focus = FocusTarget::Track { track_id };
            self.record_undo(
                "Rename Track",
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
            cx.notify();
        }
    }

    pub fn add_track(&mut self, kind: TrackKind, cx: &mut Context<Self>) {
        let before = self.project.clone();
        let prev_track = self.project.selected_track;
        let new_id = self.project.add_track(kind, None);
        self.selected_clips.clear();
        self.project.selected_clip = None;
        self.time_selection = None;
        self.selected_note_indices.clear();
        self.track_selection_active = new_id != Project::MASTER_ID;
        self.active_panel = ActivePanel::Arrangement;
        self.record_undo(
            "Add Track",
            before,
            FocusTarget::Track {
                track_id: prev_track,
            },
            FocusTarget::Track { track_id: new_id },
            HashMap::new(),
            HashMap::new(),
        );
        self.sync_engine();
        self.notify_all(cx);
    }

    pub fn delete_track(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        if track_id == Project::MASTER_ID {
            return;
        }
        if self
            .renaming_track
            .as_ref()
            .is_some_and(|r| r.track_id == track_id)
        {
            self.renaming_track = None;
        }
        if self.pending_rename.is_some_and(|(id, _)| id == track_id) {
            self.pending_rename = None;
        }
        let before = self.project.clone();
        let device_ids: Vec<DeviceId> = self
            .project
            .track(track_id)
            .map(|t| t.devices.iter().map(|d| d.id).collect())
            .unwrap_or_default();
        let dev_before = self.capture_device_states(&device_ids);

        for dev_id in &device_ids {
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::RemoveDevice {
                    track_id,
                    device_id: *dev_id,
                });
            }
            if let Some(mut inst) = self.plugin_instances.remove(dev_id) {
                inst.close_editor();
            }
            self.unloaded_device_states.remove(dev_id);
        }
        if self.project.remove_track(track_id) {
            self.selected_clips.retain(|&(tid, _)| tid != track_id);
            if self.time_selection.is_some_and(|s| s.track_id == track_id) {
                self.time_selection = None;
            }
            if self.project.selected_clip.is_some_and(|(tid, _)| tid == track_id) {
                self.project.selected_clip = None;
            }
            self.selected_note_indices.clear();
            if self
                .open_automation_menu
                .as_ref()
                .is_some_and(|m| m.track_id == track_id)
            {
                self.open_automation_menu = None;
            }
            if self
                .open_routing_menu
                .as_ref()
                .is_some_and(|m| m.track_id == track_id)
            {
                self.open_routing_menu = None;
            }
            self.automation_picks.remove(&track_id);
            let next_track = self.project.selected_track;
            self.track_selection_active = next_track != Project::MASTER_ID;
            self.record_undo(
                "Delete Track",
                before,
                FocusTarget::Track { track_id },
                FocusTarget::Track {
                    track_id: next_track,
                },
                dev_before,
                HashMap::new(),
            );
            self.sync_engine();
            self.notify_all(cx);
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
        let before = self.project.clone();
        if self.project.reorder_track(from_idx, to_idx) {
            let focus = FocusTarget::Track {
                track_id: dragged_id,
            };
            self.record_undo(
                "Reorder Track",
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_engine();
            self.notify_all(cx);
        }
    }

    pub fn set_track_volume(&mut self, track_id: TrackId, volume: f32, cx: &mut Context<Self>) {
        let clamped = volume.clamp(0.0, MAX_VOLUME);
        if let Some(track) = self.project.track_mut(track_id) {
            if (track.volume - clamped).abs() < 1e-6 {
                return;
            }
            track.volume = clamped;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetVolume {
                    track_id,
                    volume: clamped,
                });
            }
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn reset_track_volume(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let Some(current) = self.project.track(track_id).map(|t| t.volume) else {
            return;
        };
        if (current - 1.0).abs() < 1e-5 {
            return;
        }
        let before = self.project.clone();
        self.set_track_volume(track_id, 1.0, cx);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(
            "Reset Volume",
            before,
            focus.clone(),
            focus,
            HashMap::new(),
            HashMap::new(),
        );
    }

    pub fn set_track_pan(&mut self, track_id: TrackId, pan: f32, cx: &mut Context<Self>) {
        let clamped = pan.clamp(-1.0, 1.0);
        if let Some(track) = self.project.track_mut(track_id) {
            if (track.pan - clamped).abs() < 1e-6 {
                return;
            }
            track.pan = clamped;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetPan {
                    track_id,
                    pan: clamped,
                });
            }
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn reset_track_pan(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let Some(current) = self.project.track(track_id).map(|t| t.pan) else {
            return;
        };
        if current.abs() < 1e-5 {
            return;
        }
        let before = self.project.clone();
        self.set_track_pan(track_id, 0.0, cx);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(
            "Reset Pan",
            before,
            focus.clone(),
            focus,
            HashMap::new(),
            HashMap::new(),
        );
    }

    pub fn toggle_mute(&mut self, track_id: TrackId, cx: &mut Context<Self>) {
        let before = self.project.clone();
        if let Some(track) = self.project.track_mut(track_id) {
            track.muted = !track.muted;
            let muted = track.muted;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetMute { track_id, muted });
            }
            let focus = FocusTarget::Track { track_id };
            self.record_undo(
                "Toggle Mute",
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
        }
    }

    pub fn toggle_solo(&mut self, track_id: TrackId, additive: bool, cx: &mut Context<Self>) {
        let before = self.project.clone();
        let changes = self.project.toggle_solo(track_id, additive);
        if changes.is_empty() {
            return;
        }
        if let Some(ref mut eng) = self.engine {
            for (tid, soloed) in changes {
                eng.send(EngineCommand::SetSolo {
                    track_id: tid,
                    soloed,
                });
            }
        }
        let focus = FocusTarget::Track { track_id };
        self.record_undo(
            "Toggle Solo",
            before,
            focus.clone(),
            focus,
            HashMap::new(),
            HashMap::new(),
        );
        self.notify_mixer(cx);
        self.notify_arrangement(cx);
    }

    pub fn toggle_armed(&mut self, track_id: TrackId, additive: bool, cx: &mut Context<Self>) {
        // If actively recording, drain any audio/MIDI captured up to this instant before punch-in/out.
        if self.recording.is_some() {
            self.drain_recording_buffers();
        }
        let before = self.project.clone();
        let changes = self.project.toggle_armed(track_id, additive);
        if changes.is_empty() {
            return;
        }
        if let Some(ref mut eng) = self.engine {
            for &(tid, armed) in &changes {
                eng.send(EngineCommand::SetArmed {
                    track_id: tid,
                    armed,
                });
            }
            if let Some(err) = eng.update_audio_inputs(&self.project) {
                self.status_message = Some(format!("Audio input error: {err}"));
            }
        }

        // Punch tracks in or out dynamically if global recording is active (Ableton Live behavior).
        if self.recording.is_some() {
            let sr = self.transport.sample_rate.max(1);
            let bpm = self.project.bpm.max(1.0);
            let now_sample = self.transport.sample_position;
            let now_beat =
                samples_to_beats(now_sample, sr as f64, bpm).max(self.current_playhead_beat());

            let mut punched_out = Vec::new();
            if let Some(ref mut session) = self.recording {
                for &(tid, armed) in &changes {
                    if !armed {
                        if let Some(take) = session.tracks.remove(&tid) {
                            session.take_counter += 1;
                            punched_out.push((take, session.take_counter));
                        }
                    } else if !session.tracks.contains_key(&tid) {
                        if let Some(track) = self.project.track(tid) {
                            if let Some(take) = Self::start_track_take(
                                &self.project,
                                track,
                                now_sample,
                                now_beat,
                                sr,
                            ) {
                                session.tracks.insert(tid, take);
                            }
                        }
                    }
                }
            }
            let mut committed_any = false;
            for (take, idx) in punched_out {
                if self.commit_track_take(take, now_beat, idx).is_some() {
                    committed_any = true;
                }
            }
            if committed_any {
                if let Some(ref mut session) = self.recording {
                    session.committed_any = true;
                }
                if let Some(ref mut eng) = self.engine {
                    eng.sync_project(&self.project);
                }
            }
            self.sync_overlay_monitoring();
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
            return;
        }

        if !self.transport.is_playing && !self.has_any_monitoring_track() {
            self.meters = MeterSnapshot::default();
        }
        let focus = FocusTarget::Track { track_id };
        self.record_undo(
            "Toggle Record Arm",
            before,
            focus.clone(),
            focus,
            HashMap::new(),
            HashMap::new(),
        );
        self.sync_overlay_monitoring();
        self.notify_mixer(cx);
        self.notify_arrangement(cx);
        self.notify_transport(cx);
    }

    pub fn set_monitor_mode(
        &mut self,
        track_id: TrackId,
        monitor: MonitorMode,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        if let Some(track) = self.project.track_mut(track_id) {
            if track.routing.monitor == monitor {
                return;
            }
            track.routing.monitor = monitor;
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetMonitorMode { track_id, monitor });
                if let Some(err) = eng.update_audio_inputs(&self.project) {
                    self.status_message = Some(format!("Audio input error: {err}"));
                }
            }
            let focus = FocusTarget::Track { track_id };
            self.record_undo(
                "Change Monitor Mode",
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_overlay_monitoring();
            self.notify_mixer(cx);
            self.notify_arrangement(cx);
            self.notify_transport(cx);
        }
    }

    pub fn update_track_routing(
        &mut self,
        track_id: TrackId,
        label: &'static str,
        mutate: impl FnOnce(&mut TrackRouting),
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
        let updated = if let Some(track) = self.project.track_mut(track_id) {
            let prev = track.routing.clone();
            mutate(&mut track.routing);
            if track.routing == prev {
                None
            } else {
                Some(track.routing.clone())
            }
        } else {
            None
        };
        let was_menu_open = self.open_routing_menu.take().is_some();
        if let Some(routing) = updated {
            if let Some(ref mut eng) = self.engine {
                if let Some(err) = eng.update_audio_inputs(&self.project) {
                    self.status_message = Some(format!("Audio input error: {err}"));
                }
                let audio_in_slot = eng.resolve_audio_in_slot(&routing.audio_in);
                let midi_in_port = eng.resolve_midi_in_port(&routing.midi_in);
                let midi_out_port = eng.resolve_midi_out_port(&routing.midi_out);
                eng.send(EngineCommand::SetTrackRouting(Box::new(
                    daw_core::SetTrackRoutingPayload {
                        track_id,
                        routing: daw_core::RtTrackRouting::from(&routing),
                        audio_in_slot,
                        midi_in_port,
                        midi_out_port,
                    },
                )));
            }
            let focus = FocusTarget::Track { track_id };
            self.record_undo(
                label,
                before,
                focus.clone(),
                focus,
                HashMap::new(),
                HashMap::new(),
            );
        }
        self.sync_overlay_monitoring();
        if was_menu_open {
            cx.notify();
        } else {
            self.notify_mixer(cx);
            self.notify_transport(cx);
        }
    }

    pub fn open_routing_dropdown(
        &mut self,
        track_id: TrackId,
        kind: RoutingMenuKind,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.open_routing_menu {
            if existing.track_id == track_id && existing.kind == kind {
                self.open_routing_menu = None;
                cx.notify();
                return;
            }
        }
        if kind == RoutingMenuKind::AudioInType {
            self.audio_input_devices = AudioEngine::list_input_devices();
        }
        self.open_routing_menu = Some(RoutingMenuState {
            track_id,
            kind,
            anchor,
        });
        cx.notify();
    }

    pub fn close_routing_dropdown(&mut self, cx: &mut Context<Self>) {
        if self.open_routing_menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn toggle_mixer_io(&mut self, cx: &mut Context<Self>) {
        self.show_mixer_io = !self.show_mixer_io;
        let max_x = self.max_mixer_scroll_x();
        self.mixer_scroll_x = self.mixer_scroll_x.clamp(0.0, max_x);
        if self.open_routing_menu.take().is_some() {
            cx.notify();
        } else {
            self.notify_mixer(cx);
        }
    }

    pub fn toggle_mixer_devices(&mut self, cx: &mut Context<Self>) {
        self.show_mixer_devices = !self.show_mixer_devices;
        let max_x = self.max_mixer_scroll_x();
        self.mixer_scroll_x = self.mixer_scroll_x.clamp(0.0, max_x);
        self.notify_mixer(cx);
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
                if (send.amount - clamped).abs() < 1e-6 {
                    return;
                }
                send.amount = clamped;
            } else {
                return;
            }
            if let Some(ref mut eng) = self.engine {
                eng.send(EngineCommand::SetSend {
                    track_id,
                    return_id,
                    amount: clamped,
                });
            }
            self.notify_mixer(cx);
        }
    }

    pub fn reset_send(&mut self, track_id: TrackId, return_id: TrackId, cx: &mut Context<Self>) {
        let current = self
            .project
            .track(track_id)
            .and_then(|t| t.sends.iter().find(|s| s.return_id == return_id))
            .map(|s| s.amount);
        if current.is_none_or(|v| v.abs() < 1e-5) {
            return;
        }
        let before = self.project.clone();
        self.set_send(track_id, return_id, 0.0, cx);
        let focus = FocusTarget::Track { track_id };
        self.record_undo(
            "Reset Send",
            before,
            focus.clone(),
            focus,
            HashMap::new(),
            HashMap::new(),
        );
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
                        .add_filter(
                            "Audio",
                            &["wav", "aiff", "aif", "flac", "mp3", "ogg", "m4a"],
                        )
                        .pick_file()?;
                    let file_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "Audio Clip".to_string());
                    let loaded = load_audio_file(&path);
                    Some((path, file_name, loaded))
                })
                .await;

            if let Some((path, file_name, load_res)) = result {
                let _ = this.update(cx, |app, cx| match load_res {
                    Ok(buffer) => {
                        let buffer = app
                            .project
                            .find_cached_audio_buffer(&path)
                            .unwrap_or_else(|| Arc::new(buffer));
                        let before = app.project.clone();
                        let length_beats = (buffer.duration_secs() * bpm / 60.0).max(0.25);
                        if let Some(cid) = app.project.add_clip(
                            track_id,
                            file_name.clone(),
                            start_beat,
                            length_beats,
                            ClipKind::Audio(AudioClip::new(buffer, file_name, Some(path))),
                        ) {
                            app.schedule_audio_clip_render(track_id, cid, Duration::ZERO);
                            app.sync_detail_zoom_limits();
                            app.record_undo(
                                "Add Audio Clip",
                                before,
                                FocusTarget::Track { track_id },
                                FocusTarget::Clip {
                                    track_id,
                                    clip_id: cid,
                                    start_beat,
                                },
                                HashMap::new(),
                                HashMap::new(),
                            );
                        }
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

    /// Create a 4-bar MIDI clip with a musical Cmaj7 -> Am7 -> Fmaj7 -> G7 pattern.
    pub fn add_midi_clip(&mut self, track_id: TrackId, start_beat: f64, cx: &mut Context<Self>) {
        let before = self.project.clone();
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
                    probability: 1.0,
                });
            }
        }
        if let Some(cid) = self.project.add_clip(
            track_id,
            "MIDI Clip (4 Bars)",
            start_beat,
            16.0,
            ClipKind::Midi(MidiClip::new(notes)),
        ) {
            self.center_piano_roll_on_clip(track_id, cid);
            self.record_undo(
                "Add MIDI Clip",
                before,
                FocusTarget::Track { track_id },
                FocusTarget::Clip {
                    track_id,
                    clip_id: cid,
                    start_beat,
                },
                HashMap::new(),
                HashMap::new(),
            );
        }
        self.sync_engine();
        self.notify_all(cx);
    }

    pub fn remove_clip(&mut self, track_id: TrackId, clip_id: ClipId, cx: &mut Context<Self>) {
        let start_beat = self
            .project
            .clip(track_id, clip_id)
            .map(|c| c.start_beat)
            .unwrap_or(0.0);
        let before = self.project.clone();
        if self.project.remove_clip(track_id, clip_id) {
            self.selected_note_indices.clear();
            self.record_undo(
                "Delete Clip",
                before,
                FocusTarget::Clip {
                    track_id,
                    clip_id,
                    start_beat,
                },
                FocusTarget::Track { track_id },
                HashMap::new(),
                HashMap::new(),
            );
            self.sync_track_clips_only(track_id);
            self.notify_arrangement(cx);
            self.notify_clip_detail(cx);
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
                        let before = app.project.clone();
                        if let Some(cid) = app.project.add_clip(
                            track_id,
                            file_name,
                            start_beat,
                            loaded.length_beats,
                            ClipKind::Midi(loaded.clip),
                        ) {
                            app.center_piano_roll_on_clip(track_id, cid);
                            app.record_undo(
                                "Import MIDI Clip",
                                before,
                                FocusTarget::Track { track_id },
                                FocusTarget::Clip {
                                    track_id,
                                    clip_id: cid,
                                    start_beat,
                                },
                                HashMap::new(),
                                HashMap::new(),
                            );
                        }
                        app.selected_note_indices.clear();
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
                    path: PathBuf,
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
                                    .map(|buffer| DecodedDrop::Audio { path, name, buffer }),
                                TrackKind::Midi => load_midi_file(&path)
                                    .map(|loaded| DecodedDrop::Midi { name, loaded }),
                                _ => Err("cannot drop clips on Return or Master tracks".into()),
                            }
                        })
                        .collect()
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let before = app.project.clone();
                let mut cursor_beat = drop_beat.max(0.0);
                let mut imported = 0usize;
                let mut last_clip: Option<(ClipId, f64)> = None;
                let mut last_err: Option<String> = None;

                for res in decoded {
                    match res {
                        Ok(DecodedDrop::Audio { path, name, buffer }) => {
                            let len_beats = (buffer.duration_secs() * bpm / 60.0).max(0.25);
                            if let Some(cid) = app.project.add_clip(
                                track_id,
                                name.clone(),
                                cursor_beat,
                                len_beats,
                                ClipKind::Audio(AudioClip::new(Arc::new(buffer), name, Some(path))),
                            ) {
                                app.schedule_audio_clip_render(track_id, cid, Duration::ZERO);
                                last_clip = Some((cid, cursor_beat));
                            }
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
                                last_clip = Some((cid, cursor_beat));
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
                    app.selected_note_indices.clear();
                    app.status_message = last_err;
                    let focus_after = match last_clip {
                        Some((clip_id, start_beat)) => FocusTarget::Clip {
                            track_id,
                            clip_id,
                            start_beat,
                        },
                        None => FocusTarget::Track { track_id },
                    };
                    app.record_undo(
                        "Import Clip",
                        before,
                        FocusTarget::Track { track_id },
                        focus_after,
                        HashMap::new(),
                        HashMap::new(),
                    );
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
    // Plugin Hosting (generic over `PluginHost`) & Drag-and-Drop Plugins
    // -------------------------------------------------------------------------

    pub fn rescan_plugins(&mut self, cx: &mut Context<Self>) {
        if self.scanning_plugins {
            return;
        }
        self.scanning_plugins = true;
        let host = self.host.clone();
        let config = self.settings.plugins.clone();
        cx.spawn(async move |this, cx| {
            let mut found = cx
                .background_executor()
                .spawn(async move { host.scan_plugins_with_config(&config) })
                .await;
            found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            let _ = this.update(cx, |app, cx| {
                let had_unloaded = !app.unloaded_device_states.is_empty();
                app.scanned_plugins = Arc::from(found);
                app.scanning_plugins = false;
                // Load project devices that couldn't be instantiated before the catalog
                // was populated (e.g., the last arrangement reopened at launch).
                app.instantiate_missing_devices(&HashMap::new());
                app.profile_mark_frame_demand();
                if had_unloaded {
                    app.notify_all(cx);
                } else if app.settings_open && app.settings_tab == SettingsTab::Plugins {
                    cx.notify();
                } else {
                    app.notify_devices(cx);
                }
            });
        })
        .detach();
    }

    /// Drag-and-drop VST3 / CLAP / AU plugin files/bundles from the OS directly onto
    /// the Devices panel: registers each plugin individually in Settings, adds it to
    /// the catalog, and loads/enables it on the currently selected track.
    pub fn import_dropped_plugins(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let plugin_paths: Vec<PathBuf> = paths.into_iter().filter(|p| is_plugin_path(p)).collect();
        if plugin_paths.is_empty() {
            self.status_message =
                Some("Drop .vst3, .clap, or .component plugins onto the Devices panel".to_string());
            cx.notify();
            return;
        }

        let track_id = self.project.selected_track;
        let mut settings_changed = false;
        for p in &plugin_paths {
            if self.settings.add_individual_plugin(p.clone()) {
                settings_changed = true;
            }
        }
        if settings_changed {
            let _ = self.settings.save_default();
        }

        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let scanned: Vec<Result<Vec<PluginDescriptor>, String>> = cx
                .background_executor()
                .spawn(async move {
                    plugin_paths
                        .into_iter()
                        .map(|p| host.scan_single_plugin(&p).map_err(|e| e.to_string()))
                        .collect()
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let mut added_descs = Vec::new();
                let mut last_err = None;
                for res in scanned {
                    match res {
                        Ok(descs) => added_descs.extend(descs),
                        Err(err) => last_err = Some(err),
                    }
                }

                if added_descs.is_empty() {
                    app.status_message =
                        Some(last_err.unwrap_or_else(|| {
                            "No compatible plugins found in dropped file".into()
                        }));
                    cx.notify();
                    return;
                }

                // Merge into scanned_plugins catalog (deduplicated & sorted)
                let mut merged: Vec<PluginDescriptor> = app.scanned_plugins.to_vec();
                for desc in &added_descs {
                    if !merged.iter().any(|existing| existing.id == desc.id) {
                        merged.push(desc.clone());
                    }
                }
                merged.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                app.scanned_plugins = Arc::from(merged);

                // Instantiate & enable each dropped plugin on the selected track
                for desc in added_descs {
                    app.insert_plugin(track_id, desc, cx);
                }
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

        let plugin_name = descriptor.name.clone();
        match self.host.instantiate(&descriptor, sr, max_block) {
            Ok(mut instance) => {
                let before = self.project.clone();
                let processor = instance.take_processor();
                if let Some(device_id) = self.project.add_device(track_id, descriptor) {
                    if let (Some(eng), Some(proc)) = (self.engine.as_mut(), processor) {
                        eng.send(EngineCommand::InsertDevice {
                            track_id,
                            device_id,
                            processor: proc,
                        });
                    }
                    let dev_after = instance
                        .save_state()
                        .ok()
                        .filter(|b| !b.is_empty())
                        .map(|b| HashMap::from([(device_id, b)]))
                        .unwrap_or_default();
                    self.plugin_instances.insert(device_id, instance);
                    self.record_undo(
                        format!("Add {plugin_name}"),
                        before,
                        FocusTarget::Track { track_id },
                        FocusTarget::Device {
                            track_id,
                            device_id,
                        },
                        HashMap::new(),
                        dev_after,
                    );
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
        let before = self.project.clone();
        let dev_before = self.capture_device_states(&[device_id]);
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
            self.unloaded_device_states.remove(&device_id);
            self.plugin_param_cache.remove(&device_id);
            self.sync_track_automation(track_id);
            self.record_undo(
                "Remove Device",
                before,
                FocusTarget::Device {
                    track_id,
                    device_id,
                },
                FocusTarget::Track { track_id },
                dev_before,
                HashMap::new(),
            );
            cx.notify();
        }
    }

    pub fn toggle_device_bypass(
        &mut self,
        track_id: TrackId,
        device_id: DeviceId,
        cx: &mut Context<Self>,
    ) {
        let before = self.project.clone();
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
                let focus = FocusTarget::Device {
                    track_id,
                    device_id,
                };
                self.record_undo(
                    "Toggle Device Bypass",
                    before,
                    focus.clone(),
                    focus,
                    HashMap::new(),
                    HashMap::new(),
                );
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

    fn sync_track_clips_only(&mut self, track_id: TrackId) {
        let Some(clips) = self.project.track(track_id).map(|t| &t.clips) else {
            return;
        };
        if let Some(ref mut eng) = self.engine {
            eng.sync_track_clips(track_id, clips);
            eng.drain_retired();
        }
    }

    fn sync_tracks_clips_only(&mut self, track_ids: impl IntoIterator<Item = TrackId>) {
        let mut seen = HashSet::new();
        for tid in track_ids {
            if seen.insert(tid) {
                self.sync_track_clips_only(tid);
            }
        }
    }

    #[inline]
    pub fn notify_transport(&self, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        self.panel_transport.update(cx, |_, c| c.notify());
    }

    #[inline]
    pub fn notify_arrangement(&self, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        self.panel_arrangement.update(cx, |_, c| c.notify());
    }

    #[inline]
    pub fn notify_clip_detail(&self, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        self.panel_clip_detail.update(cx, |_, c| c.notify());
    }

    #[inline]
    pub fn notify_mixer(&self, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        self.panel_mixer.update(cx, |_, c| c.notify());
    }

    #[inline]
    pub fn notify_devices(&self, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        self.panel_devices.update(cx, |_, c| c.notify());
    }

    pub fn notify_active_panel(&self, cx: &mut Context<Self>) {
        match self.active_panel {
            ActivePanel::Arrangement => self.notify_arrangement(cx),
            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
        }
    }

    pub fn notify_all(&self, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        self.panel_transport.update(cx, |_, c| c.notify());
        self.panel_arrangement.update(cx, |_, c| c.notify());
        self.panel_clip_detail.update(cx, |_, c| c.notify());
        self.panel_mixer.update(cx, |_, c| c.notify());
        self.panel_devices.update(cx, |_, c| c.notify());
        cx.notify();
    }

    #[inline]
    pub fn overlay_active(&self) -> bool {
        self.overlay
            .borrow()
            .as_ref()
            .is_some_and(LiveOverlay::is_ready)
    }

    #[inline]
    fn needs_ui_tick(&self) -> bool {
        self.recording.is_some()
            || self.detail_needs_follow_playhead()
            || (self.transport.is_playing
                && self
                    .engine
                    .as_ref()
                    .is_some_and(AudioEngine::has_active_midi_out))
    }

    pub fn update_overlay_layout_state(&self) {
        let mut layout = self.overlay_layout.borrow_mut();
        layout.beats_per_bar = self.project.beats_per_bar;
        layout.arr_px_per_beat = self.arrangement_view.px_per_beat;
        layout.arr_scroll_x = self.arrangement_view.scroll_x;
        if self.project.selected_clip.is_none() {
            layout.detail_open = false;
            layout.detail_clip = OverlayRect::default();
        }
        layout.occluded = self.settings_open
            || self.command_palette_open
            || self.pending_unsaved_action.is_some()
            || self.open_routing_menu.is_some()
            || self.open_automation_menu.is_some()
            || self.open_warp_mode_menu.is_some();
        layout.needs_ui_tick = self.needs_ui_tick();
        if self
            .editing_transport
            .as_ref()
            .is_some_and(|e| e.field == TransportEditField::TimePosition)
        {
            layout.time_rect = OverlayRect::default();
        }
        if self
            .editing_transport
            .as_ref()
            .is_some_and(|e| e.field == TransportEditField::BarsPosition)
        {
            layout.bars_rect = OverlayRect::default();
        }
    }

    fn attach_overlay_if_needed(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.overlay_attach_attempted {
            return;
        }
        let Some(ref eng) = self.engine else {
            return;
        };
        self.overlay_attach_attempted = true;
        let (ticks, commits) = match self.profile.as_ref() {
            Some(p) => (Arc::clone(&p.overlay_ticks), Arc::clone(&p.overlay_commits)),
            None => (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0))),
        };
        let (tx, rx) = async_channel::bounded::<()>(2);
        let transport = eng.shared_transport();
        let meters = eng.shared_meters();
        if let Some(overlay) =
            LiveOverlay::attach(window, transport, meters, ticks, commits, Some(tx))
        {
            overlay.set_monitoring_active(self.has_any_monitoring_track());
            *self.overlay.borrow_mut() = Some(overlay);
            if !self.overlay_ui_tick_spawned {
                self.overlay_ui_tick_spawned = true;
                cx.spawn(async move |this, cx| {
                    while rx.recv().await.is_ok() {
                        let _ = this.update(cx, |app, cx| {
                            app.on_overlay_ui_tick(cx);
                        });
                    }
                })
                .detach();
            }
        }
    }

    pub fn wake_overlay(&self) {
        self.update_overlay_layout_state();
        if let Some(ref ov) = *self.overlay.borrow() {
            ov.set_monitoring_active(self.has_any_monitoring_track());
            ov.sync_layout(&self.overlay_layout.borrow());
            ov.wake();
        }
    }

    pub fn wake_overlay_at_sample(&self, start_sample: u64, stop_at_sample: Option<u64>) {
        self.update_overlay_layout_state();
        if let Some(ref ov) = *self.overlay.borrow() {
            ov.set_monitoring_active(self.has_any_monitoring_track());
            ov.sync_layout(&self.overlay_layout.borrow());
            ov.wake_at_sample(start_sample, stop_at_sample);
        }
    }

    pub fn wake_overlay_for_stop(&self, stop_sample: u64) {
        self.update_overlay_layout_state();
        if let Some(ref ov) = *self.overlay.borrow() {
            ov.set_monitoring_active(self.has_any_monitoring_track());
            ov.sync_layout(&self.overlay_layout.borrow());
            ov.wake_for_stop(stop_sample);
        }
    }

    fn sync_overlay_monitoring(&self) {
        if let Some(ref ov) = *self.overlay.borrow() {
            ov.set_monitoring_active(self.has_any_monitoring_track());
        }
    }

    fn on_overlay_ui_tick(&mut self, cx: &mut Context<Self>) {
        if !self.transport.is_playing && self.recording.is_none() {
            return;
        }
        let mut auto_stopped_at: Option<u64> = None;
        if let Some(ref mut eng) = self.engine {
            eng.drain_retired();
            let mut snap = eng.transport();
            if let Some(stop_sample) = self.play_selection_stop_sample {
                if !snap.is_playing && snap.sample_position >= stop_sample {
                    auto_stopped_at = Some(snap.sample_position);
                }
            }
            snap.is_playing = self.transport.is_playing;
            snap.is_recording = self.recording.is_some();
            self.transport = snap;
            eng.flush_midi_out();
        }
        if let Some(stop_sample) = auto_stopped_at {
            self.handle_engine_auto_stop(stop_sample, cx);
            return;
        }
        let mut notify_arr = false;
        let mut notify_det = false;
        if self.recording.is_some() {
            self.drain_recording_buffers();
            notify_arr = true;
            notify_det = self.project.selected_clip.is_some();
        }
        self.playhead_samples = self.playhead_clock.sync(&self.transport, Instant::now());
        if let Some(stop_sample) = self.play_selection_stop_sample {
            self.playhead_samples = self.playhead_samples.min(stop_sample as f64);
        }
        if self.follow_clip_detail_playhead() {
            notify_det = true;
        }
        if notify_arr {
            self.notify_arrangement(cx);
        }
        if notify_det {
            self.notify_clip_detail(cx);
        }
    }

    pub fn panel_sync_canvas(
        app: &DawApp<H>,
        is_root: bool,
        _cx: &Context<DawApp<H>>,
    ) -> AnyElement {
        let overlay = Rc::clone(&app.overlay);
        let layout_rc = Rc::clone(&app.overlay_layout);
        let sink = app.profile.as_ref().map(|p| p.timing_sink());
        canvas(
            |_, _, _| {},
            move |_bounds, _, _w, _cx| {
                if let Some(ref ov) = *overlay.borrow() {
                    let layout = layout_rc.borrow();
                    ov.sync_layout(&layout);
                }
                if let Some(ref sink) = sink {
                    sink.finish_paint(is_root);
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    // -------------------------------------------------------------------------
    // Root Pointer Drag Handling
    // -------------------------------------------------------------------------

    fn handle_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag_state else {
            return;
        };
        self.update_snap_bypass(&ev.modifiers);
        if self.handle_automation_drag_move(drag, ev.position, cx) {
            return;
        }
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
                let new_val =
                    (start_val + (delta / length.max(1.0)) * MAX_VOLUME).clamp(0.0, MAX_VOLUME);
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
                start_scroll_x,
                has_dragged,
                ..
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                if !has_dragged {
                    if f32::from(ev.position.x - start_x).abs() < DRAG_THRESHOLD_PX {
                        return;
                    }
                }
                self.drag_state = Some(DragState::MoveClip {
                    track_id,
                    clip_id,
                    start_beat,
                    start_x,
                    start_scroll_x,
                    current_x: ev.position.x,
                    has_dragged: true,
                });
                let updated = self.apply_move_clip(
                    track_id,
                    clip_id,
                    start_beat,
                    start_x,
                    start_scroll_x,
                    ev.position.x,
                );
                let lx = self.arrangement_view.local_x(ev.position.x);
                let near_edge =
                    edge_autoscroll_velocity(lx, 0.0, self.arrangement_view.width(), 32.0).abs()
                        > 0.0;
                if updated || near_edge {
                    self.notify_arrangement(cx);
                }
            }
            DragState::MarqueeSelectClips {
                start_content_x,
                start_content_y,
                start_window_x,
                start_window_y,
                anchor_track_id,
                additive,
                has_dragged,
                ..
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                let dx = f32::from(ev.position.x - start_window_x).abs();
                let dy = f32::from(ev.position.y - start_window_y).abs();
                let dragged = has_dragged || dx >= DRAG_THRESHOLD_PX || dy >= DRAG_THRESHOLD_PX;
                self.drag_state = Some(DragState::MarqueeSelectClips {
                    start_content_x,
                    start_content_y,
                    start_window_x,
                    start_window_y,
                    current_window_x: ev.position.x,
                    current_window_y: ev.position.y,
                    anchor_track_id,
                    additive,
                    has_dragged: dragged,
                });
                if dragged {
                    self.apply_marquee_select_clips(
                        start_content_x,
                        start_content_y,
                        ev.position.x,
                        ev.position.y,
                        additive,
                    );
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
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
                let snap = self.arrangement_snap_beats();
                let delta_beats = (dx / self.arrangement_view.px_per_beat.max(1.0)) as f64;
                let snapped_len =
                    snap_to_grid(orig_length_beats + delta_beats, snap).max(min_length(snap));
                if self
                    .project
                    .resize_clip(track_id, clip_id, orig_start_beat, snapped_len)
                {
                    self.sync_time_selection_to_selected_clips_silent();
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
            }
            DragState::ResizeClipLeft {
                track_id,
                clip_id,
                orig_start_beat,
                orig_length_beats,
                orig_offset,
                orig_loop_length_beats,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let snap = self.arrangement_snap_beats();
                let min_len = min_length(snap);
                let delta_beats = (dx / self.arrangement_view.px_per_beat.max(1.0)) as f64;
                let orig_end = orig_start_beat + orig_length_beats;
                let max_start = (orig_end - min_len).max(0.0);
                let mut new_start =
                    snap_to_grid(orig_start_beat + delta_beats, snap).clamp(0.0, max_start);
                let is_unlooped = (orig_length_beats - orig_loop_length_beats).abs() < 1e-2;
                let clip_is_audio = self
                    .project
                    .clip(track_id, clip_id)
                    .map(|c| matches!(c.kind, ClipKind::Audio(_)));
                if is_unlooped && clip_is_audio == Some(true) {
                    let bpm = self.project.bpm.max(1.0);
                    let secs_per_beat = 60.0 / bpm;
                    // Clamp left uncrop so we never move before buffer time 0.0.
                    let min_start = (orig_start_beat - orig_offset / secs_per_beat).max(0.0);
                    new_start = new_start.clamp(min_start, max_start);
                    let applied_delta = new_start - orig_start_beat;
                    let new_offset_secs =
                        (orig_offset + applied_delta * secs_per_beat).max(0.0);
                    let new_len = (orig_end - new_start).max(min_len);
                    let new_end_secs = new_offset_secs + new_len * secs_per_beat;
                    if let Some(clip) = self.project.clip_mut(track_id, clip_id) {
                        clip.start_beat = new_start;
                    }
                    if self.project.set_audio_clip_region(
                        track_id,
                        clip_id,
                        new_offset_secs,
                        new_end_secs,
                        true,
                    ) {
                        self.sync_time_selection_to_selected_clips_silent();
                        self.notify_arrangement(cx);
                        self.notify_clip_detail(cx);
                    }
                } else if is_unlooped && clip_is_audio == Some(false) {
                    // Clamp left uncrop so we never move before MIDI beat 0.0.
                    let min_start = (orig_start_beat - orig_offset).max(0.0);
                    new_start = new_start.clamp(min_start, max_start);
                    let applied_delta = new_start - orig_start_beat;
                    let new_offset_beats = (orig_offset + applied_delta).max(0.0);
                    let new_len = (orig_end - new_start).max(min_len);
                    let new_end_beats = new_offset_beats + new_len;
                    if let Some(clip) = self.project.clip_mut(track_id, clip_id) {
                        clip.start_beat = new_start;
                    }
                    if self.project.set_midi_clip_region(
                        track_id,
                        clip_id,
                        new_offset_beats,
                        new_end_beats,
                        true,
                    ) {
                        self.sync_time_selection_to_selected_clips_silent();
                        self.notify_arrangement(cx);
                        self.notify_clip_detail(cx);
                    }
                } else {
                    let new_len = (orig_end - new_start).max(min_len);
                    if self
                        .project
                        .resize_clip(track_id, clip_id, new_start, new_len)
                    {
                        self.sync_time_selection_to_selected_clips_silent();
                        self.notify_arrangement(cx);
                        self.notify_clip_detail(cx);
                    }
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
                has_dragged,
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                let dx: f32 = (ev.position.x - start_x).into();
                let dy: f32 = (ev.position.y - start_y).into();
                if !has_dragged {
                    if dx.abs() < DRAG_THRESHOLD_PX && dy.abs() < DRAG_THRESHOLD_PX {
                        return;
                    }
                    self.drag_state = Some(DragState::MoveMidiNote {
                        track_id,
                        clip_id,
                        note_idx,
                        orig_pitch,
                        orig_start_beat,
                        orig_duration_beats,
                        start_x,
                        start_y,
                        has_dragged: true,
                    });
                }
                let snap = self.detail_snap_beats();
                let delta_beats = (dx / self.detail_view.px_per_beat.max(1.0)) as f64;
                let snapped_anchor = snap_to_grid(orig_start_beat + delta_beats, snap).max(0.0);
                let beat_shift = snapped_anchor - orig_start_beat;
                let delta_rows = (dy / PIANO_ROW_H).round() as i32;

                let mut updated = false;
                if self.drag_orig_notes.is_empty() {
                    let new_pitch = (orig_pitch as i32 - delta_rows)
                        .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                        as u8;
                    updated = self.project.update_midi_note(
                        track_id,
                        clip_id,
                        note_idx,
                        new_pitch,
                        snapped_anchor,
                        orig_duration_beats,
                    );
                } else {
                    for &(idx, orig) in &self.drag_orig_notes {
                        let new_pitch = (orig.pitch as i32 - delta_rows)
                            .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                            as u8;
                        let new_start = (orig.start_beat + beat_shift).max(0.0);
                        if self.project.update_midi_note(
                            track_id,
                            clip_id,
                            idx,
                            new_pitch,
                            new_start,
                            orig.duration_beats,
                        ) {
                            updated = true;
                        }
                    }
                }
                if updated {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::ResizeMidiNote {
                track_id,
                clip_id,
                note_idx,
                orig_pitch,
                orig_start_beat,
                orig_duration_beats,
                edge,
                start_x,
                has_dragged,
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                let dx: f32 = (ev.position.x - start_x).into();
                if !has_dragged {
                    if dx.abs() < DRAG_THRESHOLD_PX {
                        return;
                    }
                    self.drag_state = Some(DragState::ResizeMidiNote {
                        track_id,
                        clip_id,
                        note_idx,
                        orig_pitch,
                        orig_start_beat,
                        orig_duration_beats,
                        edge,
                        start_x,
                        has_dragged: true,
                    });
                }
                let snap = self.detail_snap_beats();
                let min_len = min_length(snap);
                let delta_beats = (dx / self.detail_view.px_per_beat.max(1.0)) as f64;

                let mut updated = false;
                match edge {
                    MidiNoteResizeEdge::End => {
                        let new_anchor_dur =
                            snap_to_grid(orig_duration_beats + delta_beats, snap).max(min_len);
                        let dur_shift = new_anchor_dur - orig_duration_beats;
                        if self.drag_orig_notes.is_empty() {
                            updated = self.project.update_midi_note(
                                track_id,
                                clip_id,
                                note_idx,
                                orig_pitch,
                                orig_start_beat,
                                new_anchor_dur,
                            );
                        } else {
                            for &(idx, orig) in &self.drag_orig_notes {
                                let new_dur = (orig.duration_beats + dur_shift).max(min_len);
                                if self.project.update_midi_note(
                                    track_id,
                                    clip_id,
                                    idx,
                                    orig.pitch,
                                    orig.start_beat,
                                    new_dur,
                                ) {
                                    updated = true;
                                }
                            }
                        }
                    }
                    MidiNoteResizeEdge::Start => {
                        let (new_anchor_start, new_anchor_dur) = resize_midi_note_start(
                            orig_start_beat,
                            orig_duration_beats,
                            delta_beats,
                            snap,
                            min_len,
                        );
                        let start_shift = new_anchor_start - orig_start_beat;
                        if self.drag_orig_notes.is_empty() {
                            updated = self.project.update_midi_note(
                                track_id,
                                clip_id,
                                note_idx,
                                orig_pitch,
                                new_anchor_start,
                                new_anchor_dur,
                            );
                        } else {
                            for &(idx, orig) in &self.drag_orig_notes {
                                let (new_start, new_dur) = shift_midi_note_start(
                                    orig.start_beat,
                                    orig.duration_beats,
                                    start_shift,
                                    min_len,
                                );
                                if self.project.update_midi_note(
                                    track_id,
                                    clip_id,
                                    idx,
                                    orig.pitch,
                                    new_start,
                                    new_dur,
                                ) {
                                    updated = true;
                                }
                            }
                        }
                    }
                }
                if updated {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::PanViewport { panel, pan } => {
                let dx: f32 = (ev.position.x - pan.start_x).into();
                let dy: f32 = (ev.position.y - pan.start_y).into();
                {
                    let vp = self.viewport_mut(panel);
                    vp.scroll_x = (pan.orig_scroll_x - dx).max(0.0);
                }
                if pan.vertical {
                    let target_y = pan.orig_scroll_y - dy;
                    match panel {
                        ActivePanel::Arrangement => {
                            let _ = self.set_arrangement_scroll_y(target_y);
                        }
                        ActivePanel::ClipDetail => {
                            let _ = self.set_piano_roll_scroll_y(target_y);
                        }
                    }
                }
                match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                }
            }
            DragState::ScrubPlayhead {
                panel,
                clip_start_beat,
                snap,
                launch_playback,
                ..
            } => {
                self.drag_state = Some(DragState::ScrubPlayhead {
                    panel,
                    clip_start_beat,
                    last_window_x: ev.position.x,
                    snap,
                    launch_playback,
                });
                self.scrub_to_window_x(panel, clip_start_beat, ev.position.x, snap, launch_playback, cx);
            }
            DragState::SelectTimeRange {
                panel,
                track_id,
                clip_start_beat,
                anchor_beat,
                lane,
            } => {
                let head_beat = match panel {
                    ActivePanel::Arrangement => {
                        let lx = self.arrangement_view.local_x(ev.position.x);
                        let raw = self.arrangement_view.beat_at_local_x(lx);
                        Self::snap_beat(raw, self.arrangement_snap_beats())
                    }
                    ActivePanel::ClipDetail => {
                        let lx = self.detail_view.local_x(ev.position.x);
                        let rel = Self::snap_beat(
                            self.detail_view.beat_at_local_x(lx),
                            self.detail_snap_beats(),
                        );
                        (clip_start_beat + rel).max(0.0)
                    }
                };
                // Lane selections extend over the lanes the pointer crosses.
                let head_lane = lane.and(
                    self.lane_at_window_y(track_id, ev.position.y)
                        .or(lane),
                );
                let sel = TimeSelection {
                    track_id,
                    end_track_id: track_id,
                    anchor_beat,
                    head_beat,
                    lane,
                    head_lane,
                };
                self.time_selection = Some(sel);
                self.set_insert_marker_beat(sel.start(), cx);
                match panel {
                    ActivePanel::Arrangement => {
                        self.notify_arrangement(cx);
                        self.notify_clip_detail(cx);
                    }
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                }
            }
            DragState::DrawMidiNote {
                track_id,
                clip_id,
                note_idx,
                pitch,
                start_beat,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let snap = self.detail_snap_beats();
                let new_dur = if dx <= 3.0 {
                    self.detail_default_note_len()
                } else {
                    let raw_dur = (dx / self.detail_view.px_per_beat.max(1.0)) as f64;
                    snap_to_grid_ceil(raw_dur, snap).max(min_length(snap))
                };
                if self
                    .project
                    .update_midi_note(track_id, clip_id, note_idx, pitch, start_beat, new_dur)
                {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::EditMidiLaneMarker {
                track_id,
                clip_id,
                lane,
                note_idx,
                start_y,
                lane_height,
                orig_norm,
                ..
            } => {
                // Fine-tune with Shift (0.25x sensitivity), standard 1:1 vertical drag otherwise.
                let dy: f32 = (start_y - ev.position.y).into();
                let sens = if ev.modifiers.shift { 0.25 } else { 1.0 };
                let delta_norm = (dy / lane_height.max(1.0)) * sens;
                let next_norm = (orig_norm + delta_norm).clamp(0.0, 1.0);
                self.drag_state = Some(DragState::EditMidiLaneMarker {
                    track_id,
                    clip_id,
                    lane,
                    note_idx,
                    start_y,
                    lane_height,
                    orig_norm,
                    current_norm: next_norm,
                });

                let mut changed = false;
                for &(idx, orig_note) in &self.drag_orig_notes {
                    match lane {
                        MidiLaneKind::Velocity => {
                            let delta_vel = (delta_norm * 126.0).round() as i32;
                            let v = (orig_note.velocity as i32 + delta_vel).clamp(1, 127) as u8;
                            changed |= self.project.set_midi_note_velocity(track_id, clip_id, idx, v);
                        }
                        MidiLaneKind::Probability => {
                            let p = ((orig_note.probability + delta_norm).clamp(0.0, 1.0) * 100.0)
                                .round()
                                / 100.0;
                            changed |= self
                                .project
                                .set_midi_note_probability(track_id, clip_id, idx, p);
                        }
                    }
                }
                if changed {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::DrawMidiLane {
                track_id,
                clip_id,
                lane,
                start_x,
                start_y,
                prev_x,
                ramp,
                ..
            } => {
                let effective_ramp = ramp || ev.modifiers.alt;
                let end_y = if effective_ramp && ev.modifiers.shift {
                    start_y
                } else {
                    ev.position.y
                };
                self.drag_state = Some(DragState::DrawMidiLane {
                    track_id,
                    clip_id,
                    lane,
                    start_x,
                    start_y,
                    prev_x: ev.position.x,
                    current_x: ev.position.x,
                    current_y: end_y,
                    ramp: effective_ramp,
                });
                if effective_ramp {
                    let start_norm = self.midi_lane_norm_at_y(lane, start_y);
                    let end_norm = self.midi_lane_norm_at_y(lane, end_y);
                    let _ = self.apply_midi_lane_ramp(
                        track_id,
                        clip_id,
                        lane,
                        start_x,
                        start_norm,
                        ev.position.x,
                        end_norm,
                    );
                } else {
                    let norm = self.midi_lane_norm_at_y(lane, ev.position.y);
                    let _ = self.paint_midi_lane_span(
                        track_id,
                        clip_id,
                        lane,
                        prev_x,
                        ev.position.x,
                        norm,
                    );
                }
                self.notify_clip_detail(cx);
            }
            DragState::AdjustMidiLaneRandomAmount {
                lane,
                start_x,
                start_y,
                orig_vel_amount,
                orig_prob_amount,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let dy: f32 = (start_y - ev.position.y).into();
                let delta = dx + dy;
                match lane {
                    MidiLaneKind::Velocity => {
                        let next = (orig_vel_amount as f32 + delta * 0.5).round().clamp(1.0, 127.0)
                            as u8;
                        if next != self.velocity_randomize_amount {
                            self.velocity_randomize_amount = next;
                            self.notify_clip_detail(cx);
                        }
                    }
                    MidiLaneKind::Probability => {
                        let next = ((orig_prob_amount + delta * 0.005).clamp(0.05, 1.0) * 20.0)
                            .round()
                            / 20.0;
                        if (next - self.probability_randomize_amount).abs() > 1e-4 {
                            self.probability_randomize_amount = next;
                            self.notify_clip_detail(cx);
                        }
                    }
                }
            }
            DragState::MarqueeSelectNotes {
                track_id,
                clip_id,
                start_x,
                start_y,
                additive,
                has_dragged,
                ..
            } => {
                const DRAG_THRESHOLD_PX: f32 = 3.0;
                let dx = f32::from(ev.position.x - start_x).abs();
                let dy = f32::from(ev.position.y - start_y).abs();
                let dragged = has_dragged || dx >= DRAG_THRESHOLD_PX || dy >= DRAG_THRESHOLD_PX;
                self.drag_state = Some(DragState::MarqueeSelectNotes {
                    track_id,
                    clip_id,
                    start_x,
                    start_y,
                    current_x: ev.position.x,
                    current_y: ev.position.y,
                    additive,
                    has_dragged: dragged,
                });
                if dragged {
                    let b = self.detail_grid_bounds.get();
                    let ppb = self.detail_view.px_per_beat.max(1.0);
                    let scroll_x = self.detail_view.scroll_x;
                    let scroll_y = self.piano_roll_scroll_y;
                    let lx0 = f32::from(start_x - b.origin.x) + scroll_x;
                    let lx1 = f32::from(ev.position.x - b.origin.x) + scroll_x;
                    let ly0 = f32::from(start_y - b.origin.y) + scroll_y;
                    let ly1 = f32::from(ev.position.y - b.origin.y) + scroll_y;

                    let raw_start = (lx0 / ppb).max(0.0) as f64;
                    let raw_cur = (lx1 / ppb).max(0.0) as f64;
                    let snap = self.detail_snap_beats();
                    let snapped_start = Self::snap_beat(raw_start, snap);
                    let snapped_cur = Self::snap_beat(raw_cur, snap);
                    let sel_min = snapped_start.min(snapped_cur);
                    let sel_max = snapped_start.max(snapped_cur);
                    let has_time_frame = sel_max - sel_min > 1e-4;

                    let (beat_min, beat_max) = if has_time_frame {
                        (sel_min, sel_max)
                    } else {
                        (raw_start.min(raw_cur), raw_start.max(raw_cur))
                    };
                    let row_min = (ly0.min(ly1) / PIANO_ROW_H).floor() as i32;
                    let row_max = (ly0.max(ly1) / PIANO_ROW_H).floor() as i32;
                    let pitch_hi = (MAX_PITCH as i32 - row_min)
                        .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                        as u8;
                    let pitch_lo = (MAX_PITCH as i32 - row_max)
                        .clamp(MIN_PITCH as i32, MAX_PITCH as i32)
                        as u8;

                    self.selected_note_indices = if additive {
                        self.drag_marquee_orig_notes.clone()
                    } else {
                        BTreeSet::new()
                    };
                    let mut clip_start = 0.0;
                    if let Some(clip) = self.project.clip(track_id, clip_id) {
                        clip_start = clip.start_beat;
                        if let ClipKind::Midi(midi) = &clip.kind {
                            for (idx, note) in midi.notes.iter().enumerate() {
                                let n_end = note.start_beat + note.duration_beats;
                                let time_hit = n_end > beat_min && note.start_beat < beat_max;
                                let pitch_hit = note.pitch >= pitch_lo && note.pitch <= pitch_hi;
                                if time_hit && pitch_hit {
                                    self.selected_note_indices.insert(idx);
                                }
                            }
                        }
                    }
                    if has_time_frame {
                        let abs_start = (clip_start + snapped_start).max(0.0);
                        let abs_cur = (clip_start + snapped_cur).max(0.0);
                        self.time_selection =
                            Some(TimeSelection::range(track_id, track_id, abs_start, abs_cur));
                        self.insert_marker_beat = abs_start.min(abs_cur);
                        self.last_midi_timespan = Some((
                            track_id,
                            clip_id,
                            abs_start.min(abs_cur),
                            abs_start.max(abs_cur),
                        ));
                    } else {
                        self.time_selection = None;
                    }
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
            }
            DragState::AuditionPianoKey {
                track_id,
                active_pitch,
            } => {
                let ly = self.detail_content_y(ev.position.y);
                let row_idx = (ly / PIANO_ROW_H).floor() as i32;
                let new_pitch =
                    (MAX_PITCH as i32 - row_idx).clamp(MIN_PITCH as i32, MAX_PITCH as i32) as u8;
                if new_pitch != active_pitch {
                    self.send_live_midi(
                        track_id,
                        MidiEventKind::NoteOff {
                            channel: 0,
                            note: active_pitch,
                            velocity: 0,
                        },
                    );
                    self.send_live_midi(
                        track_id,
                        MidiEventKind::NoteOn {
                            channel: 0,
                            note: new_pitch,
                            velocity: 100,
                        },
                    );
                    self.drag_state = Some(DragState::AuditionPianoKey {
                        track_id,
                        active_pitch: new_pitch,
                    });
                    self.notify_clip_detail(cx);
                }
            }
            DragState::DragClipRegionStart {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.detail_view.px_per_beat.max(1.0);
                let is_audio = self
                    .project
                    .clip(track_id, clip_id)
                    .is_some_and(|c| matches!(c.kind, ClipKind::Audio(_)));
                let changed = if is_audio {
                    let bpm = self.project.bpm.max(1.0);
                    let px_per_sec = (ppb as f64) * bpm / 60.0;
                    let mut new_start_secs = (orig_start + (dx as f64) / px_per_sec).max(0.0);
                    if self.detail_snap_beats() > 0.0 {
                        let beat = new_start_secs * bpm / 60.0;
                        new_start_secs =
                            Self::snap_beat(beat, self.detail_snap_beats()) * 60.0 / bpm;
                    }
                    self.project.set_audio_clip_region(
                        track_id,
                        clip_id,
                        new_start_secs,
                        orig_end,
                        sync_clip_length,
                    )
                } else {
                    let snap = self.detail_snap_beats();
                    let min_len = min_length(snap);
                    let max_start = (orig_end - min_len).max(0.0);
                    let mut new_start_beats =
                        (orig_start + (dx as f64) / (ppb as f64)).clamp(0.0, max_start);
                    if snap > 0.0 {
                        new_start_beats = Self::snap_beat(new_start_beats, snap).clamp(0.0, max_start);
                    }
                    self.project.set_midi_clip_region(
                        track_id,
                        clip_id,
                        new_start_beats,
                        orig_end,
                        sync_clip_length,
                    )
                };
                if changed {
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragClipRegionEnd {
                track_id,
                clip_id,
                orig_start,
                orig_end,
                sync_clip_length,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.detail_view.px_per_beat.max(1.0);
                let is_audio = self
                    .project
                    .clip(track_id, clip_id)
                    .is_some_and(|c| matches!(c.kind, ClipKind::Audio(_)));
                let changed = if is_audio {
                    let bpm = self.project.bpm.max(1.0);
                    let px_per_sec = (ppb as f64) * bpm / 60.0;
                    let mut new_end_secs =
                        (orig_end + (dx as f64) / px_per_sec).max(orig_start);
                    if self.detail_snap_beats() > 0.0 {
                        let beat = new_end_secs * bpm / 60.0;
                        new_end_secs =
                            Self::snap_beat(beat, self.detail_snap_beats()) * 60.0 / bpm;
                    }
                    self.project.set_audio_clip_region(
                        track_id,
                        clip_id,
                        orig_start,
                        new_end_secs,
                        sync_clip_length,
                    )
                } else {
                    let snap = self.detail_snap_beats();
                    let min_len = min_length(snap);
                    let mut new_end_beats =
                        (orig_end + (dx as f64) / (ppb as f64)).max(orig_start + min_len);
                    if snap > 0.0 {
                        new_end_beats =
                            Self::snap_beat(new_end_beats, snap).max(orig_start + min_len);
                    }
                    self.project.set_midi_clip_region(
                        track_id,
                        clip_id,
                        orig_start,
                        new_end_beats,
                        sync_clip_length,
                    )
                };
                if changed {
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragClipRegionSlide {
                track_id,
                clip_id,
                orig_start,
                region_dur,
                sync_clip_length,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.detail_view.px_per_beat.max(1.0);
                let bpm = self.project.bpm.max(1.0);
                let audio_buf_dur = self
                    .project
                    .clip(track_id, clip_id)
                    .and_then(|c| match &c.kind {
                        ClipKind::Audio(a) => Some(
                            a.timeline_duration_secs(bpm)
                                .max(a.region_start_secs(bpm) + region_dur),
                        ),
                        ClipKind::Midi(_) => None,
                    });
                let changed = if let Some(buf_dur) = audio_buf_dur {
                    let bpm = self.project.bpm.max(1.0);
                    let px_per_sec = (ppb as f64) * bpm / 60.0;
                    let max_start = (buf_dur - region_dur).max(0.0);
                    let mut new_start_secs =
                        (orig_start + (dx as f64) / px_per_sec).clamp(0.0, max_start);
                    if self.detail_snap_beats() > 0.0 {
                        let beat = new_start_secs * bpm / 60.0;
                        new_start_secs = (Self::snap_beat(beat, self.detail_snap_beats()) * 60.0
                            / bpm)
                            .clamp(0.0, max_start);
                    }
                    let new_end_secs = (new_start_secs + region_dur).min(buf_dur);
                    self.project.set_audio_clip_region(
                        track_id,
                        clip_id,
                        new_start_secs,
                        new_end_secs,
                        sync_clip_length,
                    )
                } else {
                    let snap = self.detail_snap_beats();
                    let mut new_start_beats =
                        (orig_start + (dx as f64) / (ppb as f64)).max(0.0);
                    if snap > 0.0 {
                        new_start_beats = Self::snap_beat(new_start_beats, snap).max(0.0);
                    }
                    let new_end_beats = new_start_beats + region_dur;
                    self.project.set_midi_clip_region(
                        track_id,
                        clip_id,
                        new_start_beats,
                        new_end_beats,
                        sync_clip_length,
                    )
                };
                if changed {
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragLoopStart {
                orig_start_beat,
                orig_end_beat,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.arrangement_view.px_per_beat.max(1.0);
                let snap = self.arrangement_snap_beats();
                let min_len = if snap > 0.0 {
                    snap.max(Project::MIN_LOOP_LENGTH_BEATS)
                } else {
                    Project::MIN_LOOP_LENGTH_BEATS
                };
                let max_start = (orig_end_beat - min_len).max(0.0);
                let mut new_start =
                    (orig_start_beat + (dx as f64) / (ppb as f64)).clamp(0.0, max_start);
                if snap > 0.0 {
                    new_start = Self::snap_beat(new_start, snap).clamp(0.0, max_start);
                }
                if self.project.set_loop_bounds(new_start, orig_end_beat) {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragLoopEnd {
                orig_start_beat,
                orig_end_beat,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.arrangement_view.px_per_beat.max(1.0);
                let snap = self.arrangement_snap_beats();
                let min_len = if snap > 0.0 {
                    snap.max(Project::MIN_LOOP_LENGTH_BEATS)
                } else {
                    Project::MIN_LOOP_LENGTH_BEATS
                };
                let min_end = orig_start_beat + min_len;
                let mut new_end = (orig_end_beat + (dx as f64) / (ppb as f64)).max(min_end);
                if snap > 0.0 {
                    new_end = Self::snap_beat(new_end, snap).max(min_end);
                }
                if self.project.set_loop_bounds(orig_start_beat, new_end) {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
            }
            DragState::DragLoopSlide {
                orig_start_beat,
                orig_length_beats,
                start_x,
            } => {
                let dx: f32 = (ev.position.x - start_x).into();
                let ppb = self.arrangement_view.px_per_beat.max(1.0);
                let snap = self.arrangement_snap_beats();
                let mut new_start = (orig_start_beat + (dx as f64) / (ppb as f64)).max(0.0);
                if snap > 0.0 {
                    new_start = Self::snap_beat(new_start, snap).max(0.0);
                }
                if self.project.set_loop_region(new_start, orig_length_beats) {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
            }
            // Handled by `handle_automation_drag_move` above.
            DragState::AutomationPoint { .. } | DragState::AutomationCurve { .. } => {}
            DragState::ResizeTrackHeight {
                track_id,
                start_y,
                start_h,
            } => {
                self.drag_track_height(track_id, start_y, start_h, ev.position.y, cx);
            }
            DragState::ScrollArrY {
                start_y,
                start_scroll_y,
                travel_px,
                max_scroll_y,
            } => {
                let dy = f32::from(ev.position.y - start_y);
                let delta = if travel_px > 1.0 {
                    dy * (max_scroll_y / travel_px)
                } else {
                    0.0
                };
                if self.set_arrangement_scroll_y(start_scroll_y + delta) {
                    self.notify_arrangement(cx);
                }
            }
            DragState::ScrollMixerX {
                start_x,
                start_scroll_x,
                travel_px,
                max_scroll_x,
            } => {
                let dx = f32::from(ev.position.x - start_x);
                let delta = if travel_px > 1.0 {
                    dx * (max_scroll_x / travel_px)
                } else {
                    0.0
                };
                if self.set_mixer_scroll_x(start_scroll_x + delta) {
                    self.notify_mixer(cx);
                }
            }
            DragState::ScrollPianoY {
                start_y,
                start_scroll_y,
                travel_px,
                max_scroll_y,
            } => {
                let dy = f32::from(ev.position.y - start_y);
                let delta = if travel_px > 1.0 {
                    dy * (max_scroll_y / travel_px)
                } else {
                    0.0
                };
                if self.set_piano_roll_scroll_y(start_scroll_y + delta) {
                    self.notify_clip_detail(cx);
                }
            }
            DragState::DragWarpMarker {
                track_id,
                clip_id,
                marker_idx,
                start_x,
                orig_beat,
                shift_slide,
                ..
            } => {
                self.update_drag_warp_marker(
                    track_id,
                    clip_id,
                    marker_idx,
                    start_x,
                    orig_beat,
                    shift_slide,
                    ev.position.x,
                    cx,
                );
            }
            DragState::DragClipParam {
                track_id,
                clip_id,
                kind,
                start_y,
                orig_value,
            } => {
                self.update_drag_clip_param(
                    track_id,
                    clip_id,
                    kind,
                    start_y,
                    orig_value,
                    ev.position.y,
                    ev.modifiers.shift,
                    cx,
                );
            }
        }
    }

    fn handle_mouse_up(&mut self, cx: &mut Context<Self>) {
        let mut pending_undo = self.pending_drag_undo.take();
        if let Some(drag) = self.drag_state.take() {
            // A plain click on an automation breakpoint (no drag) deletes it.
            if let DragState::AutomationPoint {
                track_id,
                target,
                point_idx,
                has_dragged: false,
                ..
            } = drag
            {
                if self.delete_automation_point(track_id, target, point_idx) {
                    self.automation_point_just_deleted = true;
                    if let Some((label, _, _)) = pending_undo.as_mut() {
                        *label = "Delete Automation Point".to_string();
                    }
                }
            }
            // Release any held audition piano key note.
            if let DragState::AuditionPianoKey {
                track_id,
                active_pitch,
            } = drag
            {
                self.send_live_midi(
                    track_id,
                    MidiEventKind::NoteOff {
                        channel: 0,
                        note: active_pitch,
                        velocity: 0,
                    },
                );
            }

            // Plain click without drag in Piano Roll select mode places the thin snapped highlight line.
            if let DragState::MarqueeSelectNotes {
                track_id,
                clip_id,
                start_x,
                has_dragged: false,
                ..
            } = drag
            {
                let b = self.detail_grid_bounds.get();
                let lx = f32::from(start_x - b.origin.x).max(0.0) + self.detail_view.scroll_x;
                let rel_beat = Self::snap_beat(
                    (lx / self.detail_view.px_per_beat.max(1.0)) as f64,
                    self.detail_snap_beats(),
                );
                let clip_origin = self
                    .project
                    .clip(track_id, clip_id)
                    .map(|c| match &c.kind {
                        ClipKind::Midi(m) => c.start_beat - m.offset_beats.max(0.0),
                        ClipKind::Audio(_) => c.start_beat,
                    })
                    .unwrap_or(0.0);
                let arr_beat = (clip_origin + rel_beat).max(0.0);
                self.time_selection = Some(TimeSelection::point(track_id, arr_beat));
                self.set_insert_marker_beat(arr_beat, cx);
            }

            // Plain click without drag outside clips in Arrangement selects the track and
            // places the thin snapped highlight line (or clears selection on empty background).
            if let DragState::MarqueeSelectClips {
                anchor_track_id,
                start_window_x,
                additive,
                has_dragged: false,
                ..
            } = drag
            {
                if !additive {
                    self.track_selection_active = false;
                    self.selected_clips.clear();
                    self.project.selected_clip = None;
                    self.selected_note_indices.clear();
                    if let Some(tid) = anchor_track_id {
                        self.project.selected_track = tid;
                        let lx = self.arrangement_view.local_x(start_window_x);
                        let raw_beat = self.arrangement_view.beat_at_local_x(lx);
                        let snapped = Self::snap_beat(raw_beat, self.arrangement_snap_beats());
                        // If the click landed inside a clip body, keep Clip Detail synced to it.
                        if let Some(cid) = self.project.track(tid).and_then(|t| {
                            t.clips
                                .iter()
                                .find(|c| {
                                    raw_beat >= c.start_beat - 1e-4
                                        && raw_beat <= c.start_beat + c.length_beats + 1e-4
                                })
                                .map(|c| c.id)
                        }) {
                            let changed = self.project.selected_clip != Some((tid, cid));
                            self.project.selected_clip = Some((tid, cid));
                            if changed {
                                self.focus_detail_on_selected_clip(tid, cid);
                            }
                        }
                        self.time_selection = Some(TimeSelection::point(tid, snapped));
                        self.set_insert_marker_beat(snapped, cx);
                    } else {
                        self.time_selection = None;
                    }
                }
            }

            if let Some((label, before, focus_before)) = pending_undo {
                let (changed, focus_after) = self.evaluate_drag_change(drag, &before);
                if changed {
                    self.record_undo(
                        label,
                        before,
                        focus_before,
                        focus_after,
                        HashMap::new(),
                        HashMap::new(),
                    );
                }
            }
            let move_tracks: Vec<TrackId> = self.drag_orig_clips.iter().map(|&(tid, _, _)| tid).collect();
            self.drag_orig_notes.clear();
            self.drag_orig_clips.clear();
            self.drag_marquee_orig_notes.clear();
            self.drag_marquee_orig_clips.clear();
            self.drag_orig_warp = None;
            self.drag_orig_warp_map = None;

            match drag {
                DragState::ResizeClipRight { track_id, .. }
                | DragState::ResizeClipLeft { track_id, .. }
                | DragState::DragClipRegionStart { track_id, .. }
                | DragState::DragClipRegionEnd { track_id, .. }
                | DragState::DragClipRegionSlide { track_id, .. }
                | DragState::DrawMidiNote { track_id, .. } => {
                    self.sync_track_clips_only(track_id);
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::MoveMidiNote {
                    track_id,
                    has_dragged: true,
                    ..
                }
                | DragState::ResizeMidiNote {
                    track_id,
                    has_dragged: true,
                    ..
                } => {
                    self.sync_track_clips_only(track_id);
                    self.notify_clip_detail(cx);
                    self.notify_arrangement(cx);
                }
                DragState::DragWarpMarker {
                    track_id,
                    clip_id,
                    has_changed,
                    ..
                } => {
                    if has_changed {
                        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
                        self.notify_arrangement(cx);
                    }
                    self.notify_clip_detail(cx);
                }
                DragState::DragClipParam {
                    track_id,
                    clip_id,
                    kind,
                    ..
                } => {
                    if kind.requires_render() {
                        self.schedule_audio_clip_render(track_id, clip_id, Duration::ZERO);
                    } else {
                        self.sync_track_clips_only(track_id);
                    }
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::MoveMidiNote {
                    has_dragged: false, ..
                }
                | DragState::ResizeMidiNote {
                    has_dragged: false, ..
                } => {
                    self.notify_clip_detail(cx);
                }
                DragState::MoveClip {
                    track_id,
                    has_dragged: true,
                    ..
                } => {
                    let mut seen = HashSet::new();
                    for tid in std::iter::once(track_id).chain(move_tracks) {
                        if seen.insert(tid) {
                            self.sync_track_clips_only(tid);
                            self.sync_track_automation(tid);
                        }
                    }
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::PanViewport { panel, .. } => match panel {
                    ActivePanel::Arrangement => self.notify_arrangement(cx),
                    ActivePanel::ClipDetail => self.notify_clip_detail(cx),
                },
                DragState::ScrubPlayhead {
                    launch_playback, ..
                } => {
                    if launch_playback {
                        let start_samples = self.transport.sample_position;
                        self.play_from_samples(start_samples, None, cx);
                    } else {
                        self.wake_overlay();
                        self.notify_transport(cx);
                        self.notify_arrangement(cx);
                        self.notify_clip_detail(cx);
                    }
                }
                DragState::SelectTimeRange {
                    panel: ActivePanel::Arrangement,
                    ..
                }
                | DragState::MarqueeSelectClips { .. } => {
                    self.notify_arrangement(cx);
                    self.notify_clip_detail(cx);
                }
                DragState::SelectTimeRange {
                    panel: ActivePanel::ClipDetail,
                    ..
                }
                | DragState::MarqueeSelectNotes { .. }
                | DragState::AuditionPianoKey { .. }
                | DragState::ScrollPianoY { .. }
                | DragState::AdjustMidiLaneRandomAmount { .. } => {
                    self.notify_clip_detail(cx);
                }
                DragState::EditMidiLaneMarker { track_id, .. }
                | DragState::DrawMidiLane { track_id, .. } => {
                    self.sync_track_clips_only(track_id);
                    self.notify_clip_detail(cx);
                }
                DragState::AutomationPoint { .. }
                | DragState::AutomationCurve { .. }
                | DragState::ResizeTrackHeight { .. }
                | DragState::ScrollArrY { .. } => {
                    self.notify_arrangement(cx);
                }
                DragState::DragLoopStart { .. }
                | DragState::DragLoopEnd { .. }
                | DragState::DragLoopSlide { .. } => {
                    self.sync_loop_to_engine();
                    self.notify_arrangement(cx);
                }
                DragState::ScrollMixerX { .. } => {
                    self.notify_mixer(cx);
                }
                _ => {}
            }
        } else {
            self.drag_orig_notes.clear();
            self.drag_orig_clips.clear();
            self.drag_marquee_orig_notes.clear();
            self.drag_marquee_orig_clips.clear();
            self.drag_orig_warp = None;
            self.drag_orig_warp_map = None;
        }
    }

    fn evaluate_drag_change(&self, drag: DragState, before: &Project) -> (bool, FocusTarget) {
        match drag {
            DragState::Volume { track_id, .. } => {
                let old_v = before.track(track_id).map(|t| t.volume).unwrap_or(0.0);
                let new_v = self
                    .project
                    .track(track_id)
                    .map(|t| t.volume)
                    .unwrap_or(0.0);
                (
                    (old_v - new_v).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Pan { track_id, .. } => {
                let old_p = before.track(track_id).map(|t| t.pan).unwrap_or(0.0);
                let new_p = self.project.track(track_id).map(|t| t.pan).unwrap_or(0.0);
                (
                    (old_p - new_p).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Send {
                track_id,
                return_id,
                ..
            } => {
                let get_send = |p: &Project| {
                    p.track(track_id)
                        .and_then(|t| t.sends.iter().find(|s| s.return_id == return_id))
                        .map(|s| s.amount)
                        .unwrap_or(0.0)
                };
                (
                    (get_send(before) - get_send(&self.project)).abs() > 1e-4,
                    FocusTarget::Track { track_id },
                )
            }
            DragState::Bpm { .. } => (
                (before.bpm - self.project.bpm).abs() > 1e-4,
                FocusTarget::Global,
            ),
            DragState::DragLoopStart { .. }
            | DragState::DragLoopEnd { .. }
            | DragState::DragLoopSlide { .. } => (
                (before.loop_start_beat - self.project.loop_start_beat).abs() > 1e-6
                    || (before.loop_length_beats - self.project.loop_length_beats).abs() > 1e-6,
                FocusTarget::Global,
            ),
            DragState::MoveClip {
                track_id, clip_id, ..
            }
            | DragState::ResizeClipLeft {
                track_id, clip_id, ..
            }
            | DragState::ResizeClipRight {
                track_id, clip_id, ..
            }
            | DragState::DragClipRegionStart {
                track_id, clip_id, ..
            }
            | DragState::DragClipRegionEnd {
                track_id, clip_id, ..
            }
            | DragState::DragClipRegionSlide {
                track_id, clip_id, ..
            } => {
                let old_c = before.clip(track_id, clip_id);
                let new_c = self.project.clip(track_id, clip_id);
                match (old_c, new_c) {
                    (Some(a), Some(b)) => {
                        let offset_changed = match (&a.kind, &b.kind) {
                            (ClipKind::Audio(aa), ClipKind::Audio(bb)) => {
                                (aa.offset_secs - bb.offset_secs).abs() > 1e-5
                                    || (aa.offset_beats - bb.offset_beats).abs() > 1e-5
                            }
                            (ClipKind::Midi(aa), ClipKind::Midi(bb)) => {
                                (aa.offset_beats - bb.offset_beats).abs() > 1e-5
                            }
                            _ => false,
                        };
                        let changed = (a.start_beat - b.start_beat).abs() > 1e-4
                            || (a.length_beats - b.length_beats).abs() > 1e-4
                            || (a.loop_length_beats - b.loop_length_beats).abs() > 1e-4
                            || offset_changed;
                        (
                            changed,
                            FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat: b.start_beat,
                            },
                        )
                    }
                    _ => (false, FocusTarget::Track { track_id }),
                }
            }
            DragState::DragWarpMarker {
                track_id, clip_id, ..
            }
            | DragState::DragClipParam {
                track_id, clip_id, ..
            } => {
                let old_c = before.clip(track_id, clip_id);
                let new_c = self.project.clip(track_id, clip_id);
                match (old_c, new_c) {
                    (Some(a), Some(b)) => {
                        let changed = match (&a.kind, &b.kind) {
                            (ClipKind::Audio(aa), ClipKind::Audio(bb)) => {
                                aa.warp != bb.warp
                                    || (aa.gain - bb.gain).abs() > 1e-5
                                    || (aa.transpose_semitones - bb.transpose_semitones).abs() > 1e-4
                            }
                            _ => false,
                        };
                        (
                            changed,
                            FocusTarget::Clip {
                                track_id,
                                clip_id,
                                start_beat: b.start_beat,
                            },
                        )
                    }
                    _ => (false, FocusTarget::Track { track_id }),
                }
            }
            DragState::MoveMidiNote {
                track_id,
                clip_id,
                note_idx,
                has_dragged,
                ..
            }
            | DragState::ResizeMidiNote {
                track_id,
                clip_id,
                note_idx,
                has_dragged,
                ..
            } => {
                if !has_dragged {
                    return (false, FocusTarget::Global);
                }
                let affected_indices: Vec<usize> = if self.drag_orig_notes.is_empty() {
                    vec![note_idx]
                } else {
                    self.drag_orig_notes.iter().map(|&(i, _)| i).collect()
                };
                let get_note = |p: &Project, i: usize| {
                    p.clip(track_id, clip_id).and_then(|c| {
                        if let ClipKind::Midi(m) = &c.kind {
                            m.notes.get(i).copied()
                        } else {
                            None
                        }
                    })
                };
                let changed = affected_indices.iter().any(|&i| {
                    match (get_note(before, i), get_note(&self.project, i)) {
                        (Some(a), Some(b)) => {
                            a.pitch != b.pitch
                                || (a.start_beat - b.start_beat).abs() > 1e-4
                                || (a.duration_beats - b.duration_beats).abs() > 1e-4
                        }
                        _ => false,
                    }
                });
                match get_note(&self.project, note_idx) {
                    Some(b) => (
                        changed,
                        FocusTarget::MidiNote {
                            track_id,
                            clip_id,
                            pitch: b.pitch,
                            start_beat: b.start_beat,
                            note_indices: affected_indices,
                        },
                    ),
                    None => (
                        false,
                        FocusTarget::Clip {
                            track_id,
                            clip_id,
                            start_beat: 0.0,
                        },
                    ),
                }
            }
            DragState::DrawMidiNote {
                track_id,
                clip_id,
                note_idx,
                pitch,
                start_beat,
                ..
            } => (
                true,
                FocusTarget::MidiNote {
                    track_id,
                    clip_id,
                    pitch,
                    start_beat,
                    note_indices: vec![note_idx],
                },
            ),
            DragState::AutomationPoint {
                track_id, target, ..
            }
            | DragState::AutomationCurve {
                track_id, target, ..
            } => (
                self.automation_drag_changed(track_id, target, before),
                FocusTarget::Track { track_id },
            ),
            DragState::EditMidiLaneMarker {
                track_id,
                clip_id,
                note_idx,
                ..
            } => {
                let get_note = |p: &Project, i: usize| {
                    p.clip(track_id, clip_id).and_then(|c| {
                        if let ClipKind::Midi(m) = &c.kind {
                            m.notes.get(i).copied()
                        } else {
                            None
                        }
                    })
                };
                let affected_indices: Vec<usize> = if self.drag_orig_notes.is_empty() {
                    vec![note_idx]
                } else {
                    self.drag_orig_notes.iter().map(|&(i, _)| i).collect()
                };
                let changed = affected_indices.iter().any(|&i| {
                    match (get_note(before, i), get_note(&self.project, i)) {
                        (Some(a), Some(b)) => {
                            a.velocity != b.velocity || (a.probability - b.probability).abs() > 1e-4
                        }
                        _ => false,
                    }
                });
                match get_note(&self.project, note_idx) {
                    Some(b) => (
                        changed,
                        FocusTarget::MidiNote {
                            track_id,
                            clip_id,
                            pitch: b.pitch,
                            start_beat: b.start_beat,
                            note_indices: affected_indices,
                        },
                    ),
                    None => (
                        false,
                        FocusTarget::Clip {
                            track_id,
                            clip_id,
                            start_beat: 0.0,
                        },
                    ),
                }
            }
            DragState::DrawMidiLane {
                track_id, clip_id, ..
            } => {
                let changed = match (
                    before.clip(track_id, clip_id),
                    self.project.clip(track_id, clip_id),
                ) {
                    (Some(a), Some(b)) => match (&a.kind, &b.kind) {
                        (ClipKind::Midi(ma), ClipKind::Midi(mb)) => ma.notes != mb.notes,
                        _ => false,
                    },
                    _ => false,
                };
                (
                    changed,
                    FocusTarget::Clip {
                        track_id,
                        clip_id,
                        start_beat: 0.0,
                    },
                )
            }
            DragState::PanViewport { .. }
            | DragState::ScrubPlayhead { .. }
            | DragState::SelectTimeRange { .. }
            | DragState::MarqueeSelectNotes { .. }
            | DragState::MarqueeSelectClips { .. }
            | DragState::AuditionPianoKey { .. }
            | DragState::ResizeTrackHeight { .. }
            | DragState::ScrollArrY { .. }
            | DragState::ScrollMixerX { .. }
            | DragState::ScrollPianoY { .. }
            | DragState::AdjustMidiLaneRandomAmount { .. } => (false, FocusTarget::Global),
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
        } else if self.command_palette_restore_focus_pending {
            self.command_palette_restore_focus_pending = false;
            window.focus(&self.focus_handle, cx);
        }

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
                    self.follow_clip_detail_playhead();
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
            .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, _w, _cx| {
                this.update_snap_bypass(&ev.modifiers);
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
            // 4 Vertically Resizable Panels: Arrangement, Clip Detail, Mixer, Devices
            .child(
                div().flex_1().w_full().overflow_hidden().child(
                    v_resizable("daw-v-split")
                        .with_handle_appearance(panel_divider_appearance(StudioPalette::DARK))
                        .child(
                            resizable_panel()
                                .size_range(px(140.0)..Pixels::MAX)
                                .child(
                                    self.panel_arrangement
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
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

#[cfg(test)]
mod tests {
    use super::{ActivePanel, DawApp, DawShell, TimeSelection};
    use crate::actions::{DeleteSelection, setup_menus_and_keybindings};
    use daw_core::{
        AudioProcessor, ClipKind, MidiClip, PluginDescriptor, PluginHost, PluginInstance, Project,
        SharedNotes, TrackKind,
    };
    use gpui_kit::{
        AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions,
        component::{Theme, ThemeMode},
        px, size,
        test::TestWindowExt as _,
    };
    use std::sync::Arc;

    struct DummyPluginInstance;

    impl PluginInstance for DummyPluginInstance {
        fn descriptor(&self) -> &PluginDescriptor {
            unreachable!("DummyPluginInstance is never instantiated")
        }

        fn open_editor(&mut self) -> Result<(), String> {
            Ok(())
        }

        fn close_editor(&mut self) {}

        fn is_editor_open(&self) -> bool {
            false
        }

        fn take_processor(&mut self) -> Option<Box<dyn AudioProcessor>> {
            None
        }
    }

    struct DummyPluginHost;

    impl PluginHost for DummyPluginHost {
        type Instance = DummyPluginInstance;
        type Error = String;

        fn scan_plugins(&self) -> Vec<PluginDescriptor> {
            Vec::new()
        }

        fn instantiate(
            &self,
            _descriptor: &PluginDescriptor,
            _sample_rate: f64,
            _max_block_size: usize,
        ) -> Result<Self::Instance, Self::Error> {
            Err("unsupported".into())
        }
    }

    fn open_test_daw(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::AnyWindowHandle,
        gpui_kit::Entity<DawApp<DummyPluginHost>>,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| Theme::change(ThemeMode::Dark, None, cx));
        cx.update(setup_menus_and_keybindings);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Point::default(),
                size(px(1360.0), px(840.0)),
            ))),
            ..Default::default()
        };
        let host = Arc::new(DummyPluginHost);
        let mut app_holder = None;
        let handle = cx
            .update(|cx| {
                gpui_kit::open_window(options, cx, |window, cx| {
                    let app_entity =
                        cx.new(|cx| DawApp::new_headless_for_test(host, window, cx));
                    app_holder = Some(app_entity.clone());
                    let weak = app_entity.downgrade();
                    cx.on_action(move |_: &DeleteSelection, cx| {
                        let _ = weak.update(cx, |app, cx| app.delete_selection(cx));
                    });
                    let weak_loop = app_entity.downgrade();
                    cx.on_action(move |_: &crate::actions::ToggleLoop, cx| {
                        let _ = weak_loop.update(cx, |app, cx| app.toggle_loop(cx));
                    });
                    cx.new(|_| DawShell { app: app_entity })
                })
            })
            .unwrap()
            .0;
        let app_entity = app_holder.unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
        (handle, app_entity)
    }

    #[gpui_kit::test]
    fn backspace_and_delete_keys_remove_selected_tracks_and_respect_clip_priority(
        cx: &mut TestAppContext,
    ) {
        let (handle, app) = open_test_daw(cx);

        // Default project: [MIDI, Audio], Returns [A Reverb, B Delay], Master.
        let (t_midi, t_audio, r0) = app.read_with(cx, |a, _| {
            (a.project.tracks[0].id, a.project.tracks[1].id, a.project.returns[0].id)
        });

        // 1. Select MIDI track and press Backspace -> deletes MIDI track.
        app.update(cx, |a, cx| {
            a.select_track(t_midi, cx);
            assert!(a.track_selection_active);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("backspace", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!(a.project.track(t_midi).is_none());
            assert_eq!(a.project.tracks.len(), 1);
            assert_eq!(a.project.selected_track, t_audio);
            assert!(a.track_selection_active);
        });

        // Undo restores MIDI track cleanly.
        app.update(cx, |a, cx| a.undo(cx));
        app.read_with(cx, |a, _| {
            assert_eq!(a.project.tracks.len(), 2);
            assert!(a.project.track(t_midi).is_some());
        });

        // 2. Select Audio track and press forward-delete (`delete` = European `Canc`) -> deletes Audio track.
        app.update(cx, |a, cx| {
            a.select_track(t_audio, cx);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("delete", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!(a.project.track(t_audio).is_none());
            assert_eq!(a.project.tracks.len(), 1);
        });

        // 3. Select a Return track and press Backspace -> deletes Return track.
        app.update(cx, |a, cx| {
            a.select_track(r0, cx);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("backspace", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!(a.project.track(r0).is_none());
            assert_eq!(a.project.returns.len(), 1);
        });

        // 4. Master cannot be deleted even when selected + Backspace pressed.
        app.update(cx, |a, cx| {
            a.select_track(Project::MASTER_ID, cx);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("backspace", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert_eq!(a.project.master.id, Project::MASTER_ID);
        });

        // 5. Clip selection clears `track_selection_active`: Backspace deletes only the clip, not the track.
        let (extra_tid, clip_id) = app.update(cx, |a, cx| {
            a.add_track(TrackKind::Midi, cx);
            let tid = a.project.selected_track;
            let cid = a
                .project
                .add_clip(
                    tid,
                    "Clip",
                    0.0,
                    4.0,
                    ClipKind::Midi(MidiClip::new(SharedNotes::default())),
                )
                .unwrap();
            a.select_track(tid, cx);
            // Suppose user had selected MIDI notes earlier; clicking track header must clear that.
            a.active_panel = ActivePanel::ClipDetail;
            a.selected_note_indices.insert(0);
            a.select_track(tid, cx);
            assert_eq!(a.active_panel, ActivePanel::Arrangement);
            assert!(a.selected_note_indices.is_empty());

            // Now select the clip -> deletes clip instead of track!
            a.select_clip(tid, cid, cx);
            assert!(!a.track_selection_active);
            (tid, cid)
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("backspace", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!(a.project.track(extra_tid).is_some(), "clip delete must not remove track");
            assert!(a.project.clip(extra_tid, clip_id).is_none(), "clip should be deleted");
        });

        // 6. Selecting track then clicking lane (`start_time_range_select`) clears track selection.
        app.update(cx, |a, cx| {
            a.select_track(extra_tid, cx);
            assert!(a.track_selection_active);
            a.start_time_range_select(ActivePanel::Arrangement, extra_tid, 0.0, px(120.0), cx);
            a.drag_state = None;
            assert!(!a.track_selection_active);
            a.time_selection = Some(TimeSelection::point(extra_tid, 2.0));
            a.delete_selection(cx);
            assert!(a.project.track(extra_tid).is_some());
        });
    }

    #[gpui_kit::test]
    fn loop_region_keyboard_shortcuts_and_toggle_work(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);

        // Set fixed 1-beat grid and initial loop region [4.0, 8.0] (length 4.0).
        app.update(cx, |a, cx| {
            a.arrangement_grid = daw_ui::GridSettings {
                mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
                snap: true,
            };
            a.project.set_loop_region(4.0, 4.0);
            a.loop_region_selected = true;
            a.active_panel = ActivePanel::Arrangement;
            a.notify_arrangement(cx);
        });

        #[cfg(target_os = "macos")]
        let toggle_key = "cmd-l";
        #[cfg(not(target_os = "macos"))]
        let toggle_key = "ctrl-l";
        #[cfg(target_os = "macos")]
        let mod_prefix = "cmd-";
        #[cfg(not(target_os = "macos"))]
        let mod_prefix = "ctrl-";

        // 1. Cmd/Ctrl+L toggles loop on and off.
        cx.update_window(handle, |_, window, cx| {
            window.press(toggle_key, cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!(a.project.loop_enabled);
        });

        // 2. Right / Left arrow nudges loop region by current grid (1 beat).
        cx.update_window(handle, |_, window, cx| {
            window.press("right", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_start_beat - 5.0).abs() < 1e-6);
            assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("left", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_start_beat - 4.0).abs() < 1e-6);
        });

        // 3. Down / Up arrow shifts loop region right / left by its length (4 beats).
        cx.update_window(handle, |_, window, cx| {
            window.press("down", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_start_beat - 8.0).abs() < 1e-6);
            assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("up", cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_start_beat - 4.0).abs() < 1e-6);
        });

        // 4. Cmd/Ctrl + Right / Left lengthens / shortens loop by grid (1 beat).
        let mod_right = format!("{mod_prefix}right");
        let mod_left = format!("{mod_prefix}left");
        cx.update_window(handle, |_, window, cx| {
            window.press(&mod_right, cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_start_beat - 4.0).abs() < 1e-6);
            assert!((a.project.loop_length_beats - 5.0).abs() < 1e-6);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press(&mod_left, cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
        });

        // 5. Cmd/Ctrl + Up / Down doubles / halves loop length.
        let mod_up = format!("{mod_prefix}up");
        let mod_down = format!("{mod_prefix}down");
        cx.update_window(handle, |_, window, cx| {
            window.press(&mod_up, cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_length_beats - 8.0).abs() < 1e-6);
        });
        cx.update_window(handle, |_, window, cx| {
            window.press(&mod_down, cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!((a.project.loop_length_beats - 4.0).abs() < 1e-6);
        });

        // 6. Cmd/Ctrl+L toggles loop off.
        cx.update_window(handle, |_, window, cx| {
            window.press(toggle_key, cx);
        })
        .unwrap();
        app.read_with(cx, |a, _| {
            assert!(!a.project.loop_enabled);
        });
    }

    #[gpui_kit::test]
    fn live_63_transport_insert_marker_continue_play_stop_rewind_and_scrub_area(
        cx: &mut TestAppContext,
    ) {
        use daw_core::beats_to_samples;
        use gpui_kit::{Modifiers, point};

        let (_handle, app) = open_test_daw(cx);

        app.update(cx, |a, cx| {
            a.arrangement_grid = daw_ui::GridSettings {
                mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
                snap: true,
            };
            a.arrangement_view.px_per_beat = 40.0;
            a.arrangement_view.scroll_x = 0.0;
            a.arrangement_view.bounds.set(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(800.0), px(400.0)),
            ));

            // 1. Moving Insert Marker while stopped updates the Insert Marker without moving Playhead.
            a.set_insert_marker_beat(4.0, cx);
            assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);
            assert!((a.current_playhead_beat() - 0.0).abs() < 1e-4);

            // 2. Space (toggle_play) starts playback from Insert Marker (beat 4.0).
            a.toggle_play(cx);
            assert!(a.transport.is_playing);
            assert!((a.current_playhead_beat() - 4.0).abs() < 1e-4);

            // Simulate playback advancing to beat 7.5, then Stop.
            let sr = a.transport.sample_rate.max(1) as f64;
            let bpm = a.project.bpm;
            let stop_samples = beats_to_samples(7.5, sr, bpm);
            a.transport.sample_position = stop_samples;
            a.playhead_samples = stop_samples as f64;
            a.stop_playback(cx);

            assert!(!a.transport.is_playing);
            assert!(a.last_stop_sample.is_some());
            // Playhead stays at stop position (does NOT jump back to Insert Marker on Stop).
            assert_eq!(a.transport.sample_position, a.last_stop_sample.unwrap());
            assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);

            // 3. Shift+Space (continue_play) resumes from last_stop_sample.
            a.last_stop_sample = Some(stop_samples);
            a.continue_play(cx);
            assert!(a.transport.is_playing);
            assert_eq!(a.transport.sample_position, stop_samples);

            // 4. Space while stopped jumps Playhead back to Insert Marker (4.0) and plays.
            a.stop_playback(cx);
            assert!(!a.transport.is_playing);
            a.toggle_play(cx);
            assert!(a.transport.is_playing);
            assert!((a.current_playhead_beat() - 4.0).abs() < 1e-4);

            // 5. Clicking Play while already playing restarts from Insert Marker (4.0).
            a.transport.sample_position = stop_samples;
            a.play_from_insert_marker(cx);
            assert!(a.transport.is_playing);
            assert!((a.current_playhead_beat() - 4.0).abs() < 1e-4);

            // 6. Separate Stop button: 1st click stops (keeps Insert Marker),
            //    2nd click while stopped rewinds Insert Marker & Playhead to 1.1.1 (beat 0.0).
            a.stop_transport(cx);
            assert!(!a.transport.is_playing);
            assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);
            a.stop_transport(cx);
            assert!(!a.transport.is_playing);
            assert!((a.insert_marker_beat - 0.0).abs() < 1e-6);
            assert!((a.current_playhead_beat() - 0.0).abs() < 1e-4);
            assert!(a.last_stop_sample.is_none());

            // 7. Play Selection starts at selection start and arms stop_at_sample at selection end.
            let tid = a.project.tracks[0].id;
            a.time_selection = Some(TimeSelection {
                track_id: tid,
                end_track_id: tid,
                anchor_beat: 2.0,
                head_beat: 6.0,
                lane: None,
                head_lane: None,
            });
            a.play_selection(cx);
            assert!(a.transport.is_playing);
            assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);
            assert!((a.current_playhead_beat() - 2.0).abs() < 1e-4);
            let expected_stop = beats_to_samples(6.0, sr, bpm);
            assert_eq!(a.play_selection_stop_sample, Some(expected_stop));

            // Engine auto-stop keeps Playhead at stop point (6.0) and preserves Insert Marker (2.0).
            a.handle_engine_auto_stop(expected_stop, cx);
            assert!(!a.transport.is_playing);
            assert!(a.play_selection_stop_sample.is_none());
            assert_eq!(a.last_stop_sample, Some(expected_stop));
            assert_eq!(a.transport.sample_position, expected_stop);
            assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);

            // 8. Scrub Area click/drag snaps to grid (1 beat), stays silent while held,
            //    preserves Insert Marker (2.0), and launches playback cleanly on mouse release.
            // x = 132px at 40 px/beat => 3.3 beats -> snaps to 3.0.
            a.start_scrub_area(px(132.0), &Modifiers::default(), cx);
            assert!(!a.transport.is_playing);
            assert!((a.current_playhead_beat() - 3.0).abs() < 1e-4);
            assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);
            a.handle_mouse_up(cx);
            assert!(a.transport.is_playing);
            assert!((a.current_playhead_beat() - 3.0).abs() < 1e-4);
            assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);

            // With snap-bypass modifier (Cmd on macOS, Ctrl elsewhere), Scrub Area seeks unsnapped
            // (pausing playback while held) and launches playback cleanly on release.
            let mut bypass_mods = Modifiers::default();
            #[cfg(target_os = "macos")]
            {
                bypass_mods.platform = true;
            }
            #[cfg(not(target_os = "macos"))]
            {
                bypass_mods.control = true;
            }
            a.start_scrub_area(px(132.0), &bypass_mods, cx);
            assert!(!a.transport.is_playing);
            assert!((a.current_playhead_beat() - 3.3).abs() < 1e-3);
            assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);
            a.handle_mouse_up(cx);
            assert!(a.transport.is_playing);
            assert!((a.current_playhead_beat() - 3.3).abs() < 1e-3);
            assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);

            // 9. Time Ruler scrub snaps to grid and respects Cmd/Ctrl snap-bypass without auto-playing.
            a.stop_playback(cx);
            a.start_scrub(
                ActivePanel::Arrangement,
                0.0,
                px(132.0),
                &Modifiers::default(),
                cx,
            );
            assert!(!a.transport.is_playing);
            assert!((a.current_playhead_beat() - 3.0).abs() < 1e-4);
            assert!((a.insert_marker_beat - 3.0).abs() < 1e-6);

            a.start_scrub(ActivePanel::Arrangement, 0.0, px(132.0), &bypass_mods, cx);
            assert!(!a.transport.is_playing);
            assert!((a.current_playhead_beat() - 3.3).abs() < 1e-3);
            assert!((a.insert_marker_beat - 3.3).abs() < 1e-3);
            a.drag_state = None;
        });
    }

    #[gpui_kit::test]
    fn marquee_time_frame_arrangement_snaps_to_grid_and_preserves_offsets_on_duplicate_and_paste(
        cx: &mut TestAppContext,
    ) {
        use daw_core::{ClipKind, MidiClip};
        use gpui_kit::{Bounds, point, px, size};

        let (_handle, app) = open_test_daw(cx);

        app.update(cx, |a, cx| {
            a.arrangement_grid = daw_ui::GridSettings {
                mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
                snap: true,
            };
            a.arrangement_view.px_per_beat = 40.0;
            a.arrangement_view.scroll_x = 0.0;
            a.arrangement_view.bounds.set(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(800.0), px(400.0)),
            ));
            a.arrangement_tracks_bounds.set(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(800.0), px(400.0)),
            ));

            // Ensure two MIDI tracks with off-grid clips inside bar 1 [0.0..4.0].
            a.project.tracks.clear();
            let t0 = a.project.add_track(TrackKind::Midi, Some("MIDI 1".into()));
            let t1 = a.project.add_track(TrackKind::Midi, Some("MIDI 2".into()));
            a.project.add_clip(
                t0,
                "OffGrid A",
                0.25,
                1.25,
                ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
            );
            a.project.add_clip(
                t1,
                "OffGrid B",
                1.75,
                0.75,
                ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
            );

            // Marquee drag across both tracks from raw 0.1 beats (4px) to 3.9 beats (156px).
            let t0_h = crate::ui::arrangement::track_main_height(a.project.track(t0).unwrap());
            a.apply_marquee_select_clips(4.0, 4.0, px(156.0), px(t0_h + 10.0), false);

            let sel = a.time_selection.expect("marquee should set time_selection");
            assert_eq!(sel.track_id, t0);
            assert_eq!(sel.end_track_id, t1);
            assert!((sel.start() - 0.0).abs() < 1e-6);
            assert!((sel.end() - 4.0).abs() < 1e-6);
            assert!((a.insert_marker_beat - 0.0).abs() < 1e-6);
            assert_eq!(a.selected_clips.len(), 2);

            // Duplicate preserves the 4-beat grid frame across both tracks.
            a.active_panel = ActivePanel::Arrangement;
            a.duplicate_selection(cx);

            let t0_starts: Vec<f64> = a
                .project
                .track(t0)
                .unwrap()
                .clips
                .iter()
                .map(|c| c.start_beat)
                .collect();
            let t1_starts: Vec<f64> = a
                .project
                .track(t1)
                .unwrap()
                .clips
                .iter()
                .map(|c| c.start_beat)
                .collect();
            assert_eq!(t0_starts.len(), 2);
            assert!((t0_starts[0] - 0.25).abs() < 1e-6);
            assert!((t0_starts[1] - 4.25).abs() < 1e-6);
            assert_eq!(t1_starts.len(), 2);
            assert!((t1_starts[0] - 1.75).abs() < 1e-6);
            assert!((t1_starts[1] - 5.75).abs() < 1e-6);

            let sel_after = a.time_selection.expect("duplicate should advance time_selection");
            assert!((sel_after.start() - 4.0).abs() < 1e-6);
            assert!((sel_after.end() - 8.0).abs() < 1e-6);
            assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);

            // Copy the [4.0..8.0] frame and paste at beat 12.0 across both tracks.
            a.copy_selection(cx);
            a.time_selection = Some(TimeSelection::point(t0, 12.0));
            a.paste_selection(cx);

            let t0_starts: Vec<f64> = a
                .project
                .track(t0)
                .unwrap()
                .clips
                .iter()
                .map(|c| c.start_beat)
                .collect();
            let t1_starts: Vec<f64> = a
                .project
                .track(t1)
                .unwrap()
                .clips
                .iter()
                .map(|c| c.start_beat)
                .collect();
            assert_eq!(t0_starts.len(), 3);
            assert!((t0_starts[2] - 12.25).abs() < 1e-6);
            assert_eq!(t1_starts.len(), 3);
            assert!((t1_starts[2] - 13.75).abs() < 1e-6);
            let after_paste = a.time_selection.expect("paste should advance insert point");
            assert!((after_paste.start() - 16.0).abs() < 1e-6);
        });
    }

    #[gpui_kit::test]
    fn marquee_time_frame_piano_roll_preserves_offsets_and_enter_toggles_notes_only(
        cx: &mut TestAppContext,
    ) {
        use daw_core::{ClipKind, MidiClip, MidiNote};
        use gpui_kit::{Bounds, Modifiers, MouseMoveEvent, point, px, size};

        let (_handle, app) = open_test_daw(cx);

        app.update(cx, |a, cx| {
            a.detail_grid = daw_ui::GridSettings {
                mode: daw_ui::GridMode::Fixed(daw_ui::FixedGrid::Quarter),
                snap: true,
            };
            a.detail_view.px_per_beat = 40.0;
            a.detail_view.scroll_x = 0.0;
            a.piano_roll_scroll_y = 0.0;
            a.detail_grid_bounds.set(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(800.0), px(1200.0)),
            ));

            a.project.tracks.clear();
            let tid = a.project.add_track(TrackKind::Midi, Some("Synth".into()));
            let mut midi = MidiClip::new(daw_core::SharedNotes::default());
            midi.notes.make_mut().push(MidiNote {
                pitch: 60,
                start_beat: 0.25,
                duration_beats: 0.5,
                velocity: 100,
                probability: 1.0,
            });
            let cid = a
                .project
                .add_clip(tid, "Pattern", 4.0, 16.0, ClipKind::Midi(midi))
                .unwrap();
            a.project.selected_track = tid;
            a.project.selected_clip = Some((tid, cid));
            a.active_panel = ActivePanel::ClipDetail;

            // Pitch 60 row Y in piano roll.
            let row_60 = (crate::ui::clip_detail::MAX_PITCH - 60) as f32;
            let y0 = px(row_60 * crate::ui::clip_detail::PIANO_ROW_H - 4.0);
            let y1 = px((row_60 + 1.0) * crate::ui::clip_detail::PIANO_ROW_H + 4.0);

            // Marquee drag from raw 0.1 beats (4px) to 3.9 beats (156px) -> snaps to [0.0, 4.0].
            a.start_marquee_select_notes(tid, cid, point(px(4.0), y0), false, cx);
            a.handle_mouse_move(
                &MouseMoveEvent {
                    position: point(px(156.0), y1),
                    pressed_button: Some(gpui_kit::MouseButton::Left),
                    modifiers: Modifiers::default(),
                },
                cx,
            );
            a.handle_mouse_up(cx);

            assert_eq!(a.selected_note_indices.len(), 1);
            let sel = a.time_selection.expect("piano roll marquee should set timespan");
            assert_eq!(sel.track_id, tid);
            assert!((sel.start() - 4.0).abs() < 1e-6);
            assert!((sel.end() - 8.0).abs() < 1e-6);
            assert!((a.insert_marker_beat - 4.0).abs() < 1e-6);

            // Duplicate with active timespan preserves the 0.25 offset in the next 4-beat bar.
            a.duplicate_selection(cx);
            let starts = |project: &Project| -> Vec<f64> {
                match &project.clip(tid, cid).unwrap().kind {
                    ClipKind::Midi(m) => {
                        let mut v: Vec<f64> = m.notes.iter().map(|n| n.start_beat).collect();
                        v.sort_by(f64::total_cmp);
                        v
                    }
                    _ => unreachable!(),
                }
            };
            let s = starts(&a.project);
            assert_eq!(s.len(), 2);
            assert!((s[0] - 0.25).abs() < 1e-6);
            assert!((s[1] - 4.25).abs() < 1e-6);
            let sel2 = a.time_selection.expect("duplicate should advance timespan");
            assert!((sel2.start() - 8.0).abs() < 1e-6);
            assert!((sel2.end() - 12.0).abs() < 1e-6);

            // Copy timespan [8.0..12.0] (rel [4.0..8.0], note at rel 4.25 -> offset 0.25) and paste at 12.0 (rel 8.0).
            a.copy_selection(cx);
            a.time_selection = Some(TimeSelection::point(tid, 12.0));
            a.paste_selection(cx);
            let s = starts(&a.project);
            assert_eq!(s.len(), 3);
            assert!((s[2] - 8.25).abs() < 1e-6);

            // Toggle to timespan via Enter, then back to notes-only via Enter.
            a.time_selection = Some(TimeSelection::range(tid, tid, 12.0, 16.0));
            assert!(a.toggle_midi_timespan_selection(cx));
            assert!(a.time_selection.is_none());
            assert_eq!(a.selected_note_indices.len(), 1);

            // In notes-only mode, duplicate places note right after its own end (8.25 + 0.5 = 8.75).
            a.duplicate_selection(cx);
            let s = starts(&a.project);
            assert_eq!(s.len(), 4);
            assert!((s[3] - 8.75).abs() < 1e-6);

            // Pressing Enter again restores the last timespan.
            assert!(a.toggle_midi_timespan_selection(cx));
            let restored = a.time_selection.expect("Enter should restore last timespan");
            assert!((restored.start() - 12.0).abs() < 1e-6);
            assert!((restored.end() - 16.0).abs() < 1e-6);
        });
    }

    #[gpui_kit::test]
    fn select_clip_sets_loopable_time_selection_and_multi_track_split_splits_all_spanned_clips(
        cx: &mut TestAppContext,
    ) {
        use daw_core::{ClipKind, MidiClip};

        let (_handle, app) = open_test_daw(cx);

        app.update(cx, |a, cx| {
            a.project.tracks.clear();
            let t0 = a.project.add_track(TrackKind::Midi, Some("Track 1".into()));
            let t1 = a.project.add_track(TrackKind::Midi, Some("Track 2".into()));
            let c0 = a
                .project
                .add_clip(
                    t0,
                    "Clip 1",
                    2.0,
                    8.0,
                    ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
                )
                .unwrap();
            let _c1 = a
                .project
                .add_clip(
                    t1,
                    "Clip 2",
                    0.0,
                    12.0,
                    ClipKind::Midi(MidiClip::new(daw_core::SharedNotes::default())),
                )
                .unwrap();

            // 1. Selecting a clip sets time_selection to [start, end] so Cmd+L loops it directly.
            a.project.loop_enabled = false;
            a.select_clip(t0, c0, cx);
            let sel = a.time_selection.expect("select_clip should set time_selection");
            assert_eq!(sel.track_id, t0);
            assert_eq!(sel.end_track_id, t0);
            assert!((sel.start() - 2.0).abs() < 1e-6);
            assert!((sel.end() - 10.0).abs() < 1e-6);
            assert!((a.insert_marker_beat - 2.0).abs() < 1e-6);

            a.toggle_loop(cx);
            assert!(a.project.loop_enabled);
            assert!((a.project.loop_start_beat - 2.0).abs() < 1e-6);
            assert!((a.project.loop_length_beats - 8.0).abs() < 1e-6);

            // 2. Multi-track timespan [4.0..8.0] across t0..=t1 + Cmd+E splits BOTH tracks' clips
            //    at 4.0 and 8.0 and selects both middle portions.
            a.time_selection = Some(TimeSelection::range(t0, t1, 4.0, 8.0));
            a.split_at_selection(cx);

            let t0_clips = &a.project.track(t0).unwrap().clips;
            let t1_clips = &a.project.track(t1).unwrap().clips;
            assert_eq!(t0_clips.len(), 3, "t0 clip [2..10] should split into [2..4], [4..8], [8..10]");
            assert_eq!(t1_clips.len(), 3, "t1 clip [0..12] should split into [0..4], [4..8], [8..12]");
            assert_eq!(a.selected_clips.len(), 2, "both split middle portions should be selected");
            for &(tid, cid) in &a.selected_clips {
                let clip = a.project.clip(tid, cid).unwrap();
                assert!((clip.start_beat - 4.0).abs() < 1e-6);
                assert!((clip.length_beats - 4.0).abs() < 1e-6);
            }
        });
    }

    #[test]
    fn resize_midi_note_start_keeps_end_pinned_and_respects_bounds() {
        use super::resize_midi_note_start;

        // Extend left: [1.0, 2.0] dragged -0.5 -> [0.5, 2.0]
        let (s, d) = resize_midi_note_start(1.0, 1.0, -0.5, 0.25, 0.25);
        assert!((s - 0.5).abs() < 1e-6);
        assert!((d - 1.5).abs() < 1e-6);

        // Extend left past 0.0: clamps start to 0.0, end stays 2.0
        let (s, d) = resize_midi_note_start(1.0, 1.0, -3.0, 0.25, 0.25);
        assert!((s - 0.0).abs() < 1e-6);
        assert!((d - 2.0).abs() < 1e-6);

        // Shrink right past end: clamps duration to min_len, end stays 2.0
        let (s, d) = resize_midi_note_start(1.0, 1.0, 2.0, 0.25, 0.25);
        assert!((s - 1.75).abs() < 1e-6);
        assert!((d - 0.25).abs() < 1e-6);

        // Already shorter than min_len: dragging right must not jump left
        let (s, d) = resize_midi_note_start(1.0, 0.125, 0.25, 0.25, 0.25);
        assert!((s - 1.0).abs() < 1e-6);
        assert!((d - 0.125).abs() < 1e-6);
    }

    #[gpui_kit::test]
    fn resize_midi_notes_from_start_and_end_works_in_both_modes(cx: &mut TestAppContext) {
        use super::{DragState, MidiNoteResizeEdge};
        use daw_core::{ClipKind, MidiClip, MidiNote};
        use daw_ui::{FixedGrid, GridMode, GridSettings};
        use gpui_kit::{Modifiers, MouseButton, MouseMoveEvent, point};

        let (_handle, app) = open_test_daw(cx);

        app.update(cx, |a, cx| {
            a.project.tracks.clear();
            let t0 = a.project.add_track(TrackKind::Midi, Some("Track 1".into()));
            let c0 = a
                .project
                .add_clip(
                    t0,
                    "MIDI",
                    0.0,
                    8.0,
                    ClipKind::Midi(MidiClip::new(vec![
                        MidiNote {
                            pitch: 60,
                            start_beat: 1.0,
                            duration_beats: 1.0,
                            velocity: 100,
                            probability: 1.0,
                        },
                        MidiNote {
                            pitch: 64,
                            start_beat: 0.25,
                            duration_beats: 0.75,
                            velocity: 100,
                            probability: 1.0,
                        },
                    ])),
                )
                .unwrap();

            a.detail_view.px_per_beat = 64.0;
            a.detail_grid = GridSettings {
                snap: true,
                mode: GridMode::Fixed(FixedGrid::Sixteenth),
            };

            let make_move = |x: f32| MouseMoveEvent {
                position: point(px(x), px(100.0)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            };

            // 1. Resize note 0 from the beginning with draw_mode = false.
            a.piano_roll_draw_mode = false;
            a.selected_note_indices.clear();
            a.selected_note_indices.insert(0);
            a.snapshot_selected_notes_for_drag(t0, c0);
            a.drag_state = Some(DragState::ResizeMidiNote {
                track_id: t0,
                clip_id: c0,
                note_idx: 0,
                orig_pitch: 60,
                orig_start_beat: 1.0,
                orig_duration_beats: 1.0,
                edge: MidiNoteResizeEdge::Start,
                start_x: px(100.0),
                has_dragged: false,
            });
            // Drag left by 32px = -0.5 beats -> start 0.5, duration 1.5 (end pinned at 2.0)
            a.handle_mouse_move(&make_move(68.0), cx);
            a.handle_mouse_up(cx);
            if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
                assert!((m.notes[0].start_beat - 0.5).abs() < 1e-6);
                assert!((m.notes[0].duration_beats - 1.5).abs() < 1e-6);
            } else {
                panic!("expected midi clip");
            }

            // 2. Multi-note resize from the beginning with draw_mode = true.
            a.piano_roll_draw_mode = true;
            a.selected_note_indices.clear();
            a.selected_note_indices.insert(0);
            a.selected_note_indices.insert(1);
            a.snapshot_selected_notes_for_drag(t0, c0);
            a.drag_state = Some(DragState::ResizeMidiNote {
                track_id: t0,
                clip_id: c0,
                note_idx: 0,
                orig_pitch: 60,
                orig_start_beat: 0.5,
                orig_duration_beats: 1.5,
                edge: MidiNoteResizeEdge::Start,
                start_x: px(100.0),
                has_dragged: false,
            });
            // Drag left by 32px = -0.5 beats:
            // note 0: [0.5, 2.0] -> [0.0, 2.0] (dur 2.0)
            // note 1: [0.25, 1.0] -> clamped to [0.0, 1.0] (dur 1.0)
            a.handle_mouse_move(&make_move(68.0), cx);
            a.handle_mouse_up(cx);
            if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
                assert!((m.notes[0].start_beat - 0.0).abs() < 1e-6);
                assert!((m.notes[0].duration_beats - 2.0).abs() < 1e-6);
                assert!((m.notes[1].start_beat - 0.0).abs() < 1e-6);
                assert!((m.notes[1].duration_beats - 1.0).abs() < 1e-6);
            } else {
                panic!("expected midi clip");
            }

            // 3. Resize note 0 from the end with draw_mode = true.
            a.selected_note_indices.clear();
            a.selected_note_indices.insert(0);
            a.snapshot_selected_notes_for_drag(t0, c0);
            a.drag_state = Some(DragState::ResizeMidiNote {
                track_id: t0,
                clip_id: c0,
                note_idx: 0,
                orig_pitch: 60,
                orig_start_beat: 0.0,
                orig_duration_beats: 2.0,
                edge: MidiNoteResizeEdge::End,
                start_x: px(100.0),
                has_dragged: false,
            });
            // Drag right by 64px = +1.0 beat -> start stays 0.0, duration 3.0
            a.handle_mouse_move(&make_move(164.0), cx);
            a.handle_mouse_up(cx);
            if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
                assert!((m.notes[0].start_beat - 0.0).abs() < 1e-6);
                assert!((m.notes[0].duration_beats - 3.0).abs() < 1e-6);
            } else {
                panic!("expected midi clip");
            }
        });
    }

    #[gpui_kit::test]
    fn midi_velocity_and_probability_ramp_randomize_and_reset(cx: &mut gpui_kit::TestAppContext) {
        use super::MidiLaneKind;
        use daw_core::{ClipKind, MidiClip, MidiNote, TrackKind};

        let (_handle, app) = open_test_daw(cx);
        app.update(cx, |a, cx| {
            a.project.tracks.clear();
            let t0 = a.project.add_track(TrackKind::Midi, Some("Track 1".into()));
            let c0 = a
                .project
                .add_clip(
                    t0,
                    "Expr",
                    0.0,
                    4.0,
                    ClipKind::Midi(MidiClip::new(vec![
                        MidiNote::new(60, 100, 0.0, 0.5),
                        MidiNote::new(64, 100, 1.0, 0.5),
                        MidiNote::new(67, 100, 2.0, 0.5),
                    ])),
                )
                .unwrap();
            a.detail_view.px_per_beat = 64.0;
            a.detail_view.scroll_x = 0.0;
            a.velocity_lane_bounds.set(Bounds::new(
                gpui_kit::point(px(0.0), px(0.0)),
                size(px(400.0), px(76.0)),
            ));
            a.probability_lane_bounds.set(Bounds::new(
                gpui_kit::point(px(0.0), px(0.0)),
                size(px(400.0), px(76.0)),
            ));

            // Linear ramp across beats [0.0..2.0] (x = [0..128]) from norm 0.0 -> 1.0
            a.snapshot_all_notes_for_drag(t0, c0);
            assert!(a.apply_midi_lane_ramp(
                t0,
                c0,
                MidiLaneKind::Velocity,
                px(0.0),
                0.0,
                px(128.0),
                1.0
            ));
            if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
                assert_eq!(m.notes[0].velocity, 1);
                assert!((m.notes[1].velocity as i32 - 64).abs() <= 1);
                assert_eq!(m.notes[2].velocity, 127);
            }

            // Reset note 0 velocity to default (100)
            a.reset_midi_lane_note(t0, c0, MidiLaneKind::Velocity, 0, cx);
            if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
                assert_eq!(m.notes[0].velocity, 100);
            }

            // Randomize probability only for selected note 1
            a.selected_note_indices.clear();
            a.selected_note_indices.insert(1);
            a.probability_randomize_amount = 0.5;
            a.randomize_midi_lane(t0, c0, MidiLaneKind::Probability, cx);
            if let ClipKind::Midi(m) = &a.project.clip(t0, c0).unwrap().kind {
                assert_eq!(m.notes[0].probability, 1.0);
                assert!((0.0..=1.0).contains(&m.notes[1].probability));
                assert_eq!(m.notes[2].probability, 1.0);
            }
        });
    }

    #[gpui_kit::test]
    fn mixer_device_slots_visibility_and_direct_actions(cx: &mut gpui_kit::TestAppContext) {
        use daw_core::{PluginDescriptor, PluginFormat, PluginKind, TrackKind};

        let (_handle, app) = open_test_daw(cx);
        app.update(cx, |a, cx| {
            a.project.tracks.clear();
            let t0 = a.project.add_track(TrackKind::Audio, Some("Drums".into()));
            let t1 = a.project.add_track(TrackKind::Midi, Some("Synth".into()));
            a.project.selected_track = t0;

            // With no devices, mixer device slots stay collapsed.
            assert_eq!(a.max_track_devices(), 0);
            assert!(!a.mixer_devices_visible());
            a.show_mixer_io = false;
            assert_eq!(a.mixer_strip_w(false), 82.0);
            assert_eq!(a.mixer_strip_step_w(), 83.0);

            // Adding a device on an unselected track surfaces device slots and widens strips.
            let desc = PluginDescriptor {
                id: "test.clipper".into(),
                name: "Clipper".into(),
                vendor: "Test".into(),
                format: PluginFormat::Clap,
                kind: PluginKind::Effect,
                uri: "test://clipper".into(),
            };
            let dev_id = a.project.add_device(t1, desc).expect("add device slot");
            assert_eq!(a.max_track_devices(), 1);
            assert!(a.mixer_devices_visible());
            assert_eq!(a.mixer_strip_w(false), 108.0);
            assert_eq!(a.mixer_strip_step_w(), 109.0);

            assert!(!a.project.track(t1).unwrap().devices[0].bypassed);

            // Toggling bypass and opening editor on t1 leaves selected_track on t0.
            a.toggle_device_bypass(t1, dev_id, cx);
            assert!(a.project.track(t1).unwrap().devices[0].bypassed);
            assert_eq!(a.project.selected_track, t0);

            a.open_device_editor(t1, dev_id, cx);
            assert_eq!(a.project.selected_track, t0);

            // Hiding mixer device slots via the toggle collapses strip width when I-O is off.
            a.toggle_mixer_devices(cx);
            assert!(!a.show_mixer_devices);
            assert!(!a.mixer_devices_visible());
            assert_eq!(a.mixer_strip_w(false), 82.0);
        });
    }

    #[gpui_kit::test]
    fn command_palette_smart_prioritization_and_plugin_ordering(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::ui::command_palette::{PaletteCommand, build_palette_model};
        use daw_core::{MidiNote, PluginDescriptor, PluginFormat, PluginKind, TrackKind};

        let (_handle, app) = open_test_daw(cx);
        app.update(cx, |a, _cx| {
            a.project.tracks.clear();
            let audio_id = a.project.add_track(TrackKind::Audio, Some("Vocals".into()));
            let midi_id = a.project.add_track(TrackKind::Midi, Some("Lead".into()));

            let fx_desc = PluginDescriptor {
                id: "fx.alpha".into(),
                name: "Alpha EQ".into(),
                vendor: "Acme".into(),
                format: PluginFormat::Vst3,
                kind: PluginKind::Effect,
                uri: "test://alpha-eq".into(),
            };
            let inst_desc = PluginDescriptor {
                id: "inst.zebra".into(),
                name: "Zebra Synth".into(),
                vendor: "Acme".into(),
                format: PluginFormat::Clap,
                kind: PluginKind::Instrument,
                uri: "test://zebra".into(),
            };
            a.scanned_plugins = Arc::from([fx_desc.clone(), inst_desc.clone()]);

            // 1. MIDI track without an instrument: Instruments rank ahead of Effects
            a.project.selected_track = midi_id;
            a.project.selected_clip = None;
            a.selected_clips.clear();
            a.active_panel = ActivePanel::Arrangement;
            let model = build_palette_model(a);
            assert_eq!(model.groups[0].heading().unwrap().as_ref(), "Track — Lead");
            let plugin_cmds: Vec<&PluginDescriptor> = model
                .commands
                .iter()
                .flatten()
                .filter_map(|c| match c {
                    PaletteCommand::InsertPlugin(_, d) => Some(d),
                    _ => None,
                })
                .collect();
            assert_eq!(plugin_cmds.len(), 2);
            assert_eq!(plugin_cmds[0].kind, PluginKind::Instrument);
            assert_eq!(plugin_cmds[1].kind, PluginKind::Effect);

            // 2. Audio track: Effects rank ahead of Instruments
            a.project.selected_track = audio_id;
            let model = build_palette_model(a);
            assert_eq!(
                model.groups[0].heading().unwrap().as_ref(),
                "Track — Vocals"
            );
            let plugin_cmds: Vec<&PluginDescriptor> = model
                .commands
                .iter()
                .flatten()
                .filter_map(|c| match c {
                    PaletteCommand::InsertPlugin(_, d) => Some(d),
                    _ => None,
                })
                .collect();
            assert_eq!(plugin_cmds[0].kind, PluginKind::Effect);
            assert_eq!(plugin_cmds[1].kind, PluginKind::Instrument);

            // 3. MIDI Clip in Piano Roll with selected notes: Piano Roll group promoted to #1
            a.project.selected_track = midi_id;
            let notes = vec![MidiNote {
                pitch: 60,
                velocity: 100,
                probability: 1.0,
                start_beat: 0.0,
                duration_beats: 1.0,
            }];
            let clip_id = a
                .project
                .add_clip(
                    midi_id,
                    "Hook",
                    0.0,
                    4.0,
                    ClipKind::Midi(MidiClip {
                        notes: SharedNotes::from(notes),
                        offset_beats: 0.0,
                    }),
                )
                .expect("add midi clip");
            a.project.selected_clip = Some((midi_id, clip_id));
            a.selected_clips.insert((midi_id, clip_id));
            a.active_panel = ActivePanel::ClipDetail;
            a.selected_note_indices.insert(0);

            let model = build_palette_model(a);
            assert!(
                model.groups[0]
                    .heading()
                    .unwrap()
                    .as_ref()
                    .starts_with("Piano Roll")
            );
            assert!(
                model.commands[0]
                    .iter()
                    .any(|c| matches!(c, PaletteCommand::TransposeNotes(12)))
            );

            // 4. Master track selected: non-deletable/non-soloable commands omitted
            a.project.selected_track = a.project.master.id;
            a.project.selected_clip = None;
            a.selected_clips.clear();
            a.active_panel = ActivePanel::Arrangement;
            let model = build_palette_model(a);
            assert!(
                !model
                    .commands
                    .iter()
                    .flatten()
                    .any(|c| matches!(c, PaletteCommand::DeleteTrack(_) | PaletteCommand::ToggleSolo(_)))
            );
        });
    }

    #[gpui_kit::test]
    fn command_palette_open_close_occlusion_and_execution(cx: &mut gpui_kit::TestAppContext) {
        use crate::ui::command_palette::{PaletteCommand, execute_palette_command};
        use daw_core::TrackKind;

        let (handle, app) = open_test_daw(cx);
        handle
            .update(cx, |_, window, cx| {
                app.update(cx, |a, cx| {
                    a.project.tracks.clear();
                    let t0 = a.project.add_track(TrackKind::Midi, Some("Keys".into()));
                    a.project.selected_track = t0;

                    assert!(!a.command_palette_open);
                    a.update_overlay_layout_state();
                    assert!(!a.overlay_layout.borrow().occluded);

                    // Toggle open occludes LiveOverlay
                    a.toggle_command_palette(cx);
                    assert!(a.command_palette_open);
                    a.update_overlay_layout_state();
                    assert!(a.overlay_layout.borrow().occluded);

                    // Execute Mute Track and Add Audio Track via palette executor
                    execute_palette_command(a, PaletteCommand::ToggleMute(t0), window, cx);
                    assert!(a.project.track(t0).unwrap().muted);

                    let before_tracks = a.project.tracks.len();
                    execute_palette_command(
                        a,
                        PaletteCommand::AddTrack(TrackKind::Audio),
                        window,
                        cx,
                    );
                    assert_eq!(a.project.tracks.len(), before_tracks + 1);

                    // Close palette clears occlusion
                    a.close_command_palette_with_window(window, cx);
                    assert!(!a.command_palette_open);
                    a.update_overlay_layout_state();
                    assert!(!a.overlay_layout.borrow().occluded);
                });
            })
            .expect("window update");
    }

    #[gpui_kit::test]
    fn command_palette_focus_selection_escape_and_modal_transitions(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{PendingUnsavedAction, TransportEditField};

        let (handle, app) = open_test_daw(cx);
        let mut visual_cx = gpui_kit::VisualTestContext::from_window(handle.into(), cx);

        // 1. Opening palette while editing transport commits transport without stealing focus,
        //    and selects the first command immediately.
        visual_cx.update(|window, cx| {
            app.update(cx, |a, cx| {
                a.begin_edit_transport(TransportEditField::Bpm, window, cx);
                assert!(a.editing_transport.is_some());
                a.open_command_palette(cx);
                assert!(a.editing_transport.is_none());
                assert!(a.command_palette_open);
            });
        });
        visual_cx.run_until_parked();

        visual_cx.read(|cx| {
            let a = app.read(cx);
            assert!(a.command_palette_open);
            assert!(
                a.command_palette_state.read(cx).selected_index().is_some(),
                "first command should be selected on open"
            );
        });

        // 2. Pressing Escape closes the palette without clearing an active time selection.
        visual_cx.update(|_window, cx| {
            app.update(cx, |a, cx| {
                a.time_selection = Some(TimeSelection::point(a.project.selected_track, 4.0));
                cx.notify();
            });
        });
        visual_cx.run_until_parked();
        visual_cx.simulate_keystrokes("escape");
        visual_cx.run_until_parked();

        visual_cx.read(|cx| {
            let a = app.read(cx);
            assert!(
                !a.command_palette_open,
                "Escape should close the command palette"
            );
            assert!(
                a.time_selection.is_some(),
                "Escape closing the palette must not clear the active time selection"
            );
        });

        // 3. Triggering Unsaved Changes modals while palette is open closes the palette
        //    and schedules focus restoration.
        visual_cx.update(|_window, cx| {
            app.update(cx, |a, cx| {
                a.add_track(daw_core::TrackKind::Audio, cx);
                assert!(a.history.is_dirty());

                a.open_command_palette(cx);
                assert!(a.command_palette_open);
                a.request_new_project(cx);
                assert!(!a.command_palette_open);
                assert!(a.command_palette_restore_focus_pending);
                assert_eq!(
                    a.pending_unsaved_action,
                    Some(PendingUnsavedAction::NewProject)
                );

                a.cancel_pending_unsaved_action(cx);
                a.open_command_palette(cx);
                assert!(a.command_palette_open);
                a.request_quit(cx);
                assert!(!a.command_palette_open);
                assert!(a.command_palette_restore_focus_pending);
                assert_eq!(a.pending_unsaved_action, Some(PendingUnsavedAction::Quit));
            });
        });
    }

    #[gpui_kit::test]
    fn warp_markers_snap_drag_isolation_and_shift_slide(cx: &mut gpui_kit::TestAppContext) {
        use daw_core::{AudioBuffer, AudioClip, ClipKind, TrackKind};
        use daw_ui::{FixedGrid, GridMode, GridSettings};
        use gpui_kit::Modifiers;

        let (handle, app) = open_test_daw(cx);
        let mut visual_cx = gpui_kit::VisualTestContext::from_window(handle.into(), cx);

        let primary_mod = || {
            #[cfg(target_os = "macos")]
            {
                Modifiers {
                    platform: true,
                    ..Default::default()
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                Modifiers {
                    control: true,
                    ..Default::default()
                }
            }
        };

        visual_cx.update(|_window, cx| {
            app.update(cx, |a, cx| {
                a.project.bpm = 120.0;
                // 4.0 seconds = 8.0 beats at 120 BPM.
                let tid = a.project.add_track(TrackKind::Audio, Some("Audio".into()));
                let src = Arc::new(AudioBuffer::from_stereo(
                    48_000,
                    vec![0.5; 48_000 * 4],
                    vec![0.5; 48_000 * 4],
                ));
                let cid = a
                    .project
                    .add_clip(
                        tid,
                        "Loop",
                        0.0,
                        8.0,
                        ClipKind::Audio(AudioClip::new(src, "loop.wav".into(), None)),
                    )
                    .unwrap();
                a.select_clip(tid, cid, cx);
                a.detail_view.px_per_beat = 100.0;
                a.detail_grid = GridSettings {
                    mode: GridMode::Fixed(FixedGrid::Quarter),
                    snap: true,
                };

                // 1. Enabling Warp creates Ableton's default Start (0.0s -> 0.0b) & End (4.0s -> 8.0b) markers.
                a.toggle_audio_clip_warp(tid, cid, cx);
                {
                    let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                        panic!("audio");
                    };
                    assert!(audio.warp.enabled);
                    assert_eq!(audio.warp.markers.len(), 2);
                    assert!((audio.warp.markers[0].source_sec - 0.0).abs() < 1e-9);
                    assert!((audio.warp.markers[0].beat - 0.0).abs() < 1e-9);
                    assert!((audio.warp.markers[1].source_sec - 4.0).abs() < 1e-9);
                    assert!((audio.warp.markers[1].beat - 8.0).abs() < 1e-9);
                }

                // 2. Snap ON + no modifier -> snaps to 1.0 beat grid; Snap ON + Cmd/Ctrl -> free.
                a.update_snap_bypass(&Modifiers::default());
                let snap = a.detail_snap_beats();
                assert!((snap - 1.0).abs() < 1e-9);
                let raw_beat = 2.37;
                let snapped_beat = daw_ui::snap_to_grid(raw_beat, snap);
                a.insert_audio_warp_marker(tid, cid, snapped_beat, raw_beat, cx);

                // Cmd/Ctrl inverts snap (ON -> OFF), placing at exact raw beat 4.37.
                a.update_snap_bypass(&primary_mod());
                assert_eq!(a.detail_snap_beats(), 0.0);
                a.insert_audio_warp_marker(tid, cid, 4.37, 4.37, cx);

                // Snap OFF + Cmd/Ctrl inverts snap (OFF -> ON), placing at snapped beat 6.0.
                a.detail_grid.snap = false;
                a.update_snap_bypass(&primary_mod());
                let snap_inv = a.detail_snap_beats();
                assert!((snap_inv - 1.0).abs() < 1e-9);
                let snapped_6 = daw_ui::snap_to_grid(5.82, snap_inv);
                a.insert_audio_warp_marker(tid, cid, snapped_6, 5.82, cx);
                a.detail_grid.snap = true;
                a.update_snap_bypass(&Modifiers::default());

                // Markers are now: [Start(0.0), M1(2.0), M2(4.37), M3(6.0), End(8.0)].
                {
                    let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                        panic!("audio");
                    };
                    assert_eq!(audio.warp.markers.len(), 5);
                    assert!((audio.warp.markers[0].beat - 0.0).abs() < 1e-6);
                    assert!((audio.warp.markers[1].beat - 2.0).abs() < 1e-6);
                    assert!((audio.warp.markers[2].beat - 4.37).abs() < 1e-6);
                    assert!((audio.warp.markers[3].beat - 6.0).abs() < 1e-6);
                    assert!((audio.warp.markers[4].beat - 8.0).abs() < 1e-6);
                }

                // 3. Drag middle marker (idx 2, between 2.0 and 6.0) with grid snap ON:
                //    +80 px = +0.80 beats from 4.37 -> raw 5.17 -> snaps to 5.0.
                //    Outer segments, clip start/end, and clip region MUST remain 100% locked!
                a.start_drag_warp_marker(tid, cid, 2, px(500.0), false, cx);
                a.update_drag_warp_marker(tid, cid, 2, px(500.0), 4.37, false, px(580.0), cx);
                {
                    let clip = a.project.clip(tid, cid).unwrap();
                    let ClipKind::Audio(audio) = &clip.kind else {
                        panic!("audio");
                    };
                    let map = audio.warp_map();
                    assert!((audio.warp.markers[2].beat - 5.0).abs() < 1e-6);
                    assert!((audio.warp.markers[1].beat - 2.0).abs() < 1e-6);
                    assert!((audio.warp.markers[3].beat - 6.0).abs() < 1e-6);
                    assert!((map.start_beat() - 0.0).abs() < 1e-6);
                    assert!((map.end_beat() - 8.0).abs() < 1e-6);
                    assert!((audio.offset_beats - 0.0).abs() < 1e-6);
                    assert!((clip.loop_length_beats - 8.0).abs() < 1e-6);
                }

                // 4. Mid-drag Cmd/Ctrl bypasses snap -> exact unsnapped 5.17 beats.
                a.update_snap_bypass(&primary_mod());
                a.update_drag_warp_marker(tid, cid, 2, px(500.0), 4.37, false, px(580.0), cx);
                {
                    let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                        panic!("audio");
                    };
                    assert!((audio.warp.markers[2].beat - 5.17).abs() < 1e-6);
                }

                // 5. Dragging into neighbor marker (6.0) with snap ON stops cleanly on grid 5.0
                //    instead of crushing the segment to 5.999.
                a.update_snap_bypass(&Modifiers::default());
                a.update_drag_warp_marker(tid, cid, 2, px(500.0), 4.37, false, px(750.0), cx);
                {
                    let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                        panic!("audio");
                    };
                    assert!((audio.warp.markers[2].beat - 5.0).abs() < 1e-6);
                }
                a.handle_mouse_up(cx);

                // 6. Dragging M1 (idx 1 at 2.0) left compresses [Start, M1] instead of pushing audio before 0.0.
                a.start_drag_warp_marker(tid, cid, 1, px(200.0), false, cx);
                a.update_drag_warp_marker(tid, cid, 1, px(200.0), 2.0, false, px(100.0), cx);
                {
                    let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                        panic!("audio");
                    };
                    let map = audio.warp_map();
                    assert!((audio.warp.markers[1].beat - 1.0).abs() < 1e-6);
                    assert!((map.start_beat() - 0.0).abs() < 1e-6);
                    assert!((map.end_beat() - 8.0).abs() < 1e-6);
                }
                a.handle_mouse_up(cx);

                // 7. After deleting the End marker (idx 4), dragging the new last marker (idx 3 at 6.0)
                //    stretches ONLY [idx 2 -> idx 3]; trailing audio stays unstretched at 120 BPM.
                a.delete_audio_warp_marker(tid, cid, 4, cx);
                a.start_drag_warp_marker(tid, cid, 3, px(600.0), false, cx);
                a.update_drag_warp_marker(tid, cid, 3, px(600.0), 6.0, false, px(700.0), cx);
                {
                    let clip = a.project.clip(tid, cid).unwrap();
                    let ClipKind::Audio(audio) = &clip.kind else {
                        panic!("audio");
                    };
                    let map = audio.warp_map();
                    assert!((audio.warp.markers[3].beat - 7.0).abs() < 1e-6);
                    assert!((audio.warp.seg_bpm - 120.0).abs() < 1e-6);
                    assert!((map.end_beat() - 9.0).abs() < 1e-6);
                    assert!((audio.offset_beats - 0.0).abs() < 1e-6);
                    assert!((clip.loop_length_beats - 8.0).abs() < 1e-6);
                }
                a.handle_mouse_up(cx);

                // 8. Shift+Drag right pulls earlier audio rightward under the fixed marker beat.
                let before_src = match &a.project.clip(tid, cid).unwrap().kind {
                    ClipKind::Audio(audio) => audio.warp.markers[1].source_sec,
                    _ => unreachable!(),
                };
                a.start_drag_warp_marker(tid, cid, 1, px(100.0), true, cx);
                a.update_drag_warp_marker(tid, cid, 1, px(100.0), 1.0, true, px(150.0), cx);
                {
                    let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                        panic!("audio");
                    };
                    assert!((audio.warp.markers[1].beat - 1.0).abs() < 1e-6);
                    assert!(
                        audio.warp.markers[1].source_sec < before_src,
                        "Shift+dragging right should pull earlier audio under the fixed beat"
                    );
                }
                a.handle_mouse_up(cx);

                // 9. Deleting down to 1 marker stops at 1 (cannot delete the last remaining marker),
                //    and dragging that sole marker translates rigidly without touching the Clip Region.
                while let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind {
                    if audio.warp.markers.len() <= 1 {
                        break;
                    }
                    a.delete_audio_warp_marker(tid, cid, audio.warp.markers.len() - 1, cx);
                }
                a.delete_audio_warp_marker(tid, cid, 0, cx);
                {
                    let ClipKind::Audio(audio) = &a.project.clip(tid, cid).unwrap().kind else {
                        panic!("audio");
                    };
                    assert_eq!(audio.warp.markers.len(), 1, "last remaining marker cannot be deleted");
                }
                a.start_drag_warp_marker(tid, cid, 0, px(0.0), false, cx);
                a.update_drag_warp_marker(tid, cid, 0, px(0.0), 0.0, false, px(100.0), cx);
                {
                    let clip = a.project.clip(tid, cid).unwrap();
                    let ClipKind::Audio(audio) = &clip.kind else {
                        panic!("audio");
                    };
                    assert!((audio.warp.markers[0].beat - 1.0).abs() < 1e-6);
                    assert!((audio.offset_beats - 0.0).abs() < 1e-6);
                    assert!((clip.loop_length_beats - 8.0).abs() < 1e-6);
                    assert!((audio.playback_offset_secs(120.0) - (-0.5)).abs() < 1e-6);
                }
                a.handle_mouse_up(cx);
            });
        });
    }
}
