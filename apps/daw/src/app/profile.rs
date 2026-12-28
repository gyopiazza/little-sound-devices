//! Opt-in release profiling and interaction benchmark harness (`DAW_OPEN`,
//! `DAW_PLAY`, `DAW_READY`, `DAW_STATS`, `DAW_FORCE_DISPLAY`, `DAW_BENCH_INTERACTION`).
//!
//! Zero runtime overhead when none of those environment variables are set.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use daw_core::{ClipKind, DawHost};
use daw_engine::AudioLoad;
use daw_host::DisplayDriver;
use gpui_kit::*;

use super::{ActivePanel, DawApp};

#[derive(Clone)]
pub struct ProfileTimingSink {
    pub active_frame_start: Rc<Cell<Option<Instant>>>,
    pub root_frame_active: Rc<Cell<bool>>,
    pub warmup_frames: Rc<Cell<u32>>,
    pub bench_active: bool,
    pub bench_samples_ms: Rc<RefCell<Vec<f64>>>,
    pub last_frame_ns: Arc<AtomicU64>,
}

impl ProfileTimingSink {
    pub fn finish_paint(&self, is_root: bool) {
        if is_root {
            self.root_frame_active.set(false);
        } else if self.root_frame_active.get() {
            return;
        }
        let Some(t0) = self.active_frame_start.take() else {
            return;
        };
        let dt = t0.elapsed();
        self.last_frame_ns
            .store(dt.as_nanos().min(u64::MAX as u128) as u64, Ordering::Relaxed);
        if self.bench_active && self.warmup_frames.get() > 3 {
            self.bench_samples_ms.borrow_mut().push(dt.as_secs_f64() * 1000.0);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionBenchMode {
    ScrollArr,
    ZoomArr,
    DragClip,
    ScrollMixer,
    PianoRoll,
}

impl InteractionBenchMode {
    fn from_env() -> Option<Self> {
        let val = std::env::var("DAW_BENCH_INTERACTION").ok()?;
        match val.trim() {
            "scroll_arr" => Some(Self::ScrollArr),
            "zoom_arr" => Some(Self::ZoomArr),
            "drag_clip" => Some(Self::DragClip),
            "scroll_mixer" => Some(Self::ScrollMixer),
            "piano_roll" => Some(Self::PianoRoll),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ScrollArr => "scroll_arr",
            Self::ZoomArr => "zoom_arr",
            Self::DragClip => "drag_clip",
            Self::ScrollMixer => "scroll_mixer",
            Self::PianoRoll => "piano_roll",
        }
    }
}

pub struct ProfileState {
    pub ready_path: Option<PathBuf>,
    pub autoplay_pending: bool,
    pub stats_path: Option<PathBuf>,
    pub force_display: bool,
    pub bench_mode: Option<InteractionBenchMode>,
    pub bench_samples_ms: Rc<RefCell<Vec<f64>>>,
    pub bench_step: usize,
    pub bench_scheduled: bool,
    pub bench_orig_beat: Option<f64>,
    pub warmup_frames: Rc<Cell<u32>>,
    pub frame_demand: Arc<AtomicBool>,
    pub display_driver: Option<DisplayDriver>,
    pub full_renders: Arc<AtomicU64>,
    pub panel_renders: Arc<AtomicU64>,
    pub overlay_ticks: Arc<AtomicU64>,
    pub overlay_commits: Arc<AtomicU64>,
    pub last_frame_ns: Arc<AtomicU64>,
    pub active_frame_start: Rc<Cell<Option<Instant>>>,
    pub root_frame_active: Rc<Cell<bool>>,
    pub stats_stop: Arc<AtomicBool>,
    pub stats_thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ProfileState {
    fn drop(&mut self) {
        self.stats_stop.store(true, Ordering::Release);
        self.display_driver.take();
        if let Some(handle) = self.stats_thread.take() {
            let _ = handle.join();
        }
    }
}

impl ProfileState {
    /// `audio_load` is that of the engine now running, and is not followed to the next one.
    pub fn from_env(audio_load: Option<Arc<AudioLoad>>) -> Option<Box<Self>> {
        let ready_path = std::env::var_os("DAW_READY").map(PathBuf::from);
        let stats_path = std::env::var_os("DAW_STATS").map(PathBuf::from);
        let autoplay_pending = std::env::var("DAW_PLAY").is_ok_and(|v| v == "1");
        let force_display = std::env::var("DAW_FORCE_DISPLAY").is_ok_and(|v| v == "1");
        let bench_mode = InteractionBenchMode::from_env();

        if ready_path.is_none()
            && stats_path.is_none()
            && !autoplay_pending
            && !force_display
            && bench_mode.is_none()
        {
            return None;
        }

        let full_renders = Arc::new(AtomicU64::new(0));
        let panel_renders = Arc::new(AtomicU64::new(0));
        let overlay_ticks = Arc::new(AtomicU64::new(0));
        let overlay_commits = Arc::new(AtomicU64::new(0));
        let last_frame_ns = Arc::new(AtomicU64::new(0));
        let stats_stop = Arc::new(AtomicBool::new(false));

        let stats_thread = if bench_mode.is_none() {
            stats_path.clone().map(|path| {
                let full_r = Arc::clone(&full_renders);
                let panel_r = Arc::clone(&panel_renders);
                let ov_t = Arc::clone(&overlay_ticks);
                let ov_c = Arc::clone(&overlay_commits);
                let last_ns = Arc::clone(&last_frame_ns);
                let stop = Arc::clone(&stats_stop);
                std::thread::Builder::new()
                    .name("daw-stats".to_string())
                    .spawn(move || {
                        let mut prev_full = full_r.load(Ordering::Relaxed);
                        let mut prev_panel = panel_r.load(Ordering::Relaxed);
                        let mut prev_ticks = ov_t.load(Ordering::Relaxed);
                        let mut prev_commits = ov_c.load(Ordering::Relaxed);
                        let mut prev_at = Instant::now();

                        while !stop.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(500));
                            let dt = prev_at.elapsed().as_secs_f64();
                            if dt < 0.95 {
                                continue;
                            }
                            let cur_full = full_r.load(Ordering::Relaxed);
                            let cur_panel = panel_r.load(Ordering::Relaxed);
                            let cur_ticks = ov_t.load(Ordering::Relaxed);
                            let cur_commits = ov_c.load(Ordering::Relaxed);
                            let render_ms = last_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0;

                            let d_full = cur_full.saturating_sub(prev_full);
                            let d_panel = cur_panel.saturating_sub(prev_panel);
                            let d_ticks = cur_ticks.saturating_sub(prev_ticks);
                            let d_commits = cur_commits.saturating_sub(prev_commits);

                            let full_hz = d_full as f64 / dt;
                            let panel_hz = d_panel as f64 / dt;
                            let present_hz = (d_full + d_panel) as f64 / dt;
                            let overlay_hz = d_ticks as f64 / dt;
                            let overlay_commits_hz = d_commits as f64 / dt;

                            let load = audio_load.as_ref().map(|l| l.take()).unwrap_or_default();
                            let (audio_avg, audio_peak) = (load.average * 100.0, load.peak * 100.0);

                            let text = format!(
                                "present_hz={present_hz:.2} full_render_hz={full_hz:.2} panel_render_hz={panel_hz:.2} overlay_hz={overlay_hz:.2} overlay_commits_hz={overlay_commits_hz:.2} full_renders={cur_full} panel_renders={cur_panel} overlay_ticks={cur_ticks} last_render_ms={render_ms:.3} audio_load_pct={audio_avg:.2} audio_peak_pct={audio_peak:.2}\n"
                            );
                            let _ = std::fs::write(&path, text);

                            prev_full = cur_full;
                            prev_panel = cur_panel;
                            prev_ticks = cur_ticks;
                            prev_commits = cur_commits;
                            prev_at = Instant::now();
                        }
                    })
                    .expect("failed to spawn stats writer thread")
            })
        } else {
            None
        };

        Some(Box::new(Self {
            ready_path,
            autoplay_pending,
            stats_path,
            force_display,
            bench_mode,
            bench_samples_ms: Rc::new(RefCell::new(Vec::with_capacity(128))),
            bench_step: 0,
            bench_scheduled: false,
            bench_orig_beat: None,
            warmup_frames: Rc::new(Cell::new(0)),
            frame_demand: Arc::new(AtomicBool::new(true)),
            display_driver: None,
            full_renders,
            panel_renders,
            overlay_ticks,
            overlay_commits,
            last_frame_ns,
            active_frame_start: Rc::new(Cell::new(None)),
            root_frame_active: Rc::new(Cell::new(false)),
            stats_stop,
            stats_thread,
        }))
    }

    pub fn timing_sink(&self) -> ProfileTimingSink {
        ProfileTimingSink {
            active_frame_start: Rc::clone(&self.active_frame_start),
            root_frame_active: Rc::clone(&self.root_frame_active),
            warmup_frames: Rc::clone(&self.warmup_frames),
            bench_active: self.bench_mode.is_some(),
            bench_samples_ms: Rc::clone(&self.bench_samples_ms),
            last_frame_ns: Arc::clone(&self.last_frame_ns),
        }
    }
}

pub fn env_open_path() -> Option<PathBuf> {
    std::env::var_os("DAW_OPEN").map(PathBuf::from)
}

impl<H: DawHost> DawApp<H> {
    pub fn profile_begin_render(
        &mut self,
        is_root: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let devices_settled = self.opening.is_none()
            && !self.scanning_plugins && self.device_loads.are_done();
        let is_playing = self.transport.is_playing;

        let should_autoplay = {
            let Some(p) = self.profile.as_mut() else {
                return;
            };
            if is_root {
                p.active_frame_start.set(Some(Instant::now()));
                p.root_frame_active.set(true);
            } else if !p.root_frame_active.get() && p.active_frame_start.get().is_none() {
                p.active_frame_start.set(Some(Instant::now()));
            }
            p.frame_demand.store(false, Ordering::Release);
            if is_root {
                p.full_renders.fetch_add(1, Ordering::Relaxed);
            } else {
                p.panel_renders.fetch_add(1, Ordering::Relaxed);
            }

            if p.display_driver.is_none() && (p.force_display || p.bench_mode.is_some()) {
                let interval = if p.bench_mode.is_some() {
                    1.0 / 120.0
                } else {
                    1.0 / 60.0
                };
                p.display_driver = Some(DisplayDriver::start(
                    window,
                    Arc::clone(&p.frame_demand),
                    interval,
                ));
            }

            let trigger = p.autoplay_pending && devices_settled && !is_playing;
            if trigger {
                p.autoplay_pending = false;
            }
            trigger
        };

        if should_autoplay {
            self.start_playback_for_profile();
        }

        let Some(p) = self.profile.as_mut() else {
            return;
        };

        let warmups = p.warmup_frames.get();
        if warmups >= 1 && devices_settled {
            if let Some(ready) = p.ready_path.take() {
                let _ = std::fs::write(ready, "ok\n");
            }
        }
        p.warmup_frames.set(warmups.saturating_add(1));

        let should_bench = p.bench_mode.is_some() && !p.bench_scheduled && devices_settled;
        if should_bench {
            p.bench_scheduled = true;
            p.frame_demand.store(true, Ordering::Release);
            let entity = cx.entity().downgrade();
            window.on_next_frame(move |_w, cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.profile_run_bench_step(cx);
                });
            });
        }
    }

    fn start_playback_for_profile(&mut self) {
        let now = Instant::now();
        self.transport.is_playing = true;
        if let Some(ref mut eng) = self.engine {
            eng.send(daw_core::EngineCommand::Play);
        }
        self.playhead_clock
            .snap_to(self.transport.sample_position, now);
        self.playhead_samples = self.playhead_clock.sync(&self.transport, now);
        self.wake_overlay();
    }

    pub fn profile_mark_frame_demand(&self) {
        if let Some(p) = self.profile.as_ref() {
            p.frame_demand.store(true, Ordering::Release);
        }
    }

    fn profile_run_bench_step(&mut self, cx: &mut Context<Self>) {
        let total_steps: usize = std::env::var("DAW_BENCH_STEPS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);
        let Some(p) = self.profile.as_mut() else {
            return;
        };
        p.bench_scheduled = false;
        let Some(mode) = p.bench_mode else {
            return;
        };

        if p.bench_step >= total_steps {
            let mut samples = std::mem::take(&mut *p.bench_samples_ms.borrow_mut());
            samples.sort_by(|a, b| a.total_cmp(b));
            let n = samples.len().max(1);
            let pct = |q: f64| -> f64 {
                if samples.is_empty() {
                    0.0
                } else {
                    samples[((n - 1) as f64 * q).round() as usize]
                }
            };
            let mean = if samples.is_empty() {
                0.0
            } else {
                samples.iter().sum::<f64>() / samples.len() as f64
            };
            let summary = format!(
                "INTERACTION_BENCH mode={} frames={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3} mean_ms={:.3} full_renders={} panel_renders={}\n",
                mode.as_str(),
                samples.len(),
                pct(0.50),
                pct(0.95),
                pct(0.99),
                samples.last().copied().unwrap_or(0.0),
                mean,
                p.full_renders.load(Ordering::Relaxed),
                p.panel_renders.load(Ordering::Relaxed),
            );
            if let Some(ref path) = p.stats_path {
                let _ = std::fs::write(path, &summary);
            }
            print!("{summary}");
            self.shutdown_and_quit(cx);
            return;
        }

        let step = p.bench_step;
        p.bench_step += 1;
        let orig_beat_opt = p.bench_orig_beat;

        match mode {
            InteractionBenchMode::ScrollArr => {
                let delta_y = if step % 60 < 30 { 22.0 } else { -22.0 };
                let next_y = (self.arrangement_scroll_y() + delta_y)
                    .clamp(0.0, self.max_arrangement_scroll_y());
                self.arrangement.scroll_y = next_y;
                let dx = if step % 40 < 20 { 30.0 } else { -30.0 };
                self.arrangement.view.scroll_x = (self.arrangement.view.scroll_x + dx).max(0.0);
                self.notify_arrangement(cx);
            }
            InteractionBenchMode::ZoomArr => {
                let factor = if step % 2 == 0 { 1.04 } else { 1.0 / 1.04 };
                self.activate_panel(ActivePanel::Arrangement, cx);
                self.zoom_panel_selection(ActivePanel::Arrangement, factor, cx);
            }
            InteractionBenchMode::DragClip => {
                if let Some((tid, cid, base_beat)) = self
                    .project
                    .tracks
                    .iter()
                    .find_map(|t| t.clips.first().map(|c| (t.id, c.id, c.start_beat)))
                {
                    let orig = orig_beat_opt.unwrap_or(base_beat);
                    if orig_beat_opt.is_none() {
                        if let Some(p) = self.profile.as_mut() {
                            p.bench_orig_beat = Some(orig);
                        }
                    }
                    let offset = ((step % 40) as f64 - 20.0) * 0.25;
                    self.project.move_clip(tid, cid, (orig + offset).max(0.0));
                    self.notify_arrangement(cx);
                } else {
                    self.notify_arrangement(cx);
                }
            }
            InteractionBenchMode::ScrollMixer => {
                let dx = if step % 60 < 30 { 36.0 } else { -36.0 };
                let next_x = (self.mixer_scroll_x() + dx).clamp(0.0, self.max_mixer_scroll_x());
                self.mixer.scroll_x = next_x;
                self.notify_mixer(cx);
            }
            InteractionBenchMode::PianoRoll => {
                let is_midi_sel = self
                    .project
                    .selected_clip
                    .and_then(|(tid, cid)| self.project.clip(tid, cid))
                    .is_some_and(|c| matches!(c.kind, ClipKind::Midi(_)));
                if !is_midi_sel {
                    if let Some((tid, cid)) = self.project.tracks.iter().find_map(|t| {
                        t.clips
                            .iter()
                            .find(|c| matches!(c.kind, ClipKind::Midi(_)))
                            .map(|c| (t.id, c.id))
                    }) {
                        self.select_clip(tid, cid, cx);
                        return;
                    }
                }
                let dx = if step % 40 < 20 { 16.0 } else { -16.0 };
                self.detail.view.scroll_x = (self.detail.view.scroll_x + dx).max(0.0);
                let dy = if step % 30 < 15 { 12.0 } else { -12.0 };
                let next_y = (self.detail.scroll_y + dy)
                    .clamp(0.0, self.max_piano_roll_scroll_y());
                self.detail.scroll_y = next_y;
                self.notify_clip_detail(cx);
            }
        }
    }
}
