//! The editor screen, drawn with iced.
//!
//! `Screen` latches input while iced updates, then the next view reads those
//! latches through [`Surface`]. Waveform and pattern marks are recorded in a
//! virtual width and replayed into one canvas frame, with X scaled to the
//! laid-out width and stroke widths left in pixels. A knob drag is the
//! canvas under the captions, so a drag that leaves the disc still moves.
//!
//! The page is a column of panels from `crate::ui::iced::kit`. Every
//! parameter is a small rotary from that kit. The groove sits in one card
//! and the sound, clock, and level sit in another. A knob gesture uses the
//! slider helpers in this module to open and close the parameter on the host.

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use nice_plug::prelude::{Param, ParamSetter};
use nice_plug_iced::iced::widget::{column, container, lazy, mouse_area, row};
use nice_plug_iced::iced::{
    self, Element, Length, PollSubNotifier, Renderer, Subscription, Task, Theme,
};
use nice_plug_iced::{IcedNiceContext, PersistentState};
use ui::core::param::{DragMem, SliderEvent, apply_slider};
use ui::core::perf::PerfCounters;
use ui::core::{drop as ui_drop, keys as ui_keys, overlay, scene, shell};
use ui::kit;

use crate::editor::SonomoriEditor;
use crate::session::Shared;
use crate::ui::{
    Breadth, Button, ButtonContent, ButtonShape, ButtonSize, Color, Point, Rect, Sense, Surface,
};

mod icons;
mod knob;
mod marks;
mod motion;
mod plate;

use marks::{Mark, MarkPainter, marks_canvas};
use motion::{Live, Meter, SonomoriOverlay};

const SKIN: kit::Skin = kit::skins::VERDIGRIS;

const COLUMN_GAP: f32 = 6.0;
const ROW_GAP: f32 = 8.0;
const HEADER_HEIGHT: f32 = 46.0;
const FOOTER_HEIGHT: f32 = 24.0;
/// Height of one row in the 2-row control deck (small knob: label + gap + dial + gap + value).
const DECK_ROW_HEIGHT: f32 =
    kit::CAPTION_LINE * 2.0 + kit::CAPTION_GAP * 2.0 + SKIN.tokens.knob_small.diameter;
/// Vertical separation between Row 1 and Row 2 in the control deck.
const DECK_ROW_GAP: f32 = 20.0;
/// Fader track height chosen so the full fader column matches the exact 2-row deck band height.
const FADER_HEIGHT: f32 =
    DECK_ROW_HEIGHT * 2.0 + DECK_ROW_GAP - kit::CAPTION_LINE * 2.0 - kit::CAPTION_GAP * 2.0;
const LANE_TAG_WIDTH: f32 = 61.0;
const METER_WIDTH: f32 = 76.0;
const METER_HEIGHT: f32 = 18.0;
const METER_TEXT: f32 = 10.5;
/// Fill-width canvases are painted in this width. A click is mapped back by
/// the same ratio the frame uses to place marks.
const VIRTUAL_WIDTH: f32 = 1000.0;
const CARD_TITLE: f32 = 11.5;
const CARD_META: f32 = 11.0;
const LOGO_HEIGHT: f32 = 12.0;

pub(super) const DECK_TEXT: Color = Color::rgb(15, 26, 26);
pub(super) const DECK_MUTED: Color = Color::rgb(24, 52, 51);
pub(super) const DOCK_TEXT: Color = Color::rgb(218, 227, 229);
pub(super) const DOCK_MUTED_TEXT: Color = Color::rgb(154, 162, 165);

type El<'a> = Element<'a, Message, Theme, Renderer>;

struct Counters {
    views: AtomicU64,
    view_ns: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    reuse: AtomicU64,
    built: AtomicU64,
    chrome: AtomicU64,
}

static COUNTERS: Counters = Counters {
    views: AtomicU64::new(0),
    view_ns: AtomicU64::new(0),
    hits: AtomicU64::new(0),
    misses: AtomicU64::new(0),
    reuse: AtomicU64::new(0),
    built: AtomicU64::new(0),
    chrome: AtomicU64::new(0),
};

static PERF: PerfCounters = PerfCounters::new();

pub(super) struct Screen {
    editor: RefCell<PersistentState<SonomoriEditor>>,
    ctx: IcedNiceContext,
    repaint: PollSubNotifier,
    chrome: Chrome,
    drop_key: Cell<usize>,
    space_key: Cell<usize>,
    wake_key: Cell<usize>,
}

struct Chrome {
    pressed: Cell<Option<u32>>,
    switch_val: Cell<Option<(u32, bool)>>,
    canvas: Cell<Option<(u32, f32, f32)>>,
    drag: Cell<Option<DragMem>>,
    knob_drag: Cell<Option<knob::Drag>>,
    shift: Cell<bool>,
    command: Cell<bool>,
    wants_frame: Cell<bool>,
    /// Consumed by the next canvas. The waveform sets one, each lane the other.
    pending_wave: Cell<Option<u32>>,
    pending_lane: Cell<Option<u16>>,
    lane_cursor: Cell<u8>,
    ids: Cell<u32>,
    /// Fingerprint of each canvas, in paint order. A match counts as a reuse.
    /// The marks still go to the widget: the quad batch replays them every present.
    slots: RefCell<Vec<u64>>,
    slot_cursor: Cell<usize>,
    input_epoch: Cell<u64>,
    hover: Cell<Option<(u64, &'static str)>>,
    #[cfg(test)]
    log: RefCell<LayoutLog>,
}

#[derive(Clone, Debug)]
pub(super) enum Message {
    Press(u32),
    Switch(u32, bool),
    Poll,
    WindowAttached {
        drop_key: usize,
        space_key: usize,
        wake_key: usize,
    },
    Resized,
    Mods(iced::keyboard::Modifiers),
    WindowUnfocused,
    Space,
    /// The track used to publish this. Tests call [`slider::apply_slider`]
    /// directly, and the arm stays so that path still closes a gesture.
    #[allow(dead_code)]
    Slider(SliderEvent),
    Canvas {
        id: u32,
        x: f32,
        y: f32,
    },
    Knob(knob::Msg),
    HoverEnter {
        tag: u64,
        hint: &'static str,
    },
    HoverExit {
        tag: u64,
    },
    HoverClear,
}

#[cfg(test)]
#[derive(Default)]
struct LayoutLog {
    knobs: u32,
    faders: u32,
    /// How many continuous controls (knobs + faders) each deck section held, in paint order.
    groups: Vec<u32>,
    buttons: Vec<(ButtonShape, ButtonSize)>,
}

impl Screen {
    pub(super) fn boot(
        mut persistent: PersistentState<SonomoriEditor>,
        ctx: IcedNiceContext,
        repaint: PollSubNotifier,
    ) -> (Self, Task<Message>) {
        persistent.attach_gui(ctx.nice_context.clone());
        persistent.attach_repaint(repaint.clone());
        ctx.sync_window_size();
        let screen = Self {
            editor: RefCell::new(persistent),
            ctx,
            repaint,
            chrome: Chrome::new(),
            drop_key: Cell::new(0),
            space_key: Cell::new(0),
            wake_key: Cell::new(0),
        };
        // The playhead clock is not an iced frame. Attach it once the view exists.
        let shared = screen.editor.borrow().shared();
        overlay::prepare(
            Box::new(SonomoriOverlay::new(shared.clone())),
            screen.repaint.clone(),
            Some(note_overlay),
        );
        let drop_shared = shared.clone();
        let hover_shared = shared.clone();
        let space_enabled = shared.clone();
        let space_shared = shared;
        let drop_repaint = screen.repaint.clone();
        let space_repaint = screen.repaint.clone();
        let task = iced::window::run(iced::window::Id::unique(), move |window| {
            let wake_key = shell::attach_wake(window);
            overlay::attach(window);
            let drop_key = ui_drop::attach_with_hover(
                window,
                |ext| {
                    crate::sample::IMPORT_EXTENSIONS
                        .iter()
                        .any(|allowed| allowed.eq_ignore_ascii_case(ext))
                },
                move |path| drop_shared.push_dropped_file(path),
                move |hovered| hover_shared.set_drag_hover(hovered),
                drop_repaint.clone(),
            );
            let space_key = ui_keys::attach_space(
                window,
                move || space_enabled.standalone.load(Ordering::Relaxed),
                move || space_shared.request_space_toggle(),
                space_repaint.clone(),
            );
            (drop_key, space_key, wake_key)
        })
        .map(|(drop_key, space_key, wake_key)| Message::WindowAttached {
            drop_key,
            space_key,
            wake_key,
        });
        (screen, task)
    }

