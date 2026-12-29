//! Keeping the audio engine and the overlay above the window up to date.

use std::sync::Arc;
use std::rc::Rc;
use std::sync::atomic::AtomicU64;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use daw_core::{DawHost, EngineCommand, TrackId};
use daw_engine::AudioEngine;
use daw_host::{
    DigitStyle, FaderStyle, KnobStyle, LiveOverlay, OverlayRect, OverlayStyle, OverlayTick,
};
use daw_ui::{KNOB_ANGLES, KnobRadii, theme};
use gpui_kit::*;

use super::{DawApp, TransportEditField};

impl<H: DawHost> DawApp<H> {
    /// Free what the audio thread replaces shortly after each engine command, for as long as
    /// `engine` lives. Without commands this never wakes up.
    pub(super) fn collect_retired_resources(engine: &mut AudioEngine, cx: &mut Context<Self>) {
        /// Longer than the longest audio block, after which the command has run.
        const DELAY: Duration = Duration::from_millis(200);
        let (command_tx, command_rx) = async_channel::bounded(1);
        engine.set_on_command(move || {
            let _ = command_tx.try_send(());
        });
        cx.spawn(async move |this, cx| {
            while command_rx.recv().await.is_ok() {
                cx.background_executor().timer(DELAY).await;
                let _ = this.update(cx, |app, _| app.engine.as_mut().map(AudioEngine::drain_retired));
            }
        })
        .detach();
    }

    pub(super) fn sync_engine(&mut self, cx: &mut Context<Self>) {
        if let Some(ref mut eng) = self.engine {
            eng.sync_project(&self.project);
            eng.send(EngineCommand::WatchDevices(self.project.selected_track));
            eng.drain_retired();
        }
        self.sync_automated_params();
        self.redraw_automated_controls(cx);
    }

    pub(super) fn sync_track_clips_only(&mut self, track_id: TrackId) {
        let Some(clips) = self.project.track(track_id).map(|t| &t.clips) else {
            return;
        };
        if let Some(ref mut eng) = self.engine {
            eng.sync_track_clips(track_id, clips);
            eng.drain_retired();
        }
    }

    pub(super) fn sync_tracks_clips_only(&mut self, track_ids: impl IntoIterator<Item = TrackId>) {
        let mut seen = HashSet::new();
        for tid in track_ids {
            if seen.insert(tid) {
                self.sync_track_clips_only(tid);
            }
        }
    }

    #[inline]
    pub fn overlay_active(&self) -> bool {
        self.overlay
            .borrow()
            .as_ref()
            .is_some_and(LiveOverlay::is_ready)
    }

    #[inline]
    pub(super) fn needs_ui_tick(&self) -> bool {
        self.recording.is_some()
            || self.follow_needs_tick()
            || (self.transport.is_playing && self.has_automated_choices())
            || (self.transport.is_playing
                && self
                    .engine
                    .as_ref()
                    .is_some_and(AudioEngine::has_active_midi_out))
    }

    pub fn update_overlay_layout_state(&self) {
        let mut layout = self.overlay_layout.borrow_mut();
        layout.beats_per_bar = self.project.beats_per_bar;
        layout.arr_px_per_beat = self.arrangement.view.px_per_beat;
        layout.arr_scroll_x = self.arrangement.view.scroll_x;
        if self.project.selected_clip.is_none() {
            layout.detail_open = false;
            layout.detail_clip = OverlayRect::default();
        }
        layout.preview = self.browser.playhead;
        if !self.settings.browser.visible || self.browser.preview.is_none() {
            layout.preview_clip = OverlayRect::default();
        }
        layout.occluded = self.settings_window.open
            || self.palette.open
            || self.pending_unsaved_action.is_some()
            || self.open_menus.any();
        layout.needs_ui_tick = self.needs_ui_tick();
        layout.automates_open_window = self.automates_open_window();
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

    pub(super) fn attach_overlay_if_needed(&mut self, window: &Window, cx: &mut Context<Self>) {
        let t = theme();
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
        let (tx, rx) = async_channel::bounded::<OverlayTick>(2);
        let transport = eng.shared_transport();
        let meters = eng.shared_meters();
        let scopes = eng.shared_scopes();
        let knob = KnobRadii::new(t.slider.knob);
        let style = OverlayStyle {
            playhead: t.colors.accent,
            // The waveform under it already has the accent colour.
            preview_playhead: t.colors.text_primary,
            playhead_w: t.stroke.thick,
            playhead_cap: t.timeline.marker,
            time: DigitStyle {
                color: t.colors.text_primary,
                size: t.text.title,
                weight: t.weight.strong.0,
            },
            bars: DigitStyle {
                color: t.colors.accent,
                size: t.text.title,
                weight: t.weight.medium.0,
            },
            meter_low: t.colors.meter_green,
            meter_mid: t.colors.meter_amber,
            meter_high: t.colors.meter_red,
            meter_peak_opacity: t.opacity.meter_peak,
            meter_gap: t.meter.channel_gap,
            meter_held_h: t.stroke.thin,
            scope: t.colors.accent,
            scope_w: t.stroke.thin,
            knob: KnobStyle {
                lit: t.colors.automation,
                hand: t.colors.text_primary,
                line_w: t.stroke.thick,
                scale_radius: knob.scale,
                scale_angles: KNOB_ANGLES,
                hand_radii: knob.hand,
            },
            fader: FaderStyle {
                cap: t.colors.text_primary,
                edge: t.colors.bg_dark,
                cap_h: t.slider.fader_cap,
                inset: t.stroke.thin,
                radius: t.radius.small,
                border: t.stroke.thin,
                grip: (t.slider.fader_grip, t.stroke.thick),
            },
        };
        if let Some(overlay) =
            LiveOverlay::attach(window, transport, meters, scopes, &style, ticks, commits, Some(tx))
        {
            overlay.set_monitoring_active(self.has_any_monitoring_track());
            *self.overlay.borrow_mut() = Some(overlay);
            // Ends when this overlay is gone, which closes the channel.
            cx.spawn(async move |this, cx| {
                while let Ok(tick) = rx.recv().await {
                    let _ = this.update(cx, |app, cx| match tick {
                        OverlayTick::Playhead => app.on_overlay_ui_tick(cx),
                        OverlayTick::PluginWindows => app.show_automation_in_windows(),
                    });
                }
            })
            .detach();
            self.wake_overlay();
        }
    }

    /// Remove the overlay, which shows the present engine's position and levels. The next frame
    /// attaches one to whatever engine runs then.
    pub(super) fn detach_overlay(&mut self) {
        if let Some(mut overlay) = self.overlay.borrow_mut().take() {
            overlay.shutdown();
        }
        self.overlay_attach_attempted = false;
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
            ov.wake_at_sample(start_sample, stop_at_sample, self.transport.counting_in);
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

    pub(super) fn sync_overlay_monitoring(&self) {
        if let Some(ref ov) = *self.overlay.borrow() {
            ov.set_monitoring_active(self.has_any_monitoring_track());
        }
    }

    pub(super) fn on_overlay_ui_tick(&mut self, cx: &mut Context<Self>) {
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
        if self.recording.is_some() {
            self.drain_recording_buffers();
            self.notify_arrangement(cx);
            if self.project.selected_clip.is_some() {
                self.notify_clip_detail(cx);
            }
        }
        self.playhead_samples = self.playhead_clock.sync(&self.transport, Instant::now());
        if let Some(stop_sample) = self.play_selection_stop_sample {
            self.playhead_samples = self.playhead_samples.min(stop_sample as f64);
        }
        self.follow_playhead(cx);
        self.follow_automated_choices(cx);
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
}