    pub(super) fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Press(id) => self.chrome.pressed.set(Some(id)),
            Message::Switch(id, next) => self.chrome.switch_val.set(Some((id, next))),
            Message::Poll => {}
            Message::WindowAttached {
                drop_key,
                space_key,
                wake_key,
            } => {
                self.drop_key.set(drop_key);
                self.space_key.set(space_key);
                self.wake_key.set(wake_key);
            }
            Message::Resized => self.ctx.sync_window_size(),
            Message::Mods(mods) => {
                self.chrome.shift.set(mods.shift());
                self.chrome.command.set(mods.command());
            }
            Message::WindowUnfocused => {
                self.chrome.shift.set(false);
                self.chrome.command.set(false);
                self.chrome.hover.set(None);
            }
            Message::Space => {
                if self.editor.borrow_mut().toggle_standalone_play() {
                    shell::request_repaint(&self.repaint);
                }
            }
            Message::Slider(event) => {
                if let Some(gui) = self.editor.borrow().gui() {
                    apply_slider(
                        &gui,
                        &self.chrome.drag,
                        self.chrome.shift.get(),
                        self.chrome.command.get(),
                        event,
                    );
                }
            }
            Message::Knob(event) => {
                if let Some(gui) = self.editor.borrow().gui() {
                    knob::apply(&gui, &self.chrome, event);
                }
            }
            Message::Canvas { id, x, y } => self.chrome.canvas.set(Some((id, x, y))),
            Message::HoverEnter { tag, hint } => {
                self.chrome.hover.set(Some((tag, hint)));
            }
            Message::HoverExit { tag } => {
                if let Some((current, _)) = self.chrome.hover.get()
                    && current == tag
                {
                    self.chrome.hover.set(None);
                }
            }
            Message::HoverClear => {
                self.chrome.hover.set(None);
            }
        }
        Task::none()
    }

    pub(super) fn view(&self) -> El<'_> {
        let started = Instant::now();
        self.chrome.begin_frame();
        let (key, pump) = {
            let mut editor = self.editor.borrow_mut();
            editor.prepare();
            let base = editor.chrome_key();
            let pump = editor.wants_pump();
            drop(editor);
            let pending = self.chrome.pressed.get().is_some()
                || self.chrome.switch_val.get().is_some()
                || self.chrome.canvas.get().is_some();
            let key = if pending {
                self.chrome.bump(base)
            } else {
                base
            };
            (key, pump)
        };
        if pump {
            // Loading and the file panel need another look. Playback does not:
            // the meter keeps the frame pump running without a message.
            shell::request_repaint(&self.repaint);
        }

        // Playback does not reach this function. `lazy` keeps the header,
        // waveform, control deck, and footer cached on structural wakes.
        let top = lazy(key, |_| self.rebuild_top());
        let controls = lazy(key, |_| self.rebuild_controls());
        let hover_key = self
            .chrome
            .hover
            .get()
            .map(|(tag, hint)| (tag, hint.as_ptr() as usize));
        let footer = lazy((key, hover_key), |_| self.rebuild_footer());
        let pattern = self.with_editor(|editor, face| {
            if let Some(gui) = editor.gui() {
                let setter = gui.param_setter();
                editor.paint_grid(face, &setter);
            }
        });

        let pattern_dock = container(column(pattern).spacing(COLUMN_GAP).width(Length::Fill))
            .padding(iced::Padding {
                top: 10.0,
                right: 12.0,
                bottom: 10.0,
                left: 12.0,
            })
            .width(Length::Fill)
            .height(Length::Shrink)
            .style(dark_dock);

        let root = container(
            column([
                container(top)
                    .width(Length::Fill)
                    .height(Length::Shrink)
                    .into(),
                container(controls)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(verdigris_deck)
                    .into(),
                pattern_dock.into(),
                container(footer)
                    .width(Length::Fill)
                    .height(Length::Fixed(FOOTER_HEIGHT))
                    .style(footer_style)
                    .into(),
            ])
            .spacing(0.0)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(paper);
        self.chrome.finish_frame(&self.repaint);
        self.note_frame(started);
        // Shapes and labels record during draw. The host flushes chrome quads,
        // cached labels, and the playhead layer.
        scene::root(root.into(), Some(note_present))
    }

    fn rebuild_top(&self) -> El<'static> {
        COUNTERS.chrome.fetch_add(1, Ordering::Relaxed);
        let mut editor = self.editor.borrow_mut();
        let shared = editor.shared();
        let gui = editor.gui();
        let mut toolbar = Face::new(&self.chrome, shared.clone());
        let mut wave = Face::new(&self.chrome, shared);
        if let Some(gui) = gui {
            let setter = gui.param_setter();
            editor.paint_toolbar(&mut toolbar, &setter);
            editor.paint_waveform_section(&mut wave);
        }
        drop(editor);
        column([
            container(toolbar.into_column())
                .width(Length::Fill)
                .height(Length::Fixed(HEADER_HEIGHT))
                .into(),
            container(wave.into_column())
                .width(Length::Fill)
                .height(Length::Shrink)
                .into(),
        ])
        .spacing(0.0)
        .width(Length::Fill)
        .into()
    }

    fn rebuild_controls(&self) -> El<'static> {
        COUNTERS.chrome.fetch_add(1, Ordering::Relaxed);
        let mut editor = self.editor.borrow_mut();
        let shared = editor.shared();
        let gui = editor.gui();
        let mut face = Face::new(&self.chrome, shared);
        if let Some(gui) = gui {
            let setter = gui.param_setter();
            editor.paint_controls(&mut face, &setter);
        }
        drop(editor);
        // The lane grid paints during `view`, then `rebuild_top`, then
        // `rebuild_controls`. Drop the latched click only after all three have
        // had a chance to consume it.
        self.chrome.end_input();
        if self.chrome.wants_frame.get() {
            shell::request_repaint(&self.repaint);
        }
        column(face.children)
            .spacing(0.0)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn rebuild_footer(&self) -> El<'static> {
        let mut editor = self.editor.borrow_mut();
        let shared = editor.shared();
        let mut face = Face::new(&self.chrome, shared);
        if let Some((_, hint)) = self.chrome.hover.get() {
            face.push(plate::footer_hint(hint));
        } else {
            editor.paint_footer(&mut face);
        }
        container(column(face.children).width(Length::Fill))
            .padding(iced::Padding {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 12.0,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .center_y(Length::Fill)
            .into()
    }

    fn with_editor(
        &self,
        body: impl FnOnce(&mut crate::editor::SonomoriEditor, &mut Face<'_>),
    ) -> Vec<El<'static>> {
        let mut editor = self.editor.borrow_mut();
        let shared = editor.shared();
        let mut face = Face::new(&self.chrome, shared);
        body(&mut editor, &mut face);
        face.children
    }

    fn note_frame(&self, started: Instant) {
        COUNTERS.views.fetch_add(1, Ordering::Relaxed);
        COUNTERS
            .view_ns
            .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        maybe_write_stats();
    }

    pub(super) fn subscription(_state: &Self) -> Subscription<Message> {
        Subscription::batch([
            iced::poll_events().map(|()| Message::Poll),
            iced::window_resized().map(|()| Message::Resized),
            iced::event::listen_with(on_event),
        ])
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        ui_keys::shutdown(self.space_key.get());
        ui_drop::shutdown(self.drop_key.get());
        overlay::shutdown();
        shell::shutdown_wake(self.wake_key.get());
        self.editor.borrow_mut().detach_gui();
        write_stats();
    }
}

/// One present of the iced picture.
pub(super) fn note_present() {
    PERF.record_present();
    maybe_write_stats();
}

/// One Core Animation tick of the playhead and meter. This is not a present.
pub(super) fn note_overlay() {
    PERF.record_overlay();
    maybe_write_stats();
}

fn maybe_write_stats() {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    static LAST_MS: AtomicU64 = AtomicU64::new(0);
    let origin = ORIGIN.get_or_init(Instant::now);
    let now_ms = origin.elapsed().as_millis() as u64;
    let last = LAST_MS.load(Ordering::Relaxed);
    if last != 0 && now_ms.saturating_sub(last) < 1_000 {
        return;
    }
    if LAST_MS
        .compare_exchange(last, now_ms.max(1), Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    write_stats();
}

/// Cumulative frame counters for the profile script. Absent unless
/// `SONOMORI_STATS` is set, and rewritten at most once a second.
fn write_stats() {
    let Some(path) = crate::profile::stats_path() else {
        return;
    };
    let views = COUNTERS.views.load(Ordering::Relaxed);
    let nanos = COUNTERS.view_ns.load(Ordering::Relaxed);
    let mean = if views == 0 { 0 } else { nanos / views };
    let perf = PERF.snapshot();
    let body = format!(
        "views {views}\nview_ns_mean {mean}\ngeom_hits {}\ngeom_misses {}\nmark_reuse {}\nmark_build {}\nchrome_rebuilds {}\npresents {}\npresent_hz {}\noverlay {}\noverlay_hz {}\n",
        COUNTERS.hits.load(Ordering::Relaxed),
        COUNTERS.misses.load(Ordering::Relaxed),
        COUNTERS.reuse.load(Ordering::Relaxed),
        COUNTERS.built.load(Ordering::Relaxed),
        COUNTERS.chrome.load(Ordering::Relaxed),
        perf.presents,
        perf.present_hz,
        perf.overlay,
        perf.overlay_hz,
    );
    let tmp = format!("{path}.tmp");
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub(super) fn window_style(_state: &Screen, _theme: &Theme) -> iced::theme::Style {
    SKIN.window_style()
}

fn on_event(
    event: iced::Event,
    status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(mods)) => {
            Some(Message::Mods(mods))
        }
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat: false,
            ..
        }) if status == iced::event::Status::Ignored
            && modifiers.is_empty()
            && is_space(&key) =>
        {
            Some(Message::Space)
        }
        // The shell drops its modifier flags here and does not follow with
        // ModifiersChanged. The slider path reads these flags off chrome.
        iced::Event::Window(iced::window::Event::Focused) => {
            Some(Message::Mods(iced::keyboard::Modifiers::empty()))
        }
        iced::Event::Window(iced::window::Event::Unfocused) => Some(Message::WindowUnfocused),
        iced::Event::Mouse(iced::mouse::Event::CursorLeft) => Some(Message::HoverClear),
        _ => None,
    }
}

fn is_space(key: &iced::keyboard::Key) -> bool {
    matches!(
        key,
        iced::keyboard::Key::Named(iced::keyboard::key::Named::Space)
    ) || matches!(key, iced::keyboard::Key::Character(text) if text.as_str() == " ")
}

impl Chrome {
    fn new() -> Self {
        Self {
            pressed: Cell::new(None),
            switch_val: Cell::new(None),
            canvas: Cell::new(None),
            drag: Cell::new(None),
            knob_drag: Cell::new(None),
            shift: Cell::new(false),
            command: Cell::new(false),
            wants_frame: Cell::new(false),
            pending_wave: Cell::new(None),
            pending_lane: Cell::new(None),
            lane_cursor: Cell::new(0),
            ids: Cell::new(0),
            slots: RefCell::new(Vec::new()),
            slot_cursor: Cell::new(0),
            input_epoch: Cell::new(0),
            hover: Cell::new(None),
            #[cfg(test)]
            log: RefCell::new(LayoutLog::default()),
        }
    }

    fn begin_frame(&self) {
        self.ids.set(0);
        self.slot_cursor.set(0);
        self.wants_frame.set(false);
        self.pending_wave.set(None);
        self.pending_lane.set(None);
        self.lane_cursor.set(0);
        #[cfg(test)]
        self.log.borrow_mut().clear();
    }

    fn finish_frame(&self, repaint: &PollSubNotifier) {
        if self.wants_frame.get() {
            shell::request_repaint(repaint);
        }
    }

    fn end_input(&self) {
        self.pressed.set(None);
        self.switch_val.set(None);
        self.canvas.set(None);
    }

    fn bump(&self, base: u64) -> u64 {
        let epoch = self.input_epoch.get().wrapping_add(1);
        self.input_epoch.set(epoch);
        mix(base, epoch)
    }

    /// Count a repeated canvas without dropping its marks. The quad batch
    /// replays this vec on every present, and nothing else stores the waveform
    /// or the lane cells.
    fn resolve_marks(&self, fingerprint: u64, marks: Vec<Mark>) -> Vec<Mark> {
        let index = self.slot_cursor.get();
        self.slot_cursor.set(index + 1);
        let mut slots = self.slots.borrow_mut();
        if slots.len() > index && slots[index] == fingerprint {
            COUNTERS.reuse.fetch_add(1, Ordering::Relaxed);
            return marks;
        }
        if slots.len() == index {
            slots.push(fingerprint);
        } else {
            slots[index] = fingerprint;
        }
        COUNTERS.built.fetch_add(1, Ordering::Relaxed);
        marks
    }

    fn alloc(&self) -> u32 {
        let id = self.ids.get();
        self.ids.set(id.wrapping_add(1));
        id
    }

    fn control_count(&self) -> u32 {
        #[cfg(test)]
        {
            let log = self.log.borrow();
            log.knobs + log.faders
        }
        #[cfg(not(test))]
        {
            0
        }
    }

    fn note_knob(&self) {
        #[cfg(test)]
        {
            self.log.borrow_mut().knobs += 1;
        }
    }

    fn note_fader(&self) {
        #[cfg(test)]
        {
            self.log.borrow_mut().faders += 1;
        }
    }

    fn note_group(&self, controls: u32) {
        #[cfg(test)]
        {
            self.log.borrow_mut().groups.push(controls);
        }
        #[cfg(not(test))]
        let _ = controls;
    }

    fn note_button(&self, shape: ButtonShape, size: ButtonSize) {
        #[cfg(test)]
        {
            self.log.borrow_mut().buttons.push((shape, size));
        }
        #[cfg(not(test))]
        let _ = (shape, size);
    }
}

#[cfg(test)]
impl LayoutLog {
    fn clear(&mut self) {
        self.knobs = 0;
        self.faders = 0;
        self.groups.clear();
        self.buttons.clear();
    }
}

struct Face<'a> {
    chrome: &'a Chrome,
    shared: Shared,
    children: Vec<El<'static>>,
    pending_hint: Option<&'static str>,
}

impl<'a> Face<'a> {
    fn new(chrome: &'a Chrome, shared: Shared) -> Self {
        Self {
            chrome,
            shared,
            children: Vec::new(),
            pending_hint: None,
        }
    }

    fn push(&mut self, child: impl Into<El<'static>>) {
        self.children.push(child.into());
    }

    fn push_interactive(&mut self, child: impl Into<El<'static>>) {
        let el = child.into();
        if let Some(hint) = self.pending_hint.take() {
            let tag = hint.as_ptr() as u64;
            self.children.push(
                mouse_area(el)
                    .on_enter(Message::HoverEnter { tag, hint })
                    .on_exit(Message::HoverExit { tag })
                    .into(),
            );
        } else {
            self.children.push(el);
        }
    }
}

impl Surface for Face<'_> {
    type Painter<'a>
        = MarkPainter
    where
        Self: 'a;

    fn status_right(&mut self, text_value: &str) {
        self.push(plate::right(text_value, CARD_META, DOCK_MUTED_TEXT));
    }

    fn brand_right(&mut self) {
        self.push(plate::brand_right(LOGO_HEIGHT, DOCK_TEXT));
    }

    fn header_split(&mut self, left: impl FnOnce(&mut Self), right: impl FnOnce(&mut Self)) {
        let mut left_face = Face::new(self.chrome, self.shared.clone());
        left(&mut left_face);
        let mut right_face = Face::new(self.chrome, self.shared.clone());
        right(&mut right_face);

        let left_band = container(
            row(left_face.children)
                .spacing(ROW_GAP)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        )
        .padding(iced::Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: 12.0,
        })
        .width(Length::FillPortion(66))
        .height(Length::Fill)
        .style(header_light);

        let right_band = container(
            row(right_face.children)
                .spacing(ROW_GAP)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        )
        .padding(iced::Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: 12.0,
        })
        .width(Length::FillPortion(34))
        .height(Length::Fill)
        .style(header_dark);

        self.push(
            row([left_band.into(), right_band.into()])
                .spacing(0.0)
                .width(Length::Fill)
                .height(Length::Fill),
        );
    }

    fn sample_title(&mut self, title: &str, subtitle: &str) {
        self.push(plate::sample_title(title, subtitle));
    }

    fn header_meter(&mut self, _fraction: f32, _text_value: &str) {
        self.push(
            iced::widget::canvas(Meter {
                shared: self.shared.clone(),
            })
            .width(Length::Fixed(METER_WIDTH))
            .height(Length::Fixed(METER_HEIGHT)),
        );
    }

    fn lane_tag(&mut self, color: Color, name: &str, body: impl FnOnce(&mut Self)) {
        let mut nested = Face::new(self.chrome, self.shared.clone());
        nested.push(plate::lane_tag(
            color,
            name,
            LANE_TAG_WIDTH,
            crate::editor::LANE_HEIGHT,
            CARD_META,
        ));
        body(&mut nested);
        self.push(
            container(
                row(nested.children)
                    .spacing(2.0)
                    .width(Length::Shrink)
                    .height(Length::Fixed(crate::editor::LANE_HEIGHT))
                    .align_y(iced::alignment::Vertical::Center),
            )
            .padding(iced::Padding {
                top: 0.0,
                right: 3.0,
                bottom: 0.0,
                left: 0.0,
            })
            .height(Length::Fixed(crate::editor::LANE_HEIGHT))
            .style(lane_well),
        );
    }

    fn button(&mut self, spec: Button<'_>) -> bool {
        self.push_button(spec, false)
    }

    fn dark_button(&mut self, spec: Button<'_>) -> bool {
        self.push_button(spec, true)
    }

    fn row(&mut self, body: impl FnOnce(&mut Self)) {
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
        self.push(
            row(nested.children)
                .spacing(ROW_GAP)
                .width(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        );
    }

    fn col(&mut self, body: impl FnOnce(&mut Self)) {
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
        self.push(
            column(nested.children)
                .spacing(DECK_ROW_GAP)
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Center),
        );
    }

    fn deck_row(&mut self, body: impl FnOnce(&mut Self)) {
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
        let mut items: Vec<El<'static>> = Vec::with_capacity(nested.children.len() * 2);
        for (i, child) in nested.children.into_iter().enumerate() {
            if i > 0 {
                items.push(
                    container(iced::widget::Space::new().width(Length::Fixed(1.0)).height(Length::Fill))
                        .padding(iced::Padding {
                            top: 12.0,
                            right: 0.0,
                            bottom: 12.0,
                            left: 0.0,
                        })
                        .height(Length::Fill)
                        .style(light_divider)
                        .into(),
                );
            }
            items.push(child);
        }
        self.push(
            row(items)
                .spacing(0.0)
                .width(Length::Fill)
                .height(Length::Fill),
        );
    }

    fn deck_section(&mut self, portion: u16, title: &str, meta: &str, body: impl FnOnce(&mut Self)) {
        let before = self.chrome.control_count();
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
        let controls = self.chrome.control_count().saturating_sub(before);
        if controls > 0 {
            self.chrome.note_group(controls);
        }
        let header = container(plate::header(title, meta, CARD_TITLE, CARD_META))
            .width(Length::Fill)
            .height(Length::Fixed(21.0))
            .center_y(Length::Fixed(21.0))
            .into();
        let center = container(
            column(nested.children)
                .spacing(COLUMN_GAP)
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill);
        let content = column([header, center.into()])
            .spacing(COLUMN_GAP)
            .width(Length::Fill)
            .height(Length::Fill);
        self.push(
            container(content)
                .padding(iced::Padding {
                    top: 10.0,
                    right: 12.0,
                    bottom: 10.0,
                    left: 12.0,
                })
                .width(Length::FillPortion(portion))
                .height(Length::Fill),
        );
    }

    fn deck_section_with_header(
        &mut self,
        portion: u16,
        title: &str,
        header_right: impl FnOnce(&mut Self),
        body: impl FnOnce(&mut Self),
    ) {
        let before = self.chrome.control_count();
        let mut header_face = Face::new(self.chrome, self.shared.clone());
        header_right(&mut header_face);
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
        let controls = self.chrome.control_count().saturating_sub(before);
        if controls > 0 {
            self.chrome.note_group(controls);
        }
        let mut header_items: Vec<El<'static>> = Vec::with_capacity(header_face.children.len() + 1);
        header_items.push(plate::header(title, "", CARD_TITLE, CARD_META));
        header_items.extend(header_face.children);
        let header = container(
            row(header_items)
                .spacing(ROW_GAP)
                .width(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(21.0))
        .center_y(Length::Fixed(21.0))
        .into();
        let center = container(
            column(nested.children)
                .spacing(COLUMN_GAP)
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill);
        let content = column([header, center.into()])
            .spacing(COLUMN_GAP)
            .width(Length::Fill)
            .height(Length::Fill);
        self.push(
            container(content)
                .padding(iced::Padding {
                    top: 10.0,
                    right: 12.0,
                    bottom: 10.0,
                    left: 12.0,
                })
                .width(Length::FillPortion(portion))
                .height(Length::Fill),
        );
    }

    fn knob_row(&mut self, body: impl FnOnce(&mut Self)) {
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
        let cells: Vec<El<'static>> = nested
            .children
            .into_iter()
            .map(|child| {
                container(child)
                    .width(Length::FillPortion(1))
                    .center_x(Length::Fill)
                    .into()
            })
            .collect();
        self.push(
            row(cells)
                .spacing(SKIN.tokens.space.control)
                .width(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        );
    }

    fn fader_row(&mut self, body: impl FnOnce(&mut Self)) {
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
        self.push(
            row(nested.children)
                .spacing(4.0)
                .width(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        );
    }

    fn param_knob<P: Param>(&mut self, label: &str, param: &P, _setter: &ParamSetter<'_>) {
        self.chrome.note_knob();
        let fraction = param.modulated_normalized_value();
        let ptr = param.as_ptr();
        let readout = param.to_string();
        self.push_interactive(SKIN.knob(
            fraction,
            readout,
            label,
            kit::KnobSize::Small,
            kit::Track::Ticks,
            move |gesture| Message::Knob(knob::Msg { ptr, gesture }),
        ));
    }

    fn hero_knob<P: Param>(&mut self, label: &str, param: &P, _setter: &ParamSetter<'_>) {
        self.chrome.note_knob();
        let fraction = param.modulated_normalized_value();
        let ptr = param.as_ptr();
        let readout = param.to_string();
        self.push_interactive(SKIN.knob(
            fraction,
            readout,
            label,
            kit::KnobSize::Medium,
            kit::Track::Ticks,
            move |gesture| Message::Knob(knob::Msg { ptr, gesture }),
        ));
    }

    fn param_fader<P: Param>(
        &mut self,
        label: &str,
        param: &P,
        bipolar: bool,
        _setter: &ParamSetter<'_>,
    ) {
        self.chrome.note_fader();
        let fraction = param.modulated_normalized_value();
        let ptr = param.as_ptr();
        let readout = param.to_string();
        self.push_interactive(
            SKIN.fader(fraction, readout, label, FADER_HEIGHT, move |gesture| {
                Message::Knob(knob::Msg { ptr, gesture })
            })
            .bipolar(bipolar),
        );
    }

    fn stepper(&mut self, label: &str, value: &str, can_dec: bool, can_inc: bool) -> i32 {
        let mut delta = 0i32;
        let dec_btn = self.make_button(Button::small_rect("<").enabled(can_dec), false);
        if dec_btn.1 {
            delta -= 1;
        }
        let inc_btn = self.make_button(Button::small_rect(">").enabled(can_inc), false);
        if inc_btn.1 {
            delta += 1;
        }
        let readout = plate::centered_label_weighted(
            value,
            11.0,
            DECK_TEXT,
            ui::core::scene::TextWeight::Bold,
            Length::Fixed(38.0),
        );
        let pill = container(
            row([dec_btn.0, readout, inc_btn.0])
                .spacing(1.0)
                .width(Length::Shrink)
                .align_y(iced::alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(SKIN.tokens.knob_small.diameter))
        .center_x(Length::Fill)
        .center_y(Length::Fixed(SKIN.tokens.knob_small.diameter));
        let caption =
            plate::control_label(label, kit::CAPTION_SIZE, kit::CAPTION_LINE, DECK_MUTED);
        let spacer = iced::widget::Space::new().height(Length::Fixed(kit::CAPTION_LINE));
        self.push_interactive(
            column([caption, pill.into(), spacer.into()])
                .spacing(kit::CAPTION_GAP)
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Center),
        );
        delta
    }

    fn inline_stepper(&mut self, value: &str, can_dec: bool, can_inc: bool) -> i32 {
        let mut delta = 0i32;
        let dec_btn = self.make_button(Button::small_rect("<").enabled(can_dec), false);
        if dec_btn.1 {
            delta -= 1;
        }
        let inc_btn = self.make_button(Button::small_rect(">").enabled(can_inc), false);
        if inc_btn.1 {
            delta += 1;
        }
        let readout = plate::centered_label_weighted(
            value,
            11.5,
            DECK_TEXT,
            ui::core::scene::TextWeight::Bold,
            Length::Fixed(64.0),
        );
        self.push_interactive(
            row([dec_btn.0, readout, inc_btn.0])
                .spacing(2.0)
                .width(Length::Shrink)
                .align_y(iced::alignment::Vertical::Center),
        );
        delta
    }

    fn segmented(&mut self, label: &str, options: &[&str], active: usize) -> Option<usize> {
        let mut clicked = None;
        let mut pills: Vec<El<'static>> = Vec::with_capacity(options.len());
        for (idx, opt) in options.iter().enumerate() {
            let (el, pressed) =
                self.make_button(Button::small_rect(opt).active(idx == active), false);
            if pressed {
                clicked = Some(idx);
            }
            pills.push(el);
        }
        let bar = container(
            row(pills)
                .spacing(4.0)
                .width(Length::Shrink)
                .align_y(iced::alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(SKIN.tokens.knob_small.diameter))
        .center_x(Length::Fill)
        .center_y(Length::Fixed(SKIN.tokens.knob_small.diameter));
        let caption =
            plate::control_label(label, kit::CAPTION_SIZE, kit::CAPTION_LINE, DECK_MUTED);
        let spacer = iced::widget::Space::new().height(Length::Fixed(kit::CAPTION_LINE));
        self.push_interactive(
            column([caption, bar.into(), spacer.into()])
                .spacing(kit::CAPTION_GAP)
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Center),
        );
        clicked
    }

    fn switch(&mut self, checked: bool, off_label: &str, on_label: &str) -> Option<bool> {
        let id = self.chrome.alloc();
        let toggled = self
            .chrome
            .switch_val
            .get()
            .and_then(|(stored, next)| (stored == id).then_some(next));
        if toggled.is_some() {
            self.chrome.wants_frame.set(true);
        }
        self.push_interactive(
            SKIN.switch(checked, move |next| Message::Switch(id, next))
                .labels(off_label, on_label),
        );
        toggled
    }

    fn disabled_knob(&mut self, label: &str, fraction: f32, readout: &str) {
        self.chrome.note_knob();
        self.push_interactive(SKIN.knob_variant(
            fraction,
            readout.to_owned(),
            label,
            kit::KnobSize::Small,
            kit::Track::Ticks,
            kit::KnobVariant::Disabled,
            |_| Message::Poll,
        ));
    }

    fn footer(&mut self, left: &str, center: &str, right: &str) {
        self.push(plate::footer_bar(left, center, right));
    }

    fn animate_wave(&mut self, frames: u32) {
        self.chrome.pending_wave.set(Some(frames));
    }

    fn animate_lane(&mut self, steps: u16) {
        self.chrome.pending_lane.set(Some(steps));
    }

    fn hint(&mut self, text: &'static str) {
        self.pending_hint = Some(text);
    }

    fn canvas<'a, R>(
        &'a mut self,
        breadth: Breadth,
        height: f32,
        sense: Sense,
        draw: impl FnOnce(Rect, &mut Self::Painter<'a>, Option<Point>) -> R,
    ) -> R {
        let virtual_w = match breadth {
            Breadth::Fixed(width) => width,
            Breadth::Fill => VIRTUAL_WIDTH,
        };
        let id = match sense {
            Sense::Click => Some(self.chrome.alloc()),
            Sense::Hover => None,
        };
        let click = id.and_then(|id| {
            self.chrome
                .canvas
                .get()
                .and_then(|(stored, x, y)| (stored == id).then_some(Point { x, y }))
        });
        let rect = Rect::from_min_size(Point { x: 0.0, y: 0.0 }, virtual_w, height);
        let mut painter = MarkPainter::new(Vec::new());
        let result = draw(rect, &mut painter, click);
        painter.finish();
        let mut fingerprint = mix(painter.fingerprint, virtual_w.to_bits() as u64);
        fingerprint = mix(fingerprint, height.to_bits() as u64);
        let overlay = painter.overlay.take();
        let marks = self.chrome.resolve_marks(fingerprint, painter.marks);
        let live = if let Some(frames) = self.chrome.pending_wave.take() {
            Some(Live::Wave {
                shared: self.shared.clone(),
                frames,
            })
        } else if let Some(steps) = self.chrome.pending_lane.take() {
            let index = self.chrome.lane_cursor.get();
            self.chrome.lane_cursor.set(index.wrapping_add(1));
            Some(Live::Lane {
                shared: self.shared.clone(),
                steps,
                index,
            })
        } else {
            None
        };
        let hint = self.pending_hint.take();
        let hover_tag = match &live {
            Some(Live::Lane { index, .. }) => 0x1000 + u64::from(*index),
            Some(Live::Wave { .. }) => 0x2000,
            None => hint.map_or(0, |h| h.as_ptr() as u64),
        };
        let mut widget = marks_canvas(
            marks,
            overlay,
            virtual_w,
            id,
            fingerprint,
            live,
            hint,
            hover_tag,
        );
        widget = match breadth {
            Breadth::Fixed(width) => widget.width(Length::Fixed(width)),
            Breadth::Fill => widget.width(Length::Fill),
        };
        self.push(widget.height(Length::Fixed(height)));
        result
    }

    fn shift_held(&self) -> bool {
        self.chrome.shift.get()
    }

    fn request_repaint(&mut self) {
        self.chrome.wants_frame.set(true);
    }
}

impl Face<'_> {
    fn make_button(&self, spec: Button<'_>, dark: bool) -> (El<'static>, bool) {
        let id = self.chrome.alloc();
        let pressed = spec.enabled && self.chrome.pressed.get() == Some(id);
        if pressed {
            self.chrome.wants_frame.set(true);
        }
        self.chrome.note_button(spec.shape, spec.size);
        let content = match spec.content {
            ButtonContent::Text(label) => kit::ButtonContent::Text(label.to_owned()),
            ButtonContent::Icon(icon) => kit::ButtonContent::Icon(icons::icon(icon)),
            ButtonContent::IconText(icon, label) => {
                kit::ButtonContent::IconText(icons::icon(icon), label.to_owned())
            }
        };
        let shape = match spec.shape {
            ButtonShape::Round => kit::ButtonShape::Round,
            ButtonShape::Rect => kit::ButtonShape::Rect,
        };
        let size = match spec.size {
            ButtonSize::Regular => kit::ButtonSize::Regular,
            ButtonSize::Small => kit::ButtonSize::Small,
        };
        let mut btn = SKIN
            .button(content, shape, size, spec.active, Message::Press(id))
            .enabled(spec.enabled);
        if dark {
            btn = btn.style(kit::skins::dark_dock_button_style);
        }
        (btn.into(), pressed)
    }

    fn push_button(&mut self, spec: Button<'_>, dark: bool) -> bool {
        let (el, pressed) = self.make_button(spec, dark);
        self.push_interactive(el);
        pressed
    }

    fn into_column(self) -> El<'static> {
        column(self.children)
            .spacing(0.0)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

#[inline(always)]
pub(super) fn ui_color(c: Color) -> ui::Color {
    ui::Color {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

fn paper(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        text_color: Some(ink(DOCK_TEXT)),
        background: None,
        ..iced::widget::container::Style::default()
    }
}

fn header_light(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(iced::Background::Color(
            kit::tokens::verdigris::HEADER_LIGHT,
        )),
        ..iced::widget::container::Style::default()
    }
}

fn header_dark(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(iced::Background::Color(kit::tokens::verdigris::DOCK_DARK)),
        ..iced::widget::container::Style::default()
    }
}

fn verdigris_deck(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(iced::Background::Color(SKIN.tokens.palette.surface)),
        ..iced::widget::container::Style::default()
    }
}

fn light_divider(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(iced::Background::Color(
            kit::tokens::verdigris::DIVIDER_LIGHT,
        )),
        ..iced::widget::container::Style::default()
    }
}

fn dark_dock(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(iced::Background::Color(kit::tokens::verdigris::DOCK_DARK)),
        ..iced::widget::container::Style::default()
    }
}

fn footer_style(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(iced::Background::Color(
            kit::tokens::verdigris::FOOTER_DARK,
        )),
        ..iced::widget::container::Style::default()
    }
}

fn lane_well(_theme: &Theme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(iced::Background::Color(ink(crate::editor::LANE_WELL))),
        border: iced::Border {
            radius: crate::editor::LANE_WELL_RADIUS.into(),
            ..iced::Border::default()
        },
        ..iced::widget::container::Style::default()
    }
}

fn ink(color: Color) -> iced::Color {
    // iced stores sRGB and its shader multiplies rgb by alpha. Pass straight
    // bytes. Decoding or premultiplying here would darken the lane wash.
    iced::Color::from_rgba8(color.r, color.g, color.b, color.a as f32 / 255.0)
}

const MARK_HASH: u64 = 0xcbf29ce484222325;
const MARK_PRIME: u64 = 0x100000001b3;

fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(MARK_PRIME)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use nice_plug::context::gui::GuiContext;
    use nice_plug::params::InternalParamMut;
    use nice_plug::prelude::{GuiContextInner, ParamPtr, PluginApi, PluginState};

    use nice_plug::prelude::Param;

    use crate::editor::{self, SonomoriEditor};
    use crate::params::SonomoriParams;
    use crate::session::{Shared, Snapshot};

    use ui::Gesture;
    use ui::core::param::{SliderEvent, apply_slider};

    use super::Chrome;
    use super::knob::{self, Msg as KnobMsg};
    use super::marks::{scale_x, unscale_x};

    fn render_editor(editor: &mut SonomoriEditor, chrome: &Chrome) {
        chrome.begin_frame();
        let shared = editor.shared();
        let gui = editor.gui();
        let mut face = super::Face::new(chrome, shared);
        if let Some(gui) = gui {
            let setter = gui.param_setter();
            editor.show(&mut face, &setter);
        }
        let _ = face.children;
    }

    struct DummyGui {
        params: Arc<SonomoriParams>,
        begins: AtomicU32,
        ends: AtomicU32,
    }

    impl GuiContextInner for DummyGui {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Standalone
        }
        unsafe fn raw_begin_set_parameter(&self, _: ParamPtr) {
            self.begins.fetch_add(1, Ordering::Relaxed);
        }
        unsafe fn raw_set_parameter_normalized(&self, ptr: ParamPtr, normalized: f32) {
            apply(&self.params, ptr, normalized);
        }
        unsafe fn raw_end_set_parameter(&self, _: ParamPtr) {
            self.ends.fetch_add(1, Ordering::Relaxed);
        }
        fn get_state(&self) -> PluginState {
            PluginState {
                version: String::new(),
                params: Default::default(),
                fields: Default::default(),
            }
        }
        fn set_state(&self, _: PluginState) {}
        fn request_restart(&self) {}
    }

    fn apply(params: &SonomoriParams, ptr: ParamPtr, normalized: f32) {
        macro_rules! float {
            ($($field:ident),*) => {$(
                if ptr == params.$field.as_ptr() {
                    let plain = params.$field.preview_plain(normalized);
                    unsafe { params.$field._internal_set_plain_value(plain); }
                    return;
                }
            )*};
        }
        macro_rules! int {
            ($($field:ident),*) => {$(
                if ptr == params.$field.as_ptr() {
                    let plain = params.$field.preview_plain(normalized);
                    unsafe { params.$field._internal_set_plain_value(plain); }
                    return;
                }
            )*};
        }
        float!(
            density,
            syncopation,
            symmetry,
            pattern_var,
            swing,
            sound_var,
            decay,
            tone,
            sensitivity,
            slice_position,
            tempo,
            output
        );
        int!(pitch, slice_shift, bars, seed, beat, groove);
        if ptr == params.audition.as_ptr() {
            let plain = params.audition.preview_plain(normalized);
            unsafe {
                params.audition._internal_set_plain_value(plain);
            }
        }
    }

    struct Fixture {
        editor: SonomoriEditor,
        chrome: Chrome,
        params: Arc<SonomoriParams>,
        dummy: Arc<DummyGui>,
        gui: GuiContext,
    }

    fn fixture() -> Fixture {
        let params = Arc::new(SonomoriParams::default());
        let shared = Shared::new();
        let (preview_tx, _rx) = rtrb::RingBuffer::new(8);
        let (_snap_in, snapshot) = triple_buffer::triple_buffer(&Snapshot::default());
        let mut editor = SonomoriEditor::new(params.clone(), shared, preview_tx, snapshot);
        let dummy = Arc::new(DummyGui {
            params: params.clone(),
            begins: AtomicU32::new(0),
            ends: AtomicU32::new(0),
        });
        let gui = GuiContext::new(dummy.clone());
        editor.attach_gui(gui.clone());
        Fixture {
            editor,
            chrome: Chrome::new(),
            params,
            dummy,
            gui,
        }
    }

    impl Fixture {
        fn slide(&self, event: SliderEvent) {
            apply_slider(
                &self.gui,
                &self.chrome.drag,
                self.chrome.shift.get(),
                self.chrome.command.get(),
                event,
            );
        }

        fn turn(&self, event: KnobMsg) {
            knob::apply(&self.gui, &self.chrome, event);
        }

        fn density(&self) -> ParamPtr {
            self.params.density.as_ptr()
        }

        fn output(&self) -> ParamPtr {
            self.params.output.as_ptr()
        }
    }

    #[test]
    fn the_minimum_window_holds_every_panel() {
        // Upper bound of the loaded 4-band Verdigris screen at the minimum window height.
        let line = |size: f32| (size * 1.35).ceil();
        let gaps = |count: u32| count as f32 * super::COLUMN_GAP;
        let header = super::HEADER_HEIGHT;
        let wave = editor::WAVE_HEIGHT;
        let small_knob = super::DECK_ROW_HEIGHT;
        let deck_header = line(super::CARD_TITLE);
        let deck_2rows =
            20.0 + deck_header + super::COLUMN_GAP + small_knob * 2.0 + super::DECK_ROW_GAP;
        let deck_faders = 20.0
            + deck_header
            + super::COLUMN_GAP
            + super::FADER_HEIGHT
            + super::kit::CAPTION_LINE * 2.0
            + super::kit::CAPTION_GAP * 2.0;
        let deck = deck_2rows.max(deck_faders);
        let dock = 20.0 + 4.0 * editor::LANE_HEIGHT + gaps(3);
        let footer = super::FOOTER_HEIGHT;
        let total = header + wave + deck + dock + footer;
        let limit = crate::MIN_WINDOW_SIZE.height;
        assert!(
            total <= limit,
            "the 4-band layout needs {total}px and the minimum window height is {limit}"
        );
    }

    #[test]
    fn editor_fits_and_knobs_do_not_move_each_other() {
        let mut fx = fixture();
        render_editor(&mut fx.editor, &fx.chrome);
        let log = fx.chrome.log.borrow();
        // 1 hero knob (Position) + 7 small knobs (Sensitivity, 4 Groove, BPM, Swing) = 8 knobs
        // + 5 vertical faders (Pitch, Decay, Tone, Var, Out).
        assert_eq!(log.knobs, 8);
        assert_eq!(log.faders, 5);
        assert_eq!(log.groups, vec![2, 4, 2, 5]);
        drop(log);

        let floats = [
            fx.params.symmetry.value(),
            fx.params.pattern_var.value(),
            fx.params.swing.value(),
            fx.params.decay.value(),
            fx.params.tone.value(),
            fx.params.sensitivity.value(),
            fx.params.slice_position.value(),
            fx.params.tempo.value(),
            fx.params.output.value(),
        ];
        let ints = [
            fx.params.pitch.value(),
            fx.params.slice_shift.value(),
            fx.params.bars.value(),
            fx.params.seed.value(),
            fx.params.beat.value(),
            fx.params.groove.value(),
        ];
        for (density, sound, sync) in [
            (0.4, 1.0, 0.0),
            (0.5, 0.25, -0.04),
            (0.0, 0.25, 0.4),
            (-0.2, 1.0, 0.5),
            (-0.5, 0.25, -0.5),
        ] {
            unsafe {
                fx.params.density._internal_set_plain_value(density);
                fx.params.sound_var._internal_set_plain_value(sound);
                fx.params.syncopation._internal_set_plain_value(sync);
            }
            render_editor(&mut fx.editor, &fx.chrome);
            let log = fx.chrome.log.borrow();
            assert_eq!(log.knobs, 8, "density={density} sound={sound} sync={sync}");
            assert_eq!(log.faders, 5, "density={density} sound={sound} sync={sync}");
            assert_eq!(log.groups, vec![2, 4, 2, 5]);
        }
        assert_eq!(
            [
                fx.params.symmetry.value(),
                fx.params.pattern_var.value(),
                fx.params.swing.value(),
                fx.params.decay.value(),
                fx.params.tone.value(),
                fx.params.sensitivity.value(),
                fx.params.slice_position.value(),
                fx.params.tempo.value(),
                fx.params.output.value(),
            ],
            floats
        );
        assert_eq!(
            [
                fx.params.pitch.value(),
                fx.params.slice_shift.value(),
                fx.params.bars.value(),
                fx.params.seed.value(),
                fx.params.beat.value(),
                fx.params.groove.value(),
            ],
            ints
        );
    }

    #[test]
    fn dragging_density_leaves_the_other_parameters() {
        let fx = fixture();
        let before = fx.params.density.value();
        let others = fx.params.symmetry.value();
        let ptr = fx.density();
        let width = 200.0;
        let x = width * 0.2;
        fx.slide(SliderEvent::Down { ptr, x });
        fx.slide(SliderEvent::Up { ptr, x, width });
        let density = fx.params.density.value();
        assert!(
            (density - before).abs() > 0.05,
            "the drag left density at {density}"
        );
        assert!(
            (density - (-0.3)).abs() < 0.08,
            "a click at 20% of the travel set density to {density}"
        );
        assert_eq!(fx.params.symmetry.value(), others);
        assert_eq!(fx.params.seed.value(), 1);
        assert_eq!(fx.dummy.begins.load(Ordering::Relaxed), 1);
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn shift_drag_stays_near_the_current_value() {
        let fx = fixture();
        fx.chrome.shift.set(true);
        let start = fx.params.density.value();
        let ptr = fx.density();
        fx.slide(SliderEvent::Down { ptr, x: 100.0 });
        fx.slide(SliderEvent::Move {
            ptr,
            x: 110.0,
            width: 400.0,
        });
        let density = fx.params.density.value();
        assert!(
            (density - start).abs() < 0.05,
            "shift-drag jumped density from {start} to {density}"
        );
        assert!(
            (density - start).abs() > 0.005,
            "shift-drag left density at {density}"
        );
        assert!(
            (density - 110.0 / 400.0).abs() > 0.2,
            "shift-drag followed the pointer to {density}"
        );
        assert_eq!(
            fx.params.symmetry.value(),
            fx.params.symmetry.default_plain_value()
        );
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 0);
        fx.slide(SliderEvent::Up {
            ptr,
            x: 110.0,
            width: 400.0,
        });
        assert_eq!(fx.dummy.begins.load(Ordering::Relaxed), 1);
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn command_click_resets_and_closes_the_gesture() {
        let fx = fixture();
        unsafe { fx.params.density._internal_set_plain_value(0.4) };
        fx.chrome.command.set(true);
        let ptr = fx.density();
        fx.slide(SliderEvent::Down { ptr, x: 10.0 });
        assert_eq!(
            fx.params.density.value(),
            fx.params.density.default_plain_value()
        );
        assert!(fx.chrome.drag.get().is_none());
        fx.slide(SliderEvent::Up {
            ptr,
            x: 180.0,
            width: 200.0,
        });
        assert_eq!(
            fx.params.density.value(),
            fx.params.density.default_plain_value()
        );
        assert_eq!(fx.dummy.begins.load(Ordering::Relaxed), 1);
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
        assert_eq!(fx.params.seed.value(), 1);
    }

    #[test]
    fn escape_restores_the_value_from_the_press() {
        let fx = fixture();
        let start = fx.params.density.value();
        let ptr = fx.density();
        fx.slide(SliderEvent::Down { ptr, x: 40.0 });
        fx.slide(SliderEvent::Move {
            ptr,
            x: 200.0,
            width: 200.0,
        });
        assert!((fx.params.density.value() - start).abs() > 0.2);
        fx.slide(SliderEvent::Cancel { ptr });
        assert_eq!(fx.params.density.value(), start);
        assert!(fx.chrome.drag.get().is_none());
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn dragging_output_leaves_density() {
        let fx = fixture();
        let before = fx.params.output.value();
        let density = fx.params.density.value();
        let ptr = fx.output();
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Started,
        });
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Changed(0.25),
        });
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Ended,
        });
        let now = fx.params.output.modulated_normalized_value();
        assert!(
            (now - 0.25).abs() < 0.02,
            "a knob change left output at {now}"
        );
        assert!(
            (fx.params.output.value() - before).abs() > 0.01,
            "output did not move"
        );
        assert_eq!(fx.params.density.value(), density);
        assert_eq!(fx.dummy.begins.load(Ordering::Relaxed), 1);
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
        assert!(fx.chrome.knob_drag.get().is_none());
    }

    #[test]
    fn escape_on_the_knob_restores_the_press() {
        let fx = fixture();
        let start = fx.params.output.value();
        let ptr = fx.output();
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Started,
        });
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Changed(0.1),
        });
        assert!((fx.params.output.value() - start).abs() > 0.01);
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Cancelled,
        });
        assert_eq!(fx.params.output.value(), start);
        assert!(fx.chrome.knob_drag.get().is_none());
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
        assert_eq!(
            fx.params.density.value(),
            fx.params.density.default_plain_value()
        );
    }

    #[test]
    fn a_new_drag_closes_a_knob_left_open() {
        let fx = fixture();
        let density = fx.density();
        let output = fx.output();
        fx.turn(KnobMsg {
            ptr: density,
            gesture: Gesture::Started,
        });
        fx.turn(KnobMsg {
            ptr: density,
            gesture: Gesture::Changed(0.2),
        });
        fx.turn(KnobMsg {
            ptr: output,
            gesture: Gesture::Started,
        });
        assert_eq!(fx.dummy.begins.load(Ordering::Relaxed), 2);
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
        fx.turn(KnobMsg {
            ptr: output,
            gesture: Gesture::Changed(0.8),
        });
        fx.turn(KnobMsg {
            ptr: output,
            gesture: Gesture::Ended,
        });
        assert!(fx.chrome.knob_drag.get().is_none());
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 2);
        assert!((fx.params.output.modulated_normalized_value() - 0.8).abs() < 0.02);
    }

    #[test]
    fn starting_the_same_knob_again_does_not_open_a_second_gesture() {
        let fx = fixture();
        let ptr = fx.output();
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Started,
        });
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Started,
        });
        assert_eq!(fx.dummy.begins.load(Ordering::Relaxed), 1);
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 0);
        assert!(fx.chrome.knob_drag.get().is_some());
    }

    #[test]
    fn resetting_the_knob_closes_the_gesture() {
        let fx = fixture();
        unsafe { fx.params.output._internal_set_plain_value(0.1) };
        let ptr = fx.output();
        fx.turn(KnobMsg {
            ptr,
            gesture: Gesture::Reset,
        });
        assert_eq!(
            fx.params.output.value(),
            fx.params.output.default_plain_value()
        );
        assert_eq!(fx.dummy.begins.load(Ordering::Relaxed), 1);
        assert_eq!(fx.dummy.ends.load(Ordering::Relaxed), 1);
        assert!(fx.chrome.knob_drag.get().is_none());
    }

    #[test]
    fn a_repeated_canvas_keeps_its_marks() {
        use super::marks::Mark;
        use crate::ui::Color;

        let chrome = Chrome::new();
        let cell = || Mark::Fill {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
            radius: 0.0,
            color: Color::rgb(232, 168, 74),
        };
        chrome.begin_frame();
        let first = chrome.resolve_marks(11, vec![cell()]);
        assert_eq!(first.len(), 1);
        chrome.begin_frame();
        let second = chrome.resolve_marks(11, vec![cell()]);
        assert_eq!(second.len(), 1);
    }

    #[test]
    fn highlight_stays_out_of_the_cached_fingerprint() {
        use crate::ui::{Color, Painter, Point, Rect};

        let rect = Rect::from_min_size(Point { x: 0.0, y: 0.0 }, 10.0, 8.0);
        let mut plain = super::marks::MarkPainter::default();
        plain.fill(rect, 2.0, Color::rgb(38, 40, 46));
        plain.finish();
        let mut marked = super::marks::MarkPainter::default();
        marked.fill(rect, 2.0, Color::rgb(38, 40, 46));
        marked.highlight(rect.shrink(1.0), 1.0, Color::rgba(255, 255, 255, 70));
        marked.finish();
        assert_eq!(plain.fingerprint, marked.fingerprint);
        assert!(plain.overlay.is_none());
        assert!(marked.overlay.is_some());
    }

    #[test]
    fn marks_scale_x_and_keep_a_click_in_virtual_space() {
        let virtual_w = 1000.0;
        let bounds_w = 760.0;
        let x = 250.0;
        let pixel = scale_x(virtual_w, bounds_w, x);
        assert!(
            pixel < x,
            "a mark in the wider virtual space compresses into the widget"
        );
        assert!((unscale_x(virtual_w, bounds_w, pixel) - x).abs() < 1.0e-3);
    }

    #[test]
    fn spacebar_event_maps_to_message_only_when_unmodified_and_unrepeated() {
        use super::{Message, iced, on_event};

        let win = iced::window::Id::unique();
        let make_key = |key, modifiers, repeat| {
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key,
                modified_key: iced::keyboard::Key::Unidentified,
                physical_key: iced::keyboard::key::Physical::Code(
                    iced::keyboard::key::Code::Space,
                ),
                location: iced::keyboard::Location::Standard,
                modifiers,
                text: None,
                repeat,
            })
        };

        let named = make_key(
            iced::keyboard::Key::Named(iced::keyboard::key::Named::Space),
            iced::keyboard::Modifiers::empty(),
            false,
        );
        assert!(matches!(
            on_event(named.clone(), iced::event::Status::Ignored, win),
            Some(Message::Space)
        ));
        assert!(on_event(named, iced::event::Status::Captured, win).is_none());

        let char_space = make_key(
            iced::keyboard::Key::Character(" ".into()),
            iced::keyboard::Modifiers::empty(),
            false,
        );
        assert!(matches!(
            on_event(char_space, iced::event::Status::Ignored, win),
            Some(Message::Space)
        ));

        let repeated = make_key(
            iced::keyboard::Key::Named(iced::keyboard::key::Named::Space),
            iced::keyboard::Modifiers::empty(),
            true,
        );
        assert!(on_event(repeated, iced::event::Status::Ignored, win).is_none());

        let cmd_space = make_key(
            iced::keyboard::Key::Named(iced::keyboard::key::Named::Space),
            iced::keyboard::Modifiers::COMMAND,
            false,
        );
        assert!(on_event(cmd_space, iced::event::Status::Ignored, win).is_none());
    }

    #[test]
    fn toggle_standalone_play_only_toggles_in_standalone_mode() {
        use super::{Shared, SonomoriEditor};

        let fx = fixture();
        let shared = Shared::new();
        let (preview_tx, _preview_rx) = rtrb::RingBuffer::new(4);
        let (_snapshot_tx, snapshot_rx) =
            triple_buffer::triple_buffer(&crate::session::Snapshot::default());
        let mut editor =
            SonomoriEditor::new(fx.params.clone(), shared.clone(), preview_tx, snapshot_rx);
        editor.attach_gui(fx.gui.clone());

        assert!(!fx.params.audition.value());
        // DAW mode (standalone = false): spacebar must not toggle audition.
        assert!(!editor.toggle_standalone_play());
        assert!(!fx.params.audition.value());

        // Standalone mode: spacebar toggles audition on and off.
        shared.standalone.store(true, Ordering::Relaxed);
        assert!(editor.toggle_standalone_play());
        assert!(fx.params.audition.value());
        assert!(editor.toggle_standalone_play());
        assert!(!fx.params.audition.value());
    }
}
